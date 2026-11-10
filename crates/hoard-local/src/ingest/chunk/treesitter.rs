//! Code: header, one chunk per top-level definition, `other` chunks for code in between.

use super::{MAX_LINES, Span};
use tree_sitter::{Language, Node, Parser};

/// `None` when the language has no grammar or the file does not parse cleanly.
pub(super) fn spans(lang: &str, text: &str, n_lines: usize) -> Option<Vec<Span>> {
    let language: Language = match lang {
        "rust" => tree_sitter_rust::LANGUAGE.into(),
        "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "javascript" => tree_sitter_javascript::LANGUAGE.into(),
        "python" => tree_sitter_python::LANGUAGE.into(),
        _ => return None,
    };
    if n_lines == 0 {
        return Some(Vec::new());
    }
    let mut parser = Parser::new();
    parser.set_language(&language).ok()?;
    let tree = parser.parse(text, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let mut cx = Cx {
        src: text.as_bytes(),
        out: Vec::new(),
    };
    cx.container(root, 0, n_lines - 1, ("header", None, None), None);
    Some(cx.out)
}

/// Kind, symbol and signature row of the span before the first definition.
type Lead = (&'static str, Option<String>, Option<usize>);

struct Def<'t> {
    kind: &'static str,
    name: Option<String>,
    /// Row of the signature line (after decorators/attributes).
    sig: usize,
    /// Node whose children are methods, for classes/impls/traits.
    body: Option<Node<'t>>,
}

struct Cx<'s> {
    src: &'s [u8],
    out: Vec<Span>,
}

impl Cx<'_> {
    /// Rows `lo..=hi` of `node`: definitions among its named children become their own
    /// spans; gaps become the `lead` span (before the first definition) or `other` spans.
    fn container(&mut self, node: Node, lo: usize, hi: usize, lead: Lead, class: Option<&str>) {
        let kids: Vec<Node> = node.named_children(&mut node.walk()).collect();
        let mut pos = lo;
        let mut seen_def = false;
        for (i, kid) in kids.iter().enumerate() {
            let Some(def) = self.def_of(*kid, class.is_some()) else {
                continue;
            };
            // Comments/attributes/decorators directly above belong to the definition.
            let mut first = i;
            while first > 0
                && is_attachable(kids[first - 1])
                && kids[first - 1].end_position().row + 1 >= kids[first].start_position().row
            {
                first -= 1;
            }
            let start = kids[first].start_position().row.max(pos);
            let end = kid.end_position().row;
            if end < start {
                continue;
            }
            if start > pos {
                self.gap(pos, start - 1, seen_def, &lead);
            }
            seen_def = true;
            self.definition(def, start, end, class);
            pos = end + 1;
        }
        if pos <= hi {
            match self.out.last_mut() {
                // The closing brace of a split class goes with its last method.
                Some(last) if class.is_some() && seen_def => last.end = hi,
                _ => self.gap(pos, hi, seen_def, &lead),
            }
        }
    }

    fn gap(&mut self, start: usize, end: usize, seen_def: bool, lead: &Lead) {
        let (kind, symbol, sig) = if seen_def {
            ("other", None, None)
        } else {
            lead.clone()
        };
        self.out.push(Span {
            kind,
            symbol,
            start,
            end,
            sig,
        });
    }

    fn definition(&mut self, def: Def, start: usize, end: usize, class: Option<&str>) {
        if let (Some(body), None) = (def.body, class)
            && end - start + 1 > MAX_LINES
        {
            let name = def.name.clone().unwrap_or_default();
            let lead = (def.kind, def.name, Some(def.sig));
            return self.container(body, start, end, lead, Some(&name));
        }
        let (kind, symbol) = match class {
            Some(c) => ("method", def.name.map(|n| format!("{c}.{n}"))),
            None => (def.kind, def.name),
        };
        self.out.push(Span {
            kind,
            symbol,
            start,
            end,
            sig: Some(def.sig),
        });
    }

    fn text(&self, node: Node) -> Option<String> {
        node.utf8_text(self.src).ok().map(str::to_string)
    }

    fn name(&self, node: Node) -> Option<String> {
        self.text(node.child_by_field_name("name")?)
    }

    fn def_of<'t>(&self, node: Node<'t>, in_class: bool) -> Option<Def<'t>> {
        let sig = node.start_position().row;
        let simple = |kind| {
            Some(Def {
                kind,
                name: self.name(node),
                sig,
                body: None,
            })
        };
        let with_body = |kind, name| {
            Some(Def {
                kind,
                name,
                sig,
                body: node.child_by_field_name("body"),
            })
        };
        match node.kind() {
            // Rust
            "function_item" => simple("function"),
            "function_signature_item" if in_class => simple("function"),
            "struct_item" | "enum_item" | "union_item" | "type_item" => simple("type"),
            "trait_item" => with_body("trait", self.name(node)),
            "impl_item" => {
                let ty = node.child_by_field_name("type")?;
                let ty = match ty.kind() {
                    "generic_type" => ty.child_by_field_name("type")?,
                    _ => ty,
                };
                with_body("impl", self.text(ty))
            }
            "mod_item" => simple("module"),
            "macro_definition" => simple("macro"),
            // TypeScript / JavaScript
            "function_declaration" | "generator_function_declaration" => simple("function"),
            "class_declaration" | "abstract_class_declaration" | "class" => {
                with_body("class", self.name(node))
            }
            "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
                simple("type")
            }
            "method_definition" if in_class => simple("function"),
            "lexical_declaration" | "variable_declaration" => {
                let mut decls = node
                    .named_children(&mut node.walk())
                    .filter(|n| n.kind() == "variable_declarator")
                    .collect::<Vec<_>>()
                    .into_iter();
                let decl = decls.next()?;
                let value = decl.child_by_field_name("value")?;
                let is_fn = matches!(
                    value.kind(),
                    "arrow_function" | "function_expression" | "function"
                );
                (decls.next().is_none() && is_fn).then(|| Def {
                    kind: "function",
                    name: self.name(decl),
                    sig,
                    body: None,
                })
            }
            "export_statement" => self.def_of(node.child_by_field_name("declaration")?, in_class),
            // Python
            "function_definition" => simple("function"),
            "class_definition" => with_body("class", self.name(node)),
            "decorated_definition" => {
                self.def_of(node.child_by_field_name("definition")?, in_class)
            }
            _ => None,
        }
    }
}

fn is_attachable(node: Node) -> bool {
    matches!(
        node.kind(),
        "line_comment" | "block_comment" | "comment" | "attribute_item" | "decorator"
    )
}
