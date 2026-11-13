//! sqlite-vec vectors and `expand` context. `chunk_vec` (rowid = chunk id) is created at runtime
//! once the embedder, and so the dimension, is known; model id + dim live in `meta`.

use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Result, ffi, params};

use super::{Filter, KeywordHit, Store};

/// Longest text sent per chunk (chars): local models truncate at ~512 tokens anyway, and this
/// keeps OpenAI-compatible requests under their 8k-token input limit.
const MAX_DOC_CHARS: usize = 4000;

/// sqlite-vec is statically linked; register it for every connection opened afterwards.
pub(super) fn register() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        // SAFETY: the crate declares the standard extension entry point without its arguments.
        #[allow(clippy::missing_transmute_annotations)]
        let init = std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
        assert_eq!(ffi::sqlite3_auto_extension(Some(init)), ffi::SQLITE_OK);
    });
}

fn blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

impl Store {
    /// `(model id, dim)` the stored vectors were made with; `None` before the first embed.
    pub fn vector_model(&self) -> Result<Option<(String, usize)>> {
        let get = |key: &str| -> Result<Option<String>> {
            self.db
                .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
                .optional()
        };
        Ok(match (get("embed_model")?, get("embed_dim")?) {
            (Some(m), Some(d)) => d.parse().ok().map(|d| (m, d)),
            _ => None,
        })
    }

    /// Makes `chunk_vec` hold vectors of `model`: another model or dim drops and recreates
    /// only it (chunks, FTS rows untouched), so every chunk is re-embedded. Returns whether it did.
    pub fn ensure_vectors(&self, model: &str, dim: usize) -> Result<bool> {
        if self.vector_model()? == Some((model.to_string(), dim)) {
            return Ok(false);
        }
        let tx = self.db.unchecked_transaction()?;
        tx.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS chunk_vec_ad;
             DROP TABLE IF EXISTS chunk_vec;
             CREATE VIRTUAL TABLE chunk_vec USING vec0(embedding float[{dim}] distance_metric=cosine);
             CREATE TRIGGER chunk_vec_ad AFTER DELETE ON chunk BEGIN
                 DELETE FROM chunk_vec WHERE rowid = old.id;
             END;"
        ))?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES ('embed_model', ?1), ('embed_dim', ?2)",
            params![model, dim.to_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Chunks of `source` without a vector (new, changed, or failed before), as
    /// `(chunk id, text to embed)`. Needs `ensure_vectors` first.
    pub fn chunks_without_vector(&self, source: &str) -> Result<Vec<(i64, String)>> {
        // Path and symbol go in too: they often say what a chunk is about when its body does not.
        // Length order: a batch pads to its longest text, so similar lengths embed ~25 % faster.
        let mut st = self.db.prepare(&format!(
            "SELECT c.id, substr(f.path || char(10) || coalesce(c.symbol || char(10), '')
                                 || c.content, 1, {MAX_DOC_CHARS})
             FROM chunk c JOIN file f ON f.id = c.file_id JOIN source s ON s.id = f.source_id
             WHERE s.name = ?1 AND c.id NOT IN (SELECT rowid FROM chunk_vec)
             ORDER BY length(c.content), c.id"
        ))?;
        st.query_map([source], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// Stores vectors (rowid = chunk id) in one transaction; returns how many. Skips chunks
    /// deleted meanwhile (e.g. another process removed the source during a long embed) and
    /// replaces a stale vector at the same rowid, so a reused chunk id cannot collide.
    pub fn put_vectors(&self, rows: &[(i64, Vec<f32>)]) -> Result<usize> {
        let tx = self.db.unchecked_transaction()?;
        let mut stored = 0;
        {
            let mut exists = tx.prepare("SELECT EXISTS (SELECT 1 FROM chunk WHERE id = ?1)")?;
            let mut del = tx.prepare("DELETE FROM chunk_vec WHERE rowid = ?1")?;
            let mut ins = tx.prepare("INSERT INTO chunk_vec(rowid, embedding) VALUES (?1, ?2)")?;
            for (id, v) in rows {
                if !exists.query_row([id], |r| r.get::<_, bool>(0))? {
                    continue;
                }
                del.execute([id])?;
                ins.execute(params![id, blob(v)])?;
                stored += 1;
            }
        }
        tx.commit()?;
        Ok(stored)
    }

    /// Nearest chunks to `query` by cosine distance (in `bm25`: lower is better), best first.
    pub fn vector_candidates(
        &self,
        query: &[f32],
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<KeywordHit>> {
        // shortcut: KNN runs before the source/kind filter, so a filtered search over-fetches 8x
        // and can still come up short; move source/kind into vec0 partition/metadata columns
        // if filtered recall suffers.
        let filtered = !filter.sources.is_empty() || filter.kind.is_some();
        let k = if filtered { limit * 8 } else { limit }.min(4096);
        self.candidates(
            &format!(
                "v.distance AS score FROM (SELECT rowid, distance FROM chunk_vec
                     WHERE embedding MATCH ?1 AND k = {k}) v
                 JOIN chunk c ON c.id = v.rowid"
            ),
            "1",
            "score",
            Value::Blob(blob(query)),
            filter,
            limit,
        )
    }

    /// `expand`: the chunks next to each of `ids` (`ord ± 1`, same file) and their files'
    /// header chunks, in index order; `bm25` is 0.
    pub fn context_chunks(&self, ids: &[i64]) -> Result<Vec<KeywordHit>> {
        let list: Vec<String> = ids.iter().map(i64::to_string).collect();
        self.candidates(
            "0.0 AS score FROM chunk c",
            "c.id IN (SELECT n.id FROM chunk h JOIN chunk n ON n.file_id = h.file_id
                        AND (abs(n.ord - h.ord) = 1 OR n.kind = 'header')
                      WHERE h.id IN (SELECT value FROM json_each(?1)))",
            "c.id",
            Value::Text(format!("[{}]", list.join(","))),
            &Filter::default(),
            ids.len() * 3,
        )
    }
}
