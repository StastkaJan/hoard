//! What a host must provide to the shared surfaces (MCP now; web API later).

use crate::model::SourceKind;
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
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceInfo {
    pub name: String,
    pub kind: SourceKind,
    pub root: String,
    /// `(files, chunks)`; `None` if never indexed.
    pub indexed: Option<(i64, i64)>,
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
    fn caps(&self) -> Caps;
}
