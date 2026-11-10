//! Walking a source root: the files that may be indexed.

use std::path::Path;

use hoard_core::secrets::{find_secret_line, is_secret_path};
use ignore::WalkBuilder;

const DEFAULT_IGNORES: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "__pycache__",
];
pub(crate) const MAX_BYTES: u64 = 1024 * 1024;

/// Indexable files under `root`, as sorted `/`-separated paths relative to it.
/// Honours `.gitignore`, `.ignore` and git excludes (repo or not), skips default-ignored dirs,
/// files over 1 MB, binaries (NUL in the first 8 KB) and secrets.
pub fn walk(root: &Path) -> Vec<String> {
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| {
            !(e.file_type().is_some_and(|t| t.is_dir())
                && DEFAULT_IGNORES.contains(&e.file_name().to_string_lossy().as_ref()))
        })
        .build();
    let mut files = Vec::new();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                eprintln!("skip (error): {e}");
                continue;
            }
        };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if is_secret_path(&rel) {
            eprintln!("skip (secret): {rel}");
            continue;
        }
        if entry.metadata().map_or(true, |m| m.len() > MAX_BYTES) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        if bytes[..bytes.len().min(8192)].contains(&0) {
            continue;
        }
        if find_secret_line(&String::from_utf8_lossy(&bytes)).is_some() {
            eprintln!("skip (secret): {rel}");
            continue;
        }
        files.push(rel);
    }
    files.sort();
    files
}
