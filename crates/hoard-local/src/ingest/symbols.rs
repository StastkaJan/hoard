//! Tree-sitter tag queries -> definitions and name-match references; repo map rendering.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use hoard_core::model::{Ref, Symbol};
use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator};

/// Cap for `signature` and `ctx`, in chars.
const LINE_CHARS: usize = 160;
const DOC_CHARS: usize = 300;

/// Gaps in the bundled tag queries: Rust consts/statics, bodiless trait fns, `a::b()` calls and
/// `f(..)` inside macro arguments (unparsed token trees), TS type aliases/enums.
const RUST_EXTRA: &str = r#"
(function_signature_item name: (identifier) @name) @definition.method
(const_item name: (identifier) @name) @definition.constant
(static_item name: (identifier) @name) @definition.constant
(call_expression function: (scoped_identifier name: (identifier) @name)) @reference.call
(macro_invocation macro: (scoped_identifier name: (identifier) @name)) @reference.call
(token_tree (identifier) @name . (token_tree) @reference.call)
"#;
const TS_EXTRA: &str = r#"
(type_alias_declaration name: (type_identifier) @name) @definition.type
(enum_declaration name: (identifier) @name) @definition.enum
"#;

struct Tags {
    language: Language,
    query: Query,
}

fn tags(lang: &str) -> Option<&'static Tags> {
    static ALL: OnceLock<Vec<(&'static str, Tags)>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let ts = format!(
            "{}\n{}\n{TS_EXTRA}",
            tree_sitter_typescript::TAGS_QUERY,
            tree_sitter_javascript::TAGS_QUERY
        );
        let rust = format!("{}\n{RUST_EXTRA}", tree_sitter_rust::TAGS_QUERY);
        let specs: [(&str, Language, &str); 5] = [
            ("rust", tree_sitter_rust::LANGUAGE.into(), &rust),
            (
                "typescript",
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                &ts,
            ),
            ("tsx", tree_sitter_typescript::LANGUAGE_TSX.into(), &ts),
            (
                "javascript",
                tree_sitter_javascript::LANGUAGE.into(),
                tree_sitter_javascript::TAGS_QUERY,
            ),
            (
                "python",
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::TAGS_QUERY,
            ),
        ];
        specs
            .into_iter()
            .map(|(id, language, q)| {
                let query = Query::new(&language, q)
                    .unwrap_or_else(|e| panic!("bundled {id} tags query: {e}"));
                (id, Tags { language, query })
            })
            .collect()
    });
    all.iter().find(|(id, _)| *id == lang).map(|(_, t)| t)
}

/// Definitions and references of one file; empty for languages without tag queries.
pub fn extract(path: &str, text: &str) -> (Vec<Symbol>, Vec<Ref>) {
    let Some(t) = super::lang_of(path).and_then(tags) else {
        return Default::default();
    };
    let mut parser = Parser::new();
    if parser.set_language(&t.language).is_err() {
        return Default::default();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Default::default();
    };
    let lines: Vec<&str> = text.lines().collect();
    let line = |row: usize| cap(lines.get(row).map_or("", |l| l.trim()), LINE_CHARS);
    let names = t.query.capture_names();
    let (mut defs, mut refs) = (Vec::new(), Vec::new());
    // Patterns overlap (a Rust method is also a function): keep the first match per node.
    let (mut seen_def, mut seen_ref) = (HashSet::new(), HashSet::new());
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(&t.query, tree.root_node(), text.as_bytes());
    while let Some(m) = matches.next() {
        let (mut name, mut tag) = (None, None);
        for c in m.captures() {
            match names[c.index as usize] {
                "name" => name = Some(c.node),
                n if n.starts_with("definition.") || n.starts_with("reference.") => {
                    tag = Some((n, c.node))
                }
                _ => {}
            }
        }
        let (Some(name), Some((tag, node))) = (name, tag) else {
            continue;
        };
        let Ok(name_text) = name.utf8_text(text.as_bytes()) else {
            continue;
        };
        let row = name.start_position().row;
        if tag.starts_with("reference.") {
            if seen_ref.insert(name.id()) {
                refs.push(Ref {
                    name: name_text.to_string(),
                    line: row as u32 + 1,
                    ctx: line(row),
                });
            }
            continue;
        }
        if !seen_def.insert(node.id()) {
            continue;
        }
        let parent = parent_of(node, text);
        let tag_kind = &tag["definition.".len()..];
        let in_type = parent.as_ref().is_some_and(|p| p.1);
        let kind = match node.kind() {
            "struct_item" => "struct",
            "enum_item" => "enum",
            "trait_item" => "trait",
            "type_item" => "type",
            _ if matches!(tag_kind, "function" | "method") => {
                if in_type {
                    "method"
                } else {
                    "function"
                }
            }
            _ => tag_kind,
        };
        let start = node.start_position().row;
        defs.push(Symbol {
            name: name_text.to_string(),
            kind: kind.to_string(),
            parent: parent.map(|p| p.0),
            signature: line(start),
            start_line: start as u32 + 1,
            end_line: node.end_position().row as u32 + 1,
            doc: doc_of(node, text),
        });
    }
    defs.sort_by_key(|d| (d.start_line, d.end_line));
    refs.sort_by_key(|r| r.line);
    (defs, refs)
}

