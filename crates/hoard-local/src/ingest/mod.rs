//! Ingest pipeline pieces: reading, language detection, test-path detection and chunking.

pub mod chunk;
pub mod read;
pub mod symbols;

use hoard_core::model::SourceKind;

pub use chunk::{chunk_file, chunk_text};

/// Language id by file extension; `None` means unknown (line-window chunking).
pub fn lang_of(path: &str) -> Option<&'static str> {
    let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "py" => "python",
        "md" | "markdown" => "markdown",
        "pdf" => "pdf",
        "docx" => "docx",
        "html" | "htm" => "html",
        _ => return None,
    })
}

/// [`lang_of`] as indexed in a source of `kind`: HTML is a document in knowledge sources
/// and plain text in code sources, where its markup and inline scripts are the code.
pub fn lang_in(path: &str, kind: SourceKind) -> Option<&'static str> {
    lang_of(path).filter(|l| *l != "html" || kind == SourceKind::Knowledge)
}

/// True for paths that look like tests (`tests/`, `test/`, `__tests__/`, `*_test.*`,
/// `*.test.*`, `*.spec.*`, `test_*.py`).
pub fn is_test_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let in_test_dir = dirs
        .split('/')
        .any(|d| matches!(d, "tests" | "test" | "__tests__"));
    let stem = name.split_once('.').map_or(name, |(s, _)| s);
    in_test_dir
        || stem.ends_with("_test")
        || name.contains(".test.")
        || name.contains(".spec.")
        || (name.starts_with("test_") && name.ends_with(".py"))
}
