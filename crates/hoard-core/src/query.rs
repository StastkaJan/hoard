//! Query analysis: split a search query into identifiers, quoted phrases and significant words.

use std::collections::HashSet;

/// Caps so a huge query costs one linear pass, not thousands of symbol lookups / FTS terms.
const MAX_IDENTIFIERS: usize = 8;
const MAX_FTS_TERMS: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analyzed {
    /// Code-looking tokens in their original form (`getUserById`, `parse_args`, `Foo::bar`).
    pub identifiers: Vec<String>,
    /// Names to look up as definitions: each identifier, plus `Type::method` / `Type->method`
    /// as `Type.method` (how symbols are stored).
    pub symbols: Vec<String>,
    /// Text inside double quotes, as written.
    pub phrases: Vec<String>,
    /// Remaining lowercase words minus stopwords.
    pub words: Vec<String>,
    /// Lowercased, deduped terms for an OR-ed FTS5 MATCH (the store quotes them).
    pub fts_terms: Vec<String>,
}

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "is", "are", "was", "were", "be", "been", "am", "do", "does", "did", "how",
    "where", "why", "what", "when", "which", "who", "whom", "whose", "in", "on", "at", "of", "for",
    "to", "from", "by", "with", "and", "or", "not", "it", "its", "this", "that", "these", "those",
    "i", "me", "we", "you", "my", "our", "your", "can", "could", "should", "would", "will",
    "there", "here", "as", "into", "about", "if", "then", "so", "any", "all", "some", "get", "got",
    "find", "show",
];

pub fn analyze(query: &str) -> Analyzed {
    let mut out = Analyzed::default();
    // Odd segments of a split on `"` are inside quotes; an unclosed quote counts as a phrase.
    let mut rest = String::new();
    for (i, seg) in query.split('"').enumerate() {
        if i % 2 == 1 {
            let p = seg.trim();
            if !p.is_empty() {
                out.phrases.push(p.to_string());
            }
        } else {
            rest.push_str(seg);
            rest.push(' ');
        }
    }
    for raw in rest.split_whitespace() {
        let tok = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if tok.is_empty() {
            continue;
        }
        if is_identifier(tok) {
            if out.identifiers.len() < MAX_IDENTIFIERS && !out.identifiers.iter().any(|i| i == tok)
            {
                out.identifiers.push(tok.to_string());
            }
            continue;
        }
        for w in tok.split(|c: char| !c.is_alphanumeric()) {
            let w = w.to_lowercase();
            if !w.is_empty() && !STOPWORDS.contains(&w.as_str()) {
                out.words.push(w);
            }
        }
    }
    let mut terms: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |t: String| {
        if terms.len() < MAX_FTS_TERMS && !t.is_empty() && seen.insert(t.clone()) {
            terms.push(t);
        }
    };
    for id in &out.identifiers {
        push(id.to_lowercase());
        for part in split_identifier(id) {
            push(part.to_lowercase());
        }
    }
    for p in &out.phrases {
        push(p.to_lowercase());
    }
    for w in &out.words {
        push(w.clone());
    }
    out.fts_terms = terms;
    for id in &out.identifiers {
        let dotted = id.replace("::", ".").replace("->", ".");
        out.symbols.push(id.clone());
        if dotted != *id {
            out.symbols.push(dotted);
        }
    }
    out
}

fn is_identifier(tok: &str) -> bool {
    let has_lower = tok.chars().any(char::is_lowercase);
    let inner_upper = tok.chars().skip(1).any(char::is_uppercase);
    let has_alpha = tok.chars().any(char::is_alphabetic);
    let has_digit = tok.chars().any(|c| c.is_ascii_digit());
    (has_lower && inner_upper)
        || (tok.contains('_') && has_alpha)
        || ((tok.contains('.') || tok.contains("::") || tok.contains("->")) && has_alpha)
        || (has_digit && has_alpha)
}

