//! Extracted documents (PDF, DOCX, HTML): sections by `#` heading, packed by paragraph up
//! to ~500 tokens, no overlap. `symbol` is the heading path (`Leave › Sick days`), or for
//! PDFs the page (`p. 3`): pages are split by `\x0c` lines and a chunk never spans two.

use hoard_core::model::Chunk;

/// ~500 tokens at 4 chars/token.
const MAX_CHARS: usize = 2000;

pub(super) fn chunks(lines: &[&str], pdf: bool) -> Vec<Chunk> {
    let mut out = Vec::new();
    let mut path: Vec<(usize, String)> = Vec::new();
    let (mut start, mut heading_row, mut page) = (0, None, 1);
    for row in 0..=lines.len() {
        let line = lines.get(row).copied();
        let head = line.and_then(heading);
        let page_break = pdf && line.is_some_and(|l| l.contains('\x0c'));
        if line.is_some() && head.is_none() && !page_break {
            continue;
        }
        let symbol = if pdf {
            Some(format!("p. {page}"))
        } else {
            let names: Vec<&str> = path.iter().map(|(_, t)| t.as_str()).collect();
            (!names.is_empty()).then(|| names.join(" › "))
        };
        for (s, e) in pack(lines, start, row) {
            let body = lines[s..=e].join("\n");
            let content = match heading_row {
                Some(h) if h < s => format!("{}\n{body}", lines[h]),
                _ => body,
            };
            out.push(Chunk {
                ord: out.len() as u32,
                kind: "section".into(),
                symbol: symbol.clone(),
                start_line: s as u32 + 1,
                end_line: e as u32 + 1,
                content,
            });
        }
        if page_break {
            page += line.unwrap_or_default().matches('\x0c').count();
            start = row + 1;
        }
        if let Some((level, text)) = head {
            path.retain(|(l, _)| *l < level);
            path.push((level, text));
            (start, heading_row) = (row, Some(row));
        }
    }
    out
}

/// Row ranges covering the non-blank rows of `start..end`: whole paragraphs packed while
/// they fit [`MAX_CHARS`]; a longer paragraph is packed line by line.
/// shortcut: a single line over the cap stays one chunk; split by sentence if embeddings truncate.
fn pack(lines: &[&str], start: usize, end: usize) -> Vec<(usize, usize)> {
    let blank = |r: usize| lines[r].trim().is_empty();
    let mut units = Vec::new();
    let mut r = start;
    while r < end {
        if blank(r) {
            r += 1;
            continue;
        }
        let p = r;
        while r < end && !blank(r) {
            r += 1;
        }
        let size = |a: usize, b: usize| lines[a..b].iter().map(|l| l.len() + 1).sum::<usize>();
        if size(p, r) <= MAX_CHARS {
            units.push((p, r - 1, size(p, r)));
        } else {
            units.extend((p..r).map(|i| (i, i, lines[i].len() + 1)));
        }
    }
    let mut out: Vec<(usize, usize, usize)> = Vec::new();
    for (s, e, n) in units {
        match out.last_mut() {
            Some(last) if last.2 + n <= MAX_CHARS => (last.1, last.2) = (e, last.2 + n),
            _ => out.push((s, e, n)),
        }
    }
    out.into_iter().map(|(s, e, _)| (s, e)).collect()
}

/// `(level, text)` of a `#`..`######` line with text.
fn heading(line: &str) -> Option<(usize, String)> {
    let level = line.len() - line.trim_start_matches('#').len();
    let text = line[level..].strip_prefix(' ')?.trim();
    ((1..=6).contains(&level) && !text.is_empty()).then(|| (level, text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, pdf: bool) -> Vec<(Option<String>, u32, u32)> {
        let lines: Vec<&str> = text.lines().collect();
        chunks(&lines, pdf)
            .into_iter()
            .map(|c| (c.symbol, c.start_line, c.end_line))
            .collect()
    }

    #[test]
    fn heading_path_per_section() {
        let text =
            "intro\n\n# Leave\n\nbody\n\n## Sick days\n\nthree\n\n## Holiday\nfour\n# Pay\nfive\n";
        let sym = |s: &str| Some(s.to_string());
        assert_eq!(
            run(text, false),
            vec![
                (None, 1, 1),
                (sym("Leave"), 3, 5),
                (sym("Leave › Sick days"), 7, 9),
                (sym("Leave › Holiday"), 11, 12),
                (sym("Pay"), 13, 14),
            ]
        );
    }

    #[test]
    fn long_text_packs_paragraphs_then_lines_without_overlap() {
        let para = "word ".repeat(80); // 400 chars
        let mut text = [para.as_str(); 12].join("\n\n");
        text.push_str("\n\n");
        text.push_str(&vec!["line of a long paragraph ".repeat(4); 100].join("\n"));
        let lines: Vec<&str> = text.lines().collect();
        let got = chunks(&lines, false);
        assert!(got.len() > 3);
        for w in got.windows(2) {
            assert!(w[0].end_line < w[1].start_line);
        }
        for c in &got {
            assert!(c.content.len() <= MAX_CHARS, "{}", c.content.len());
        }
        // Paragraph-packed chunks end on a paragraph's last line.
        assert_eq!(got[0].end_line % 2, 1);
    }

    #[test]
    fn pdf_symbol_is_page_of_chunk_start() {
        let text = "first page\n\x0c\nsecond page\n\x0c\n";
        let mut long = text.to_string();
        long.push_str(&vec!["x".repeat(500); 8].join("\n"));
        assert_eq!(
            run(&long, true)
                .into_iter()
                .map(|c| c.0.unwrap())
                .collect::<Vec<_>>(),
            vec!["p. 1", "p. 2", "p. 3", "p. 3", "p. 3"]
        );
    }
}
