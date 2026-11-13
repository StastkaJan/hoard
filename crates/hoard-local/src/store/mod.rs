//! SQLite index: schema, migrations, per-file replace and keyword candidates.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hoard_core::model::{Chunk, File, Note, Ref, Source, SourceKind, Symbol};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Result, TransactionBehavior, params};

/// Applied in order; `PRAGMA user_version` = number applied. Never edit a shipped entry, append.
const MIGRATIONS: &[&str] = &[
    include_str!("0001_init.sql"),
    include_str!("0002_porter.sql"),
    include_str!("0003_symbols.sql"),
    include_str!("0004_notes.sql"),
    include_str!("0005_proposals.sql"),
    include_str!("0006_file_content.sql"),
];

mod notes;
mod proposals;
mod symbols;
mod sync;
mod vector;

pub struct Store {
    db: Connection,
}

/// Restricts `keyword_candidates`. The default searches every source, tests included
/// (`rank::score` down-ranks them).
#[derive(Debug, Default, Clone)]
pub struct Filter {
    /// Source names; empty means all.
    pub sources: Vec<String>,
    /// `Code` or `Knowledge` also match `both` sources; `None` or `Both` match everything.
    pub kind: Option<SourceKind>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeywordHit {
    pub chunk_id: i64,
    pub source: String,
    pub path: String,
    pub lang: String,
    pub is_test: bool,
    pub kind: String,
    pub symbol: Option<String>,
    pub start_line: u32,
    pub end_line: u32,
    pub content: String,
    /// SQLite `bm25()`: lower (more negative) is better.
    pub bm25: f64,
}

impl Store {
    /// `$HOARD_HOME/hoard.db`.
    pub fn default_path() -> PathBuf {
        crate::config::hoard_home().join("hoard.db")
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            // A missing dir surfaces as SQLITE_CANTOPEN below; no need to report it twice.
            let _ = std::fs::create_dir_all(dir);
        }
        vector::register();
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        vector::register();
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut db: Connection) -> Result<Self> {
        db.busy_timeout(Duration::from_secs(5))?;
        // The WAL switch upgrades a read lock to a write lock, which SQLite never retries via
        // busy_timeout: another process converting the same fresh DB fails it at once.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            // In-memory databases answer "memory"; that is fine.
            match db.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))
            {
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                r => break r.map(drop)?,
            }
        }
        db.pragma_update(None, "foreign_keys", true)?;
        // IMMEDIATE + re-read inside: two processes opening a fresh DB migrate once.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for (i, sql) in (1..).zip(MIGRATIONS).skip_while(|(i, _)| *i <= version) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", i)?;
        }
        tx.commit()?;
        Ok(Self { db })
    }

    /// Insert or update by name; returns the source id.
    pub fn upsert_source(&self, s: &Source) -> Result<i64> {
        self.db.query_row(
            "INSERT INTO source(name, root, kind, writable, auto_approve, push)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(name) DO UPDATE SET root = excluded.root, kind = excluded.kind,
                 writable = excluded.writable, auto_approve = excluded.auto_approve,
                 push = excluded.push
             RETURNING id",
            params![
                s.name,
                s.root,
                s.kind.as_str(),
                s.writable,
                s.auto_approve,
                s.push
            ],
            |r| r.get(0),
        )
    }

    /// Deletes the source and, by cascade, its files, chunks and FTS rows. Unknown names are a no-op.
    pub fn remove_source(&self, name: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM source WHERE name = ?1", [name])
            .map(drop)
    }

    /// Names of every source in the index whose root is on this host (not pushed here).
    pub fn source_names(&self) -> Result<Vec<String>> {
        let mut st = self
            .db
            .prepare("SELECT name FROM source WHERE root != ''")?;
        st.query_map([], |r| r.get(0))?.collect()
    }

    /// `path -> hash` of every indexed file in the source.
    pub fn file_hashes(&self, source: &str) -> Result<HashMap<String, String>> {
        let mut st = self.db.prepare(
            "SELECT f.path, f.hash FROM file f JOIN source s ON s.id = f.source_id WHERE s.name = ?1",
        )?;
        st.query_map([source], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// Whether `(source, path)` is in the index; `path` in stored form (relative, `/`).
    pub fn has_file(&self, source: &str, path: &str) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM file f JOIN source s ON s.id = f.source_id
                            WHERE s.name = ?1 AND f.path = ?2)",
            [source, path],
            |r| r.get(0),
        )
    }

    /// Replaces `file` and all its chunks in one transaction. `file.source` must exist.
    pub fn replace_file(&mut self, file: &File, chunks: &[Chunk]) -> Result<()> {
        self.replace_file_with(file, chunks, &[], &[], None)
    }

    /// [`Self::replace_file`] plus the file's symbols, references and note (markdown), same
    /// transaction.
    pub fn replace_file_with(
        &mut self,
        file: &File,
        chunks: &[Chunk],
        defs: &[Symbol],
        refs: &[Ref],
        note: Option<&Note>,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        insert_file(&tx, file, chunks, defs, refs, note, None)?;
        tx.commit()
    }

    /// Unknown paths are a no-op.
    pub fn delete_file(&self, source: &str, path: &str) -> Result<()> {
        self.db
            .execute(
                "DELETE FROM file WHERE path = ?2
                 AND source_id = (SELECT id FROM source WHERE name = ?1)",
                [source, path],
            )
            .map(drop)
    }

    /// `(files, chunks)` in the source; `None` if it is not in the index.
    pub fn counts(&self, source: &str) -> Result<Option<(i64, i64)>> {
        self.db
            .query_row(
                "SELECT (SELECT count(*) FROM file f WHERE f.source_id = s.id),
                        (SELECT count(*) FROM chunk c JOIN file f ON f.id = c.file_id
                         WHERE f.source_id = s.id)
                 FROM source s WHERE s.name = ?1",
                [source],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    /// BM25 top `limit` chunks matching any of `terms`, best first. Terms are matched literally.
    pub fn keyword_candidates(
        &self,
        terms: &[String],
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<KeywordHit>> {
        let Some(expr) = match_expr(terms) else {
            return Ok(Vec::new());
        };
        self.candidates(
            "bm25(chunk_fts) AS score FROM chunk_fts JOIN chunk c ON c.id = chunk_fts.rowid",
            "chunk_fts MATCH ?1",
            "score",
            Value::Text(expr),
            filter,
            limit,
        )
    }

    /// Chunks whose symbol is `name` or ends in `.name` (`Type.method`), in index order;
    /// `bm25` is 0.
    /// shortcut: no index on `chunk.symbol`, so this scans every chunk; add one (or the 2.3
    /// symbols table) when search latency on big sources needs it.
    pub fn symbol_candidates(
        &self,
        name: &str,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<KeywordHit>> {
        self.candidates(
            "0.0 AS score FROM chunk c",
            "(c.symbol = ?1 OR (length(c.symbol) > length(?1)
               AND substr(c.symbol, -length(?1) - 1) = '.' || ?1))",
            "c.id",
            Value::Text(name.into()),
            filter,
            limit,
        )
    }

    /// `SELECT <hit columns>, <score_from> JOIN file/source WHERE <cond on ?1> AND filter`.
    fn candidates(
        &self,
        score_from: &str,
        cond: &str,
        order: &str,
        arg: Value,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<KeywordHit>> {
        let kind = match filter.kind {
            None | Some(SourceKind::Both) => Value::Null,
            Some(k) => Value::Text(k.as_str().into()),
        };
        let mut sql = format!(
            "SELECT c.id, s.name, f.path, f.lang, f.is_test, c.kind, c.symbol,
                    c.start_line, c.end_line, c.content, {score_from}
             JOIN file f ON f.id = c.file_id
             JOIN source s ON s.id = f.source_id
             WHERE {cond}
               AND (?2 IS NULL OR s.kind IN (?2, 'both'))"
        );
        let mut args = vec![
            arg,
            kind,
            Value::Integer(limit.try_into().unwrap_or(i64::MAX)),
        ];
        if !filter.sources.is_empty() {
            let marks: Vec<String> = (0..filter.sources.len())
                .map(|i| format!("?{}", i + 4))
                .collect();
            sql += &format!(" AND s.name IN ({})", marks.join(", "));
            args.extend(filter.sources.iter().cloned().map(Value::Text));
        }
        sql += &format!(" ORDER BY {order} LIMIT ?3");
        let mut st = self.db.prepare(&sql)?;
        st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok(KeywordHit {
                chunk_id: r.get(0)?,
                source: r.get(1)?,
                path: r.get(2)?,
                lang: r.get(3)?,
                is_test: r.get(4)?,
                kind: r.get(5)?,
                symbol: r.get(6)?,
                start_line: r.get(7)?,
                end_line: r.get(8)?,
                content: r.get(9)?,
                bm25: r.get(10)?,
            })
        })?
        .collect()
    }
}

