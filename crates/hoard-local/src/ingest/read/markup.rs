//! A forgiving tag scanner shared by the HTML and DOCX (XML) readers.

pub(super) enum Tok<'a> {
    /// Lowercased name, raw attributes, self-closing.
    Open(String, &'a str, bool),
    Close(String),
    Text(&'a str),
}

/// Tags and text of `s`. Comments, `<!...>` and `<?...?>` are dropped; the bodies of
/// `script` and `style` are skipped whole; a `<` that starts no tag is text.
pub(super) fn tokens(s: &str) -> Vec<Tok<'_>> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let starts_tag = b[i] == b'<'
            && b.get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'));
        if !starts_tag {
            // Past a stray `<` (ASCII, so `from` is a char boundary).
            let from = i + usize::from(b[i] == b'<');
            let end = s[from..].find('<').map_or(b.len(), |j| from + j);
            out.push(Tok::Text(&s[i..end]));
            i = end;
            continue;
        }
        if s[i..].starts_with("<!--") {
            i = s[i..].find("-->").map_or(b.len(), |j| i + j + 3);
            continue;
        }
        // The tag ends at the first `>` outside a quoted attribute value.
        let (mut j, mut quote) = (i + 1, None);
        while j < b.len() {
            match (quote, b[j]) {
                (None, b'>') => break,
                (None, q @ (b'"' | b'\'')) => quote = Some(q),
                (Some(q), c) if c == q => quote = None,
                _ => {}
            }
            j += 1;
        }
        let inner = &s[i + 1..j.min(b.len())];
        i = j + 1;
        if inner.starts_with(['!', '?']) {
            continue;
        }
        let (close, inner) = match inner.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, inner),
        };
        let self_closing = inner.ends_with('/');
        let inner = inner.trim_end_matches('/');
        let name_end = inner.find(char::is_whitespace).unwrap_or(inner.len());
        let name = inner[..name_end].to_ascii_lowercase();
        if close {
            out.push(Tok::Close(name));
            continue;
        }
        if !self_closing && matches!(name.as_str(), "script" | "style") && i < b.len() {
            i = s[i..]
                .match_indices("</")
                .map(|(k, _)| i + k)
                .find(|&k| {
                    b.get(k + 2..k + 2 + name.len())
                        .is_some_and(|t| t.eq_ignore_ascii_case(name.as_bytes()))
                })
                .unwrap_or(b.len());
        }
        out.push(Tok::Open(name, &inner[name_end..], self_closing));
    }
    out
}

/// Decoded value of attribute `name` in raw attributes `attrs`.
pub(super) fn attr(attrs: &str, name: &str) -> Option<String> {
    let mut rest = attrs;
    while let Some(k) = rest.find(name) {
        let boundary = k == 0 || rest[..k].ends_with(char::is_whitespace);
        let after = rest[k + name.len()..].trim_start();
        if boundary && let Some(v) = after.strip_prefix('=') {
            let v = v.trim_start();
            if let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let v = &v[1..];
                return Some(decode(&v[..v.find(q)?]));
            }
            let end = v.find(char::is_whitespace).unwrap_or(v.len());
            return Some(decode(&v[..end]));
        }
        rest = &rest[k + name.len()..];
    }
    None
}

/// `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&nbsp;` and numeric references; unknown
/// entities stay as written.
pub(super) fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(k) = rest.find('&') {
        out.push_str(&rest[..k]);
        rest = &rest[k..];
        // Entities are short: look for `;` in the next 11 bytes only, so `&&&...` stays linear.
        let ent = rest.as_bytes()[1..]
            .iter()
            .take(11)
            .position(|&b| b == b';')
            .map(|e| &rest[1..=e]);
        let ch = ent.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let n = e.strip_prefix('#')?;
                let code = match n.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (ch, ent) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Visible text of an HTML page: `h1`-`h3` become `#` lines, block elements separate
/// paragraphs with a blank line, whitespace collapses as a browser would.
pub(super) fn html(src: &str) -> String {
    let mut raw = String::new();
    for tok in tokens(src) {
        match tok {
            Tok::Text(t) => {
                let t = decode(t);
                if t.starts_with(char::is_whitespace) {
                    raw.push(' ');
                }
                raw.push_str(&t.split_whitespace().collect::<Vec<_>>().join(" "));
                if t.ends_with(char::is_whitespace) && !t.trim().is_empty() {
                    raw.push(' ');
                }
            }
            Tok::Open(n, _, _) => match n.as_str() {
                "h1" | "h2" | "h3" => {
                    raw.push_str("\n\n");
                    raw.push_str(&"#".repeat(n[1..].parse().unwrap_or(1)));
                    raw.push(' ');
                }
                "br" => raw.push('\n'),
                n if is_block(n) => raw.push_str("\n\n"),
                _ => {}
            },
            Tok::Close(n) if is_block(&n) || matches!(n.as_str(), "h1" | "h2" | "h3") => {
                raw.push_str("\n\n")
            }
            Tok::Close(_) => {}
        }
    }
    // Trim every line and keep at most one blank line between paragraphs.
    let mut out = String::new();
    for line in raw.split('\n').map(str::trim) {
        if !line.is_empty() {
            out.push_str(line);
            out.push('\n');
        } else if !out.is_empty() && !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
    out.trim_end().to_string() + "\n"
}

fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "li"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "tr"
            | "table"
            | "section"
            | "article"
            | "aside"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "blockquote"
            | "pre"
            | "hr"
            | "h4"
            | "h5"
            | "h6"
            | "title"
            | "figcaption"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_keeps_visible_text_and_headings() {
        let page = "<html><head><title>T</title><style>p{a:b}</style>\
            <script>if (a<b) x()</script></head><body><h1>Leave</h1>\
            <p>Ask &amp; wait,\n   then <b>go</b>.</p><!-- hidden --><h2>Sick&nbsp;days</h2>\
            <ul><li>one</li><li>two &lt;3</li></ul></body></html>";
        assert_eq!(
            html(page),
            "T\n\n# Leave\n\nAsk & wait, then go.\n\n## Sick days\n\none\n\ntwo <3\n"
        );
    }

    #[test]
    fn attr_and_decode() {
        assert_eq!(
            attr(r#" w:val="Heading1""#, "w:val").as_deref(),
            Some("Heading1")
        );
        assert_eq!(
            attr(r#" xw:val="x" w:val='y'"#, "w:val").as_deref(),
            Some("y")
        );
        assert_eq!(attr(" a=1 b=2", "b").as_deref(), Some("2"));
        assert_eq!(decode("&#x41;&#66;&bogus; & x"), "AB&bogus; & x");
        assert_eq!(decode("&verylongname;&amp;"), "&verylongname;&");
    }

    #[test]
    fn decode_is_linear_in_ampersands() {
        let s = "&".repeat(1 << 20);
        let t = std::time::Instant::now();
        assert_eq!(decode(&s), s);
        assert!(t.elapsed().as_secs_f64() < 2.0, "{:?}", t.elapsed());
    }
}