/// `getUserById` → get, User, By, Id; `HTTPServer` → HTTP, Server; `a::b_c` → a, b, c.
fn split_identifier(id: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for seg in id.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<(usize, char)> = seg.char_indices().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let (pos, c) = chars[i];
            let prev = chars[i - 1].1;
            let next_lower = chars.get(i + 1).is_some_and(|&(_, n)| n.is_lowercase());
            if c.is_uppercase()
                && (prev.is_lowercase()
                    || prev.is_ascii_digit()
                    || (prev.is_uppercase() && next_lower))
            {
                parts.push(&seg[start..pos]);
                start = pos;
            }
        }
        if start < seg.len() {
            parts.push(&seg[start..]);
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn camel_case_question() {
        let a = analyze("where is getUserById handled?");
        assert_eq!(a.identifiers, s(&["getUserById"]));
        assert_eq!(a.words, s(&["handled"]));
        assert_eq!(
            a.fts_terms,
            s(&["getuserbyid", "get", "user", "by", "id", "handled"])
        );
    }

    #[test]
    fn snake_case() {
        let a = analyze("parse_args");
        assert_eq!(a.identifiers, s(&["parse_args"]));
        assert_eq!(a.fts_terms, s(&["parse_args", "parse", "args"]));
    }

    #[test]
    fn screaming_and_acronym() {
        assert_eq!(analyze("MAX_SIZE").identifiers, s(&["MAX_SIZE"]));
        assert_eq!(
            analyze("HTTPServer").fts_terms,
            s(&["httpserver", "http", "server"])
        );
    }

    #[test]
    fn phrase_and_word() {
        let a = analyze(r#""exact phrase" foo"#);
        assert_eq!(a.phrases, s(&["exact phrase"]));
        assert_eq!(a.words, s(&["foo"]));
        assert!(a.identifiers.is_empty());
        assert_eq!(a.fts_terms, s(&["exact phrase", "foo"]));
    }

    #[test]
    fn path_separator() {
        let a = analyze("Foo::bar");
        assert_eq!(a.identifiers, s(&["Foo::bar"]));
        assert_eq!(a.fts_terms, s(&["foo::bar", "foo", "bar"]));
        assert_eq!(analyze("cfg.path").identifiers, s(&["cfg.path"]));
        assert_eq!(a.symbols, s(&["Foo::bar", "Foo.bar"]));
        assert_eq!(analyze("Foo->bar").symbols, s(&["Foo->bar", "Foo.bar"]));
        assert_eq!(analyze("cfg.path").symbols, s(&["cfg.path"]));
    }

    #[test]
    fn digits_and_letters() {
        let a = analyze("utf8 decoding");
        assert_eq!(a.identifiers, s(&["utf8"]));
        assert_eq!(a.words, s(&["decoding"]));
        assert_eq!(a.fts_terms, s(&["utf8", "decoding"]));
    }

    #[test]
    fn plain_capitalised_word_is_not_identifier() {
        let a = analyze("Why Foo");
        assert!(a.identifiers.is_empty());
        assert_eq!(a.words, s(&["foo"]));
    }

    #[test]
    fn all_stopwords_and_empty() {
        assert_eq!(
            analyze("how does the what is it").fts_terms,
            Vec::<String>::new()
        );
        assert_eq!(analyze(""), Analyzed::default());
        assert_eq!(analyze("  ?? \"\" ").fts_terms, Vec::<String>::new());
    }

    #[test]
    fn huge_query_is_capped_in_first_seen_order() {
        // `id_N` identifiers and plain words spelled from N's digits (`bc` for 12).
        let word = |i: u32| -> String {
            let d = i.to_string();
            d.bytes().map(|c| char::from(c - b'0' + b'a')).collect()
        };
        let q: String = (0..20_000)
            .map(|i| format!("id_{i} {} ", word(i)))
            .collect();
        assert!(q.len() > 200_000);
        let t = std::time::Instant::now();
        let a = analyze(&q);
        assert!(t.elapsed().as_secs() < 1);
        assert_eq!(a.identifiers.len(), MAX_IDENTIFIERS);
        assert_eq!(a.identifiers[..2], s(&["id_0", "id_1"]));
        assert_eq!(a.fts_terms.len(), MAX_FTS_TERMS);
        assert_eq!(a.fts_terms[..3], s(&["id_0", "id", "0"]));
    }

    #[test]
    fn dedupes_terms() {
        assert_eq!(
            analyze("user user getUser").fts_terms,
            s(&["getuser", "get", "user"])
        );
    }
}
