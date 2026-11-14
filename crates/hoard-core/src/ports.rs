//! What a host must provide to the shared surfaces (MCP now; web API later).

use crate::model::{Note, Proposal, SourceKind, Symbol};
use crate::rank::FileHits;

/// What the host can do; tools are listed from this, never from "which host is this".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// `git` runs on this host (gates `history` and `propose`).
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
    /// This process is running the initial background index (it holds the indexer lock)
    /// and has not finished this source yet.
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
    /// Innermost definition whose lines contain `line`, as `Parent::name` or `name`.
    pub enclosing: Option<String>,
    /// In a test file or inside a Rust `mod tests`.
    pub test: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NoteHit {
    pub source: String,
    pub path: String,
    pub note: Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Full hash; all zeros for lines not committed yet.
    pub hash: String,
    pub author: String,
    /// `YYYY-MM-DD HH:MM`, in the author's time zone.
    pub date: String,
    pub subject: String,
}

/// Lines `start..=end` (1-based) last changed by `commit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameRun {
    pub start: u32,
    pub end: u32,
    pub commit: Commit,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct History {
    /// Newest first.
    pub log: Vec<Commit>,
    /// Empty unless a line range was asked for.
    pub blame: Vec<BlameRun>,
}

/// An agent-written note or note edit; checked by `notes::proposal_path` and the MCP layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposeParams {
    pub source: String,
    /// Source-relative, `/`-separated, normalised `.md` path.
    pub path: String,
    /// Exactly one of `content` (whole new file) and `patch` (unified diff) is set.
    pub content: Option<String>,
    pub patch: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposed {
    pub id: String,
    /// Committed straight to the default branch (`auto_approve` source).
    pub applied: bool,
    /// Why an `auto_approve` proposal was left for human review instead.
    pub held: Option<String>,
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
    /// Name-match references, ordered by source, path, line, and how many test references
    /// were left out (always 0 with `include_tests`).
    async fn references(
        &self,
        name: &str,
        source: Option<&str>,
        include_tests: bool,
        limit: usize,
    ) -> Result<(Vec<RefHit>, usize), String>;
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
    /// git log of an indexed file (at most `limit`) and, with `lines` (1-based inclusive),
    /// its blame runs. Only called when `caps().git`.
    async fn history(
        &self,
        source: &str,
        path: &str,
        lines: Option<(u32, u32)>,
        limit: usize,
    ) -> Result<History, String>;
    /// Holds `p` aside for human review (or commits it, on `auto_approve` sources).
    async fn propose(&self, p: &ProposeParams) -> Result<Proposed, String>;
    /// Open and conflicting proposals, oldest first.
    async fn proposals(&self) -> Result<Vec<Proposal>, String>;
    /// A proposal and its unified diff against the default branch.
    async fn proposal_diff(&self, id: &str) -> Result<(Proposal, String), String>;
    /// A human's decision (`hoard review`, the web UI), never an MCP tool: merges an open or
    /// conflicting proposal into the default branch and says what happened.
    async fn approve(&self, id: &str) -> Result<String, String>;
    /// Drops an open or conflicting proposal; the row stays as `rejected`.
    async fn reject(&self, id: &str) -> Result<(), String>;
    /// `clientInfo.name` from MCP `initialize`: the author of later proposals.
    fn set_client(&self, name: &str);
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
