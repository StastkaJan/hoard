//! Readers: file bytes -> the text that is redacted, chunked, indexed and served by `read`.
//! PDF (text layer, `\x0c` line between pages), DOCX and HTML (headings as `#` lines);
//! every other file is lossy UTF-8. Line endings are `\n` either way.

mod docx;
mod markup;
mod pdf;

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Size cap for document files (code and text: `sources::MAX_BYTES`).
pub const MAX_DOC_BYTES: u64 = 50 * 1024 * 1024;
/// Extracted text over this is skipped, not truncated.
pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// Document extractions on this thread (tests count re-reads).
    pub static DOC_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// True for the document langs of [`super::lang_in`]: PDF, DOCX and (knowledge only) HTML.
pub fn is_document(lang: Option<&str>) -> bool {
    matches!(lang, Some("pdf" | "docx" | "html"))
}

/// Text of a file of `lang` ([`super::lang_in`]); `Err` is the skip reason (`no text`,
/// `unreadable`, `too large`).
pub fn text(lang: Option<&str>, bytes: &[u8]) -> Result<String, &'static str> {
    #[cfg(test)]
    if is_document(lang) {
        DOC_READS.with(|n| n.set(n.get() + 1));
    }
    // Parsers of untrusted binaries may panic; that is an unreadable file, not a crash.
    let got = catch_unwind(AssertUnwindSafe(|| match lang {
        Some("pdf") => pdf::text(bytes),
        Some("docx") => docx::text(bytes),
        Some("html") => Ok(markup::html(&String::from_utf8_lossy(bytes))),
        _ => Ok(String::from_utf8_lossy(bytes).into_owned()),
    }))
    .unwrap_or(Err("unreadable"))?;
    let text = got.replace("\r\n", "\n");
    if is_document(lang) {
        if text.trim().is_empty() {
            return Err("no text");
        }
        if text.len() > MAX_TEXT_BYTES {
            return Err("too large");
        }
    }
    Ok(text)
}
