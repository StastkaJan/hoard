//! Note and link rows (plan 3.1).

use hoard_core::model::Note;
use hoard_core::notes;
use hoard_core::ports::NoteHit;
use rusqlite::{OptionalExtension, Params, Result, Row, Transaction, params};

use super::Store;

/// Rows of the file just inserted by `replace_file_with`.
pub(super) fn insert(tx: &Transaction, file_id: i64, n: &Note) -> Result<()> {
    tx.execute(
        "INSERT INTO note(file_id, title, type, tags_json, meta_json) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            file_id,
            n.title,
            n.kind,
            serde_json::to_string(&n.tags).unwrap_or_default(),
            serde_json::to_string(&n.meta).unwrap_or_default()
        ],
    )?;
    let mut st =
        tx.prepare("INSERT OR IGNORE INTO link(from_file, target_path) VALUES (?1, ?2)")?;
    for l in &n.links {
        st.execute(params![file_id, l])?;
    }
    Ok(())
}

fn hit(r: &Row) -> Result<NoteHit> {
    let json = |i: usize| -> Result<String> { r.get(i) };
    let mut links: Vec<String> = serde_json::from_str(&json(6)?).unwrap_or_default();
    links.sort();
    Ok(NoteHit {
        source: r.get(0)?,
        path: r.get(1)?,
        note: Note {
            title: r.get(2)?,
            kind: r.get(3)?,
            tags: serde_json::from_str(&json(4)?).unwrap_or_default(),
            meta: serde_json::from_str(&json(5)?).unwrap_or_default(),
            links,
        },
    })
}

impl Store {
    fn note_rows(&self, cond: &str, args: impl Params) -> Result<Vec<NoteHit>> {
        let sql = format!(
            "SELECT s.name, f.path, n.title, n.type, n.tags_json, n.meta_json,
                    (SELECT json_group_array(target_path) FROM link WHERE from_file = f.id)
             FROM note n JOIN file f ON f.id = n.file_id JOIN source s ON s.id = f.source_id
             WHERE {cond} ORDER BY s.name, f.path"
        );
        self.db.prepare(&sql)?.query_map(args, hit)?.collect()
    }

    /// Notes by exact path and/or title (case-insensitive, Unicode), optionally in one source.
    pub fn notes(
        &self,
        source: Option<&str>,
        path: Option<&str>,
        title: Option<&str>,
    ) -> Result<Vec<NoteHit>> {
        let mut hits = self.note_rows(
            "(?1 IS NULL OR s.name = ?1) AND (?2 IS NULL OR f.path = ?2)",
            params![source, path],
        )?;
        if let Some(t) = title {
            let t = t.to_lowercase();
            hits.retain(|h| h.note.title.to_lowercase() == t);
        }
        Ok(hits)
    }

    /// Every `type: skill` and `type: tone` note.
    pub fn prompt_notes(&self) -> Result<Vec<NoteHit>> {
        self.note_rows("n.type IN ('skill', 'tone')", [])
    }

    /// Other files of `source` linking to the note at `path` by path, title or stem.
    pub fn backlinks(&self, source: &str, path: &str) -> Result<Vec<String>> {
        let title: Option<String> = self
            .db
            .query_row(
                "SELECT n.title FROM note n JOIN file f ON f.id = n.file_id
                 JOIN source s ON s.id = f.source_id WHERE s.name = ?1 AND f.path = ?2",
                [source, path],
                |r| r.get(0),
            )
            .optional()?;
        let Some(title) = title else {
            return Ok(Vec::new());
        };
        let [p, t, s] = notes::link_keys(path, &title);
        let mut st = self.db.prepare(
            "SELECT DISTINCT f.path FROM link l JOIN file f ON f.id = l.from_file
             JOIN source s ON s.id = f.source_id
             WHERE s.name = ?1 AND l.target_path IN (?2, ?3, ?4) AND f.path != ?2
             ORDER BY f.path",
        )?;
        st.query_map([source, &p, &t, &s], |r| r.get(0))?.collect()
    }
}
