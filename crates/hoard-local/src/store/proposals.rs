//! Proposal rows (plan 3.3). Any process may write these, not just the indexer.

use hoard_core::model::{Proposal, Source};
use rusqlite::{OptionalExtension, Result, Row, params};

use super::Store;

const COLS: &str = "p.id, s.name, p.path, p.reason, p.author, p.status, p.created_at
                    FROM proposal p JOIN source s ON s.id = p.source_id";

fn row(r: &Row) -> Result<Proposal> {
    Ok(Proposal {
        id: r.get(0)?,
        source: r.get(1)?,
        path: r.get(2)?,
        reason: r.get(3)?,
        author: r.get(4)?,
        status: r.get(5)?,
        created_at: r.get(6)?,
    })
}

impl Store {
    pub fn insert_proposal(&self, src: &Source, p: &Proposal) -> Result<()> {
        // A source not indexed yet has no row; the proposal needs one (FK). Idempotent.
        self.db.execute(
            "INSERT INTO source(name, root, kind, writable, auto_approve, push)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(name) DO NOTHING",
            params![
                src.name,
                src.root,
                src.kind.as_str(),
                src.writable,
                src.auto_approve,
                src.push
            ],
        )?;
        self.db.execute(
            "INSERT INTO proposal(id, source_id, path, reason, author, status)
             SELECT ?1, id, ?2, ?3, ?4, ?5 FROM source WHERE name = ?6",
            params![p.id, p.path, p.reason, p.author, p.status, src.name],
        )?;
        Ok(())
    }

    /// Proposals waiting for a human (`open` or `conflict`), oldest first.
    pub fn pending_proposals(&self) -> Result<Vec<Proposal>> {
        let sql = format!(
            "SELECT {COLS} WHERE p.status IN ('open', 'conflict') ORDER BY p.created_at, p.id"
        );
        self.db.prepare(&sql)?.query_map([], row)?.collect()
    }

    pub fn proposal(&self, id: &str) -> Result<Option<Proposal>> {
        self.db
            .query_row(&format!("SELECT {COLS} WHERE p.id = ?1"), [id], row)
            .optional()
    }

    /// Moves a pending (`open` or `conflict`) proposal to `status`; false if none was pending,
    /// so of two concurrent decisions only the first lands.
    pub fn set_proposal_status(&self, id: &str, status: &str) -> Result<bool> {
        self.db
            .execute(
                "UPDATE proposal SET status = ?2, decided_at = unixepoch()
                 WHERE id = ?1 AND status IN ('open', 'conflict')",
                [id, status],
            )
            .map(|n| n > 0)
    }
}
