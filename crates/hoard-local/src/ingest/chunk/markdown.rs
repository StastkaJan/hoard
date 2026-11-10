//! Markdown: frontmatter header, then one section per heading of level 1-3.

use super::Span;

pub(super) fn spans(lines: &[&str]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut pos = 0;
    if lines.first().map(|l| l.trim_end()) == Some("---")
        && let Some(close) = lines[1..]
            .iter()
            .position(|l| matches!(l.trim_end(), "---" | "..."))
    {
        out.push(Span {
            kind: "header",
            symbol: None,
            start: 0,
            end: close + 1,
            sig: None,
        });
        pos = close + 2;
    }
    let mut fence = false;
    let mut heads = Vec::new();
    for (row, line) in lines.iter().enumerate().skip(pos) {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
        } else if !fence && let Some(text) = heading(line) {
            heads.push((row, text));
        }
    }
    let first = heads.first().map_or(lines.len(), |h| h.0);
    if pos < first {
        out.push(Span {
            kind: "section",
            symbol: None,
            start: pos,
            end: first - 1,
            sig: None,
        });
    }
    for (i, (row, text)) in heads.iter().enumerate() {
        let end = heads.get(i + 1).map_or(lines.len(), |h| h.0) - 1;
        out.push(Span {
            kind: "section",
            symbol: Some(text.clone()),
            start: *row,
            end,
            sig: Some(*row),
        });
    }
    out
}

/// Heading text for `#`, `##` or `###` lines.
fn heading(line: &str) -> Option<String> {
    let hashes = line.len() - line.trim_start_matches('#').len();
    let rest = &line[hashes..];
    ((1..=3).contains(&hashes) && (rest.is_empty() || rest.starts_with(' ')))
        .then(|| rest.trim().trim_end_matches('#').trim().to_string())
}
