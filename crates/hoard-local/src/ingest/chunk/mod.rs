//! File -> chunks. Tree-sitter for code, headings for markdown and extracted documents,
//! line windows otherwise.
//!
//! Size limit: a chunk holds at most [`MAX_LINES`] source lines (lines, not chars, so
//! ranges stay easy to reason about). Longer spans are split into consecutive parts with
//! no overlap; continuation parts of a definition or section get its signature/heading
//! line prepended to `content`, while `start_line` stays the part's real first line.

mod document;
mod lines;
mod markdown;
mod treesitter;

use hoard_core::model::Chunk;

/// shortcut: the limit counts lines, so a minified one-line file stays one huge chunk; add a char cap when embedding needs it.
pub const MAX_LINES: usize = 80;
/// Window size for the line fallback.
pub const WINDOW_LINES: usize = 60;

/// A 0-based inclusive row range before size splitting.
struct Span {
    kind: &'static str,
    symbol: Option<String>,
    start: usize,
    end: usize,
    /// Row prepended to continuation parts.
    sig: Option<usize>,
}

/// Chunks of one file; `ord` from 0, lines 1-based inclusive.
pub fn chunk_file(path: &str, text: &str) -> Vec<Chunk> {
    chunk_text(super::lang_of(path), text)
}

/// [`chunk_file`] for an explicit lang (as from [`super::lang_in`]).
pub fn chunk_text(lang: Option<&str>, text: &str) -> Vec<Chunk> {
    let lines: Vec<&str> = text.lines().collect();
    let spans = match lang {
        Some(lang @ ("pdf" | "docx" | "html")) => return document::chunks(&lines, lang == "pdf"),
        Some("markdown") => markdown::spans(&lines),
        Some(lang) => {
            treesitter::spans(lang, text, lines.len()).unwrap_or_else(|| lines::spans(&lines))
        }
        None => lines::spans(&lines),
    };
    let mut out = Vec::new();
    for span in spans {
        for (s, e) in windows(&lines, span.start, span.end, MAX_LINES) {
            let body = lines[s..=e].join("\n");
            let content = match span.sig {
                Some(sig) if sig < s => format!("{}\n{body}", lines[sig]),
                _ => body,
            };
            out.push(Chunk {
                ord: out.len() as u32,
                kind: span.kind.to_string(),
                symbol: span.symbol.clone(),
                start_line: s as u32 + 1,
                end_line: e as u32 + 1,
                content,
            });
        }
    }
    out
}

/// Consecutive windows of `size` rows over `start..=end`, each trimmed to its non-blank
/// rows; all-blank windows are dropped.
fn windows(lines: &[&str], start: usize, end: usize, size: usize) -> Vec<(usize, usize)> {
    let blank = |r: usize| lines.get(r).is_none_or(|l| l.trim().is_empty());
    let mut out = Vec::new();
    let mut s = start;
    while s <= end && s < lines.len() {
        while s <= end && blank(s) {
            s += 1;
        }
        if s > end {
            break;
        }
        let mut e = (s + size - 1).min(end);
        let next = e + 1;
        while blank(e) {
            e -= 1;
        }
        out.push((s, e));
        s = next;
    }
    out
}