/// Replaces `file` (of an existing source) and its rows inside `tx`; `content` only for files
/// pushed to this host.
fn insert_file(
    tx: &rusqlite::Transaction,
    file: &File,
    chunks: &[Chunk],
    defs: &[Symbol],
    refs: &[Ref],
    note: Option<&Note>,
    content: Option<&str>,
) -> Result<()> {
    let source_id: i64 = tx.query_row(
        "SELECT id FROM source WHERE name = ?1",
        [&file.source],
        |r| r.get(0),
    )?;
    tx.execute(
        "DELETE FROM file WHERE source_id = ?1 AND path = ?2",
        params![source_id, file.path],
    )?;
    let file_id: i64 = tx.query_row(
        "INSERT INTO file(source_id, path, lang, hash, is_test, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING id",
        params![
            source_id,
            file.path,
            file.lang,
            file.hash,
            file.is_test,
            content
        ],
        |r| r.get(0),
    )?;
    let mut st = tx.prepare(
        "INSERT INTO chunk(file_id, ord, kind, symbol, start_line, end_line, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for c in chunks {
        st.execute(params![
            file_id,
            c.ord,
            c.kind,
            c.symbol,
            c.start_line,
            c.end_line,
            c.content
        ])?;
    }
    symbols::insert(tx, file_id, defs, refs)?;
    if let Some(n) = note {
        notes::insert(tx, file_id, n)?;
    }
    Ok(())
}

/// Each term as an FTS5 string (`"` doubled), OR-ed, so no input is FTS syntax. `None` if no terms.
fn match_expr(terms: &[String]) -> Option<String> {
    let quoted: Vec<String> = terms
        .iter()
        .filter(|t| !t.trim().is_empty())
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    (!quoted.is_empty()).then(|| quoted.join(" OR "))
}
