//! Plain data types shared by every host (see `docs/architecture.md`, Data model).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Code,
    Knowledge,
    Both,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Knowledge => "knowledge",
            Self::Both => "both",
        }
    }
}

impl std::str::FromStr for SourceKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "code" => Ok(Self::Code),
            "knowledge" => Ok(Self::Knowledge),
            "both" => Ok(Self::Both),
            _ => Err(format!("unknown kind {s} (want code, knowledge or both)")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    /// Canonical absolute path on the owning host.
    pub root: String,
    pub kind: SourceKind,
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    pub auto_approve: bool,
    #[serde(default)]
    pub push: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub source: String,
    /// Relative to the source root, `/`-separated.
    pub path: String,
    pub lang: String,
    pub hash: String,
    pub is_test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    /// Position in the file; neighbours are `ord ± 1`.
    pub ord: u32,
    pub kind: String,
    pub symbol: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub content: String,
}

/// Store row id of a chunk (SQLite rowid locally, D1 id on the Worker).
pub type ChunkId = i64;