/// Nearest enclosing named container, and whether it is a type (so a function in it is a method).
fn parent_of(node: Node, src: &str) -> Option<(String, bool)> {
    let mut n = node.parent();
    while let Some(p) = n {
        let name = match p.kind() {
            "impl_item" => p.child_by_field_name("type").map(|t| {
                if t.kind() == "generic_type" {
                    t.child_by_field_name("type").unwrap_or(t)
                } else {
                    t
                }
            }),
            "trait_item"
            | "mod_item"
            | "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "interface_declaration"
            | "class_definition"
            | "internal_module"
            | "module" => p.child_by_field_name("name"),
            _ => None,
        };
        if let Some(t) = name.and_then(|t| t.utf8_text(src.as_bytes()).ok()) {
            let is_type = !matches!(p.kind(), "mod_item" | "internal_module" | "module");
            return Some((t.to_string(), is_type));
        }
        n = p.parent();
    }
    None
}

/// Comments directly above the definition (past attributes/decorators), else a Python docstring.
fn doc_of(node: Node, src: &str) -> Option<String> {
    let text = |n: Node| n.utf8_text(src.as_bytes()).unwrap_or("").to_string();
    let mut top = node;
    while let Some(p) = top.parent().filter(|p| {
        matches!(
            p.kind(),
            "lexical_declaration"
                | "variable_declaration"
                | "export_statement"
                | "decorated_definition"
        )
    }) {
        top = p;
    }
    let mut parts = Vec::new();
    let mut cur = top;
    while let Some(prev) = cur.prev_sibling() {
        if prev.end_position().row + 1 < cur.start_position().row {
            break;
        }
        match prev.kind() {
            "line_comment" | "block_comment" | "comment" => parts.push(text(prev)),
            "attribute_item" | "decorator" => {}
            _ => break,
        }
        cur = prev;
    }
    parts.reverse();
    if parts.is_empty()
        && let Some(first) = node
            .child_by_field_name("body")
            .and_then(|b| b.named_child(0))
            .filter(|s| s.kind() == "expression_statement")
            .and_then(|s| s.named_child(0))
            .filter(|s| s.kind() == "string")
    {
        parts.push(text(first));
    }
    let doc = parts
        .join("\n")
        .lines()
        .map(|l| {
            let l = l.trim();
            let l = ["///", "//!", "//", "/**", "/*", "\"\"\"", "'''", "*", "#"]
                .iter()
                .find_map(|p| l.strip_prefix(p))
                .unwrap_or(l);
            let l = ["*/", "\"\"\"", "'''"]
                .iter()
                .find_map(|s| l.strip_suffix(s))
                .unwrap_or(l);
            l.trim()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!doc.is_empty()).then(|| cap(&doc, DOC_CHARS))
}

fn cap(s: &str, chars: usize) -> String {
    match s.char_indices().nth(chars) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Repo map from `(path, signature)` rows, best first: files in order of their best symbol,
/// each `path` then its picked signatures indented, until `budget_tokens` (4 chars/token).
pub fn repo_map(
    ranked: impl IntoIterator<Item = (String, u32, String)>,
    budget_tokens: usize,
) -> String {
    let budget = budget_tokens * 4;
    let mut files: Vec<(String, Vec<(u32, String)>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut used = 0;
    for (path, line, sig) in ranked {
        let i = at.get(&path).copied();
        let cost = sig.len() + 3 + if i.is_none() { path.len() + 1 } else { 0 };
        if used + cost > budget {
            break;
        }
        used += cost;
        match i {
            Some(i) => files[i].1.push((line, sig)),
            None => {
                at.insert(path.clone(), files.len());
                files.push((path, vec![(line, sig)]));
            }
        }
    }
    let mut out = String::new();
    for (path, mut sigs) in files {
        sigs.sort();
        out += &path;
        out += "\n";
        for (_, s) in sigs {
            out += &format!("  {s}\n");
        }
    }
    out
}
