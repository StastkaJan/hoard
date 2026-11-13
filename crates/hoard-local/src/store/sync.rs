//! Pushed sources (plan 4.3–4.5): on a remote they are `source` rows with root `''` whose files
//! carry `content`; on the client, the parts of an indexed file that `hoard push` sends.

use hoard_core::model::{Chunk, File, Proposal, Ref, Source, SourceKind};
use hoard_core::sync::{PushFile, RemoteProposal};
use rusqlite::{OptionalExtension, Result, params};

use super::Store;

/// `(lang, is_test, chunks, refs)` of one indexed file.
pub type FileParts = (String, bool, Vec<Chunk>, Vec<Ref>);

impl Store {
    /// Sources pushed to this host (root `''`), by name.
    pub fn pushed_sources(&self) -> Result<Vec<Source>> {
        let mut st = self
            .db
            .prepare("SELECT name, kind, writable FROM source WHERE root = '' ORDER BY name")?;
        st.query_map([], |r| {
            let kind: String = r.get(1)?;
            Ok(Source {
                name: r.get(0)?,
                root: String::new(),
                kind: kind.parse().unwrap_or(SourceKind::Both),
                writable: r.get(2)?,
                auto_approve: false,
                push: true,
            })
        })?
        .collect()
    }

    /// The root of a source row, if any (`''` = pushed here).
    pub fn source_root(&self, name: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT root FROM source WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()
    }

    /// Replaces `files` of a pushed source in one transaction.
    pub fn put_pushed(&self, source: &str, files: &[PushFile]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for f in files {
            let file = File {
                source: source.into(),
                path: f.path.clone(),
                lang: f.lang.clone(),
                hash: f.hash.clone(),
                is_test: f.is_test,
            };
            super::insert_file(
                &tx,
                &file,
                &f.chunks,
                &f.symbols,
                &f.refs,
                f.note.as_ref(),
                Some(&f.content),
            )?;
        }
        tx.commit()
    }

    pub fn delete_files(&self, source: &str, paths: &[String]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for p in paths {
            tx.execute(
                "DELETE FROM file WHERE path = ?2
                 AND source_id = (SELECT id FROM source WHERE name = ?1)",
                [source, p],
            )?;
        }
        tx.commit()
    }

    /// `(hash, content)` of a pushed file, by exact key.
    pub fn file_content(&self, source: &str, path: &str) -> Result<Option<(String, String)>> {
        self.db
            .query_row(
                "SELECT f.hash, f.content FROM file f JOIN source s ON s.id = f.source_id
                 WHERE s.name = ?1 AND f.path = ?2 AND f.content IS NOT NULL",
                [source, path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    /// `(lang, is_test, chunks, refs)` of an indexed file, for `hoard push`.
    pub fn file_parts(&self, source: &str, path: &str) -> Result<Option<FileParts>> {
        let Some((id, lang, is_test)) = self
            .db
            .query_row(
                "SELECT f.id, f.lang, f.is_test FROM file f JOIN source s ON s.id = f.source_id
                 WHERE s.name = ?1 AND f.path = ?2",
                [source, path],
                |r| Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let chunks = self
            .db
            .prepare(
                "SELECT ord, kind, symbol, start_line, end_line, content FROM chunk
                 WHERE file_id = ?1 ORDER BY ord",
            )?
            .query_map([id], |r| {
                Ok(Chunk {
                    ord: r.get(0)?,
                    kind: r.get(1)?,
                    symbol: r.get(2)?,
                    start_line: r.get(3)?,
                    end_line: r.get(4)?,
                    content: r.get(5)?,
                })
            })?
            .collect::<Result<_>>()?;
        let refs = self
            .db
            .prepare("SELECT name, line, ctx FROM ref WHERE file_id = ?1 ORDER BY id")?
            .query_map([id], |r| {
                Ok(Ref {
                    name: r.get(0)?,
                    line: r.get(1)?,
                    ctx: r.get(2)?,
                })
            })?
            .collect::<Result<_>>()?;
        Ok(Some((lang, is_test, chunks, refs)))
    }

    /// A proposal row holding its content (pushed source on a remote).
    pub fn insert_row_proposal(
        &self,
        p: &Proposal,
        content: &str,
        base_hash: Option<&str>,
    ) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO proposal(id, source_id, path, base_hash, content, reason, author, status)
                 SELECT ?1, id, ?2, ?3, ?4, ?5, ?6, ?7 FROM source WHERE name = ?8",
                params![
                    p.id, p.path, base_hash, content, p.reason, p.author, p.status, p.source
                ],
            )
            .map(drop)
    }

    /// Proposals of pushed sources in `status`, oldest first.
    pub fn row_proposals(&self, status: &str) -> Result<Vec<RemoteProposal>> {
        self.db
            .prepare(
                "SELECT p.id, s.name, p.path, p.base_hash, p.content, p.reason, p.author
                 FROM proposal p JOIN source s ON s.id = p.source_id
                 WHERE p.status = ?1 AND p.content IS NOT NULL ORDER BY p.created_at, p.id",
            )?
            .query_map([status], |r| {
                Ok(RemoteProposal {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    path: r.get(2)?,
                    base_hash: r.get(3)?,
                    content: r.get(4)?,
                    reason: r.get(5)?,
                    author: r.get(6)?,
                })
            })?
            .collect()
    }

    /// The content held by a row proposal (`None` for git-branch proposals).
    pub fn row_proposal_content(&self, id: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT content FROM proposal WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .map(Option::flatten)
    }

    /// `approved` → `status` for a row proposal; already `status` counts (idempotent ack).
    pub fn finish_proposal(&self, id: &str, status: &str) -> Result<bool> {
        self.db
            .execute(
                "UPDATE proposal SET status = ?2, decided_at = unixepoch()
                 WHERE id = ?1 AND content IS NOT NULL AND status IN ('approved', ?2)",
                [id, status],
            )
            .map(|n| n > 0)
    }
}
