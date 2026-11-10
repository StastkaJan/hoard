//! Fallback for unknown languages and parse errors: fixed windows, no overlap.

use super::{Span, WINDOW_LINES, windows};

pub(super) fn spans(lines: &[&str]) -> Vec<Span> {
    windows(lines, 0, lines.len().saturating_sub(1), WINDOW_LINES)
        .into_iter()
        .map(|(start, end)| Span {
            kind: "lines",
            symbol: None,
            start,
            end,
            sig: None,
        })
        .collect()
}
