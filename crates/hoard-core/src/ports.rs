//! What a host must provide to the shared surfaces (MCP now; web API later).

use crate::model::{Note, SourceKind, Symbol};
use crate::rank::FileHits;

/// What the host can do; tools are listed from this, never from "which host is this".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// git log/blame available (gates `history` once it exists).
    pub git: bool,
    /// Source roots are on this host's disk.
    pub fs: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchParams {
    pub query: String,
    /// Source names; empty means all.
    pub sources: Vec<String>,
    /// `None` means code and knowledge.
    pub kind: Option<SourceKind>,
    pub include_tests: bool,
    pub limit: usize,
    /// Add each hit's neighbour chunks (`ord ± 1`) and its file's header chunk.
    pub expand: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceInfo {
    pub name: String,
    pub kind: SourceKind,
    pub root: String,
    /// `(files, chunks)`; `None` if never indexed.
    pub indexed: Option<(i64, i64)>,
    /// This process is running the initial background index (it holds the indexer lock).
    pub indexing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SymbolHit {
    pub source: String,
    pub path: String,
    pub symbol: Symbol,
    /// Not an exact name match.
    pub fuzzy: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RefHit {
    pub source: String,
    pub path: String,
    pub line: u32,
    pub ctx: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoteHit {
    pub source: String,
    pub path: String,
    pub note: Note,
}

// cf-adapt(CF2): no Send bound because Workers futures are !Send. Remove: add `+ Send` to the futures (`-> impl Future<Output = ..> + Send`) and use the multi-thread runtime.
#[allow(async_fn_in_trait)]
pub trait Backend {
    async fn search(&self, p: &SearchParams) -> Result<Vec<FileHits>, String>;
    /// Whole file, or 1-based inclusive `start..=end` lines, of a registered source.
    async fn read(
        &self,
        source: &str,
        path: &str,
        start: Option<u32>,
        end: Option<u32>,
    ) -> Result<String, String>;
    async fn sources(&self) -> Result<Vec<SourceInfo>, String>;
    /// Definitions named exactly `name`; if none, case-insensitive prefix/contains matches.
    async fn symbol(
        &self,
        name: &str,
        source: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SymbolHit>, String>;
    /// Name-match references, ordered by source, path, line.
    async fn references(
        &self,
        name: &str,
        source: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RefHit>, String>;
    /// Symbols of one indexed file in line order.
    async fn outline(&self, source: &str, path: &str) -> Result<Vec<Symbol>, String>;
    /// Most-referenced definitions of a source, grouped by file, within `budget_tokens`.
    async fn repo_map(&self, source: &str, budget_tokens: usize) -> Result<String, String>;
    /// Indexed notes by exact path or case-insensitive title, optionally in one source.
    async fn notes(
        &self,
        source: Option<&str>,
        path: Option<&str>,
        title: Option<&str>,
    ) -> Result<Vec<NoteHit>, String>;
    /// Paths of files in `source` linking to the note at `path`.
    async fn backlinks(&self, source: &str, path: &str) -> Result<Vec<String>, String>;
    /// Every `type: skill` and `type: tone` note, ordered by source and path.
    async fn prompt_notes(&self) -> Result<Vec<NoteHit>, String>;
    fn caps(&self) -> Caps;
}

// cf-adapt(CF2): no Send bound because Workers futures are !Send. Remove: add `+ Send` to the futures (`-> impl Future<Output = ..> + Send`) and use the multi-thread runtime.
/// Text -> vector model. Documents and queries are separate calls because many models
/// want a different prefix on each.
#[allow(async_fn_in_trait)]
pub trait Embedder {
    /// Model id including the provider (`local/Xenova/bge-small-en-v1.5`); stored in `meta`.
    fn id(&self) -> &str;
    fn dim(&self) -> usize;
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, String>;
}
