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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// A definition found by a tree-sitter tag query. Lines 1-based inclusive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    pub name: String,
    /// `function`, `method`, `class`, `struct`, `enum`, `trait`, `interface`, `type`, `module`, …
    pub kind: String,
    /// Enclosing class/impl/trait/module name.
    pub parent: Option<String>,
    /// First line of the definition, trimmed.
    pub signature: String,
    pub start_line: u32,
    pub end_line: u32,
    /// Leading doc comment (or Python docstring), trimmed.
    pub doc: Option<String>,
}

/// A name-match reference (call site, `new X`, impl, …); not type-resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub name: String,
    pub line: u32,
    /// The referencing line, trimmed.
    pub ctx: String,
}

/// A markdown file's frontmatter, title and links (`notes::parse`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Frontmatter `title`, else the first `# ` heading, else the file stem.
    pub title: String,
    /// `type`: one of `notes::TYPES`.
    pub kind: String,
    pub tags: Vec<String>,
    /// The whole frontmatter mapping (empty if none or unusable).
    pub meta: serde_json::Map<String, serde_json::Value>,
    /// Source-relative paths, or `[[key]]` (lowercased title or stem) for wiki links.
    pub links: Vec<String>,
}

/// An agent proposal awaiting (or past) human review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// ULID; the git branch is `proposal/<id>`.
    pub id: String,
    pub source: String,
    pub path: String,
    pub reason: String,
    pub author: String,
    /// `open`, `approved`, `rejected`, `applied` or `conflict`.
    pub status: String,
    /// Unix seconds.
    pub created_at: i64,
}
