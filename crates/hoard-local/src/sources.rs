//! Walking a source root: the files that may be indexed.

use std::path::Path;

use hoard_core::model::SourceKind;
use hoard_core::secrets::is_secret_path;
use ignore::WalkBuilder;

use crate::ingest::lang_in;
use crate::ingest::read::{MAX_DOC_BYTES, is_document};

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

/// Size cap for a file of `lang` ([`lang_in`]): 50 MB for documents, 1 MB for the rest.
pub(crate) fn max_bytes(lang: Option<&str>) -> u64 {
    if is_document(lang) {
        MAX_DOC_BYTES
    } else {
        MAX_BYTES
    }
}

/// Indexable files under `root`, as sorted `/`-separated paths relative to it.
/// Honours `.gitignore`, `.ignore` and git excludes (repo or not), skips default-ignored dirs,
/// files over [`max_bytes`] (logged for documents), binaries (NUL in the first 8 KB; documents exempt) and
/// secret paths. Secret lines are redacted by the indexer, on the text it indexes.
pub fn walk(root: &Path) -> Vec<String> {
    walk_under(root, "", SourceKind::Code)
}

/// [`walk`] restricted to `rel` (a `/`-separated file or dir under `root`; `""` = all), for a
/// source of `kind`. Only `rel`'s ancestors are descended, so their ignore files still apply.
pub fn walk_under(root: &Path, rel: &str, kind: SourceKind) -> Vec<String> {
    let target = root.join(rel);
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(move |e| {
            let p = e.path();
            (target.starts_with(p) || p.starts_with(&target))
                && !(e.file_type().is_some_and(|t| t.is_dir())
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
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let lang = lang_in(&rel, kind);
        if meta.len() > max_bytes(lang) {
            // Only documents are expected to be big enough to matter; other files skip quietly.
            if is_document(lang) {
                eprintln!("skip (too large): {rel}");
            }
            continue;
        }
        if is_document(lang) {
            files.push(rel);
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        if bytes[..bytes.len().min(8192)].contains(&0) {
            continue;
        }
        files.push(rel);
    }
    files.sort();
    files
}
