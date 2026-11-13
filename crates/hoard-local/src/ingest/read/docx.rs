//! DOCX: paragraphs of `word/document.xml`; heading styles become `#` lines.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use super::markup::{Tok, attr, decode, tokens};

/// Decompressed XML cap, against zip bombs.
const MAX_XML: u64 = 64 * 1024 * 1024;

pub(super) fn text(bytes: &[u8]) -> Result<String, &'static str> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "unreadable")?;
    let mut part = |name: &str| -> Result<Option<String>, &'static str> {
        let Ok(f) = zip.by_name(name) else {
            return Ok(None);
        };
        let mut s = String::new();
        f.take(MAX_XML + 1)
            .read_to_string(&mut s)
            .map_err(|_| "unreadable")?;
        if s.len() as u64 > MAX_XML {
            return Err("too large");
        }
        Ok(Some(s))
    };
    let body = part("word/document.xml")?.ok_or("unreadable")?;
    let levels = part("word/styles.xml")?.map_or_else(HashMap::new, |s| heading_styles(&s));
    let mut out = String::new();
    let (mut para, mut level, mut in_t) = (String::new(), None, false);
    for tok in tokens(&body) {
        match tok {
            Tok::Open(n, _, _) if n == "w:p" => {
                para.clear();
                level = None;
            }
            Tok::Open(n, a, _) if n == "w:pstyle" => {
                let id = attr(a, "w:val").unwrap_or_default();
                level = levels.get(&id).copied().or_else(|| heading_level(&id));
            }
            Tok::Open(n, _, self_closing) if n == "w:t" => in_t = !self_closing,
            Tok::Close(n) if n == "w:t" => in_t = false,
            Tok::Open(n, _, _) if matches!(n.as_str(), "w:tab" | "w:br" | "w:cr") => para.push(' '),
            Tok::Text(t) if in_t => para.push_str(&decode(t)),
            Tok::Close(n) if n == "w:p" => {
                let line = para.trim();
                if !line.is_empty() {
                    if let Some(l) = level {
                        out.push_str(&"#".repeat(l));
                        out.push(' ');
                    }
                    out.push_str(line);
                    out.push_str("\n\n");
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// `styleId -> level` for styles named `heading N` (built-in names stay English in
/// localised Word, ids do not: Czech Word writes `Nadpis1`).
fn heading_styles(xml: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let mut id = None;
    for tok in tokens(xml) {
        match tok {
            Tok::Open(n, a, _) if n == "w:style" => id = attr(a, "w:styleId"),
            Tok::Open(n, a, _) if n == "w:name" => {
                let name = attr(a, "w:val").unwrap_or_default().to_ascii_lowercase();
                if let (Some(id), Some(l)) = (id.take(), heading_level(&name)) {
                    map.insert(id, l);
                }
            }
            _ => {}
        }
    }
    map
}

/// `Heading2` / `heading 2` -> 2.
fn heading_level(name: &str) -> Option<usize> {
    let rest = name.to_ascii_lowercase();
    let n: usize = rest.strip_prefix("heading")?.trim().parse().ok()?;
    (1..=6).contains(&n).then_some(n)
}
