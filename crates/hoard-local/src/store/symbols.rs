//! Symbol and name-match reference queries (plan 2.3, 2.4).

use hoard_core::model::{Ref, Symbol};
use hoard_core::ports::{RefHit, SymbolHit};
use rusqlite::{Result, Row, Transaction, params};

use super::Store;

/// Rows of the file just inserted by `replace_file_with`.
pub(super) fn insert(tx: &Transaction, file_id: i64, defs: &[Symbol], refs: &[Ref]) -> Result<()> {
    let mut st = tx.prepare(
        "INSERT INTO symbol(file_id, name, kind, parent, signature, start_line, end_line, doc)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for d in defs {
        st.execute(params![
            file_id,
            d.name,
            d.kind,
            d.parent,
            d.signature,
            d.start_line,
            d.end_line,
            d.doc
        ])?;
    }
    let mut st = tx.prepare("INSERT INTO ref(file_id, name, line, ctx) VALUES (?1, ?2, ?3, ?4)")?;
    for r in refs {
        st.execute(params![file_id, r.name, r.line, r.ctx])?;
    }
    Ok(())
}

const SYMBOL_COLS: &str = "s.name, s.kind, s.parent, s.signature, s.start_line, s.end_line, s.doc";

fn symbol(r: &Row, at: usize) -> Result<Symbol> {
    Ok(Symbol {
        name: r.get(at)?,
        kind: r.get(at + 1)?,
        parent: r.get(at + 2)?,
        signature: r.get(at + 3)?,
        start_line: r.get(at + 4)?,
        end_line: r.get(at + 5)?,
        doc: r.get(at + 6)?,
    })
}

fn limit(n: usize) -> i64 {
    n.try_into().unwrap_or(i64::MAX)
}

impl Store {
    /// Exact `name` definitions (non-test files first); if none, case-insensitive
    /// prefix-then-contains matches marked `fuzzy`. `source` `None` means all.
    pub fn symbols_by_name(
        &self,
        name: &str,
        source: Option<&str>,
        limit_n: usize,
    ) -> Result<Vec<SymbolHit>> {
        let run = |cond: &str, order: &str, fuzzy: bool| -> Result<Vec<SymbolHit>> {
            let sql = format!(
                "SELECT src.name, f.path, {SYMBOL_COLS} FROM symbol s
                 JOIN file f ON f.id = s.file_id JOIN source src ON src.id = f.source_id
                 WHERE {cond} AND (?2 IS NULL OR src.name = ?2)
                 ORDER BY {order} LIMIT ?3"
            );
            let mut st = self.db.prepare(&sql)?;
            st.query_map(params![name, source, limit(limit_n)], |r| {
                Ok(SymbolHit {
                    source: r.get(0)?,
                    path: r.get(1)?,
                    symbol: symbol(r, 2)?,
                    fuzzy,
                })
            })?
            .collect()
        };
        let exact = run(
            "s.name = ?1",
            "f.is_test, (SELECT count(*) FROM ref r WHERE r.file_id = f.id AND r.name = s.name) DESC,
             length(f.path), f.path, s.start_line",
            false,
        )?;
        if !exact.is_empty() {
            return Ok(exact);
        }
        run(
            "instr(lower(s.name), lower(?1)) > 0",
            "instr(lower(s.name), lower(?1)) != 1, length(s.name), f.is_test, f.path, s.start_line",
            true,
        )
    }

    /// References named exactly `name`, by source, path, line, each with its innermost
    /// enclosing definition and a test flag (test file, or inside a `mod tests`); without
    /// `include_tests`, test references are left out and only counted.
    pub fn references(
        &self,
        name: &str,
        source: Option<&str>,
        include_tests: bool,
        limit_n: usize,
    ) -> Result<(Vec<RefHit>, usize)> {
        // shortcut: test modules are found by the `tests` name, as in `map_rows`.
        let refs = "WITH r AS (
              SELECT src.name AS source, f.path, r.line, r.ctx,
                (f.is_test OR EXISTS (SELECT 1 FROM symbol m WHERE m.file_id = r.file_id
                   AND m.kind = 'module' AND m.name = 'tests'
                   AND r.line BETWEEN m.start_line AND m.end_line)) AS test,
                (SELECT coalesce(s.parent || '::', '') || s.name FROM symbol s
                   WHERE s.file_id = r.file_id AND r.line BETWEEN s.start_line AND s.end_line
                   ORDER BY s.end_line - s.start_line, s.start_line DESC LIMIT 1) AS enclosing
              FROM ref r JOIN file f ON f.id = r.file_id JOIN source src ON src.id = f.source_id
              WHERE r.name = ?1 AND (?2 IS NULL OR src.name = ?2))";
        let mut st = self.db.prepare(&format!(
            "{refs} SELECT source, path, line, ctx, enclosing, test FROM r
             WHERE ?3 OR NOT test ORDER BY source, path, line LIMIT ?4"
        ))?;
        let hits = st
            .query_map(params![name, source, include_tests, limit(limit_n)], |r| {
                Ok(RefHit {
                    source: r.get(0)?,
                    path: r.get(1)?,
                    line: r.get(2)?,
                    ctx: r.get(3)?,
                    enclosing: r.get(4)?,
                    test: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>>>()?;
        let omitted: i64 = if include_tests {
            0
        } else {
            self.db.query_row(
                &format!("{refs} SELECT count(*) FROM r WHERE test"),
                params![name, source],
                |r| r.get(0),
            )?
        };
        Ok((hits, omitted.try_into().unwrap_or(0)))
    }

    /// Symbols of one file in line order (outer before inner on the same line).
    pub fn outline(&self, source: &str, path: &str) -> Result<Vec<Symbol>> {
        let mut st = self.db.prepare(&format!(
            "SELECT {SYMBOL_COLS} FROM symbol s
             JOIN file f ON f.id = s.file_id JOIN source src ON src.id = f.source_id
             WHERE src.name = ?1 AND f.path = ?2
             ORDER BY s.start_line, s.end_line DESC"
        ))?;
        st.query_map([source, path], |r| symbol(r, 0))?.collect()
    }

    /// `(path, start_line, signature)` of every definition in non-test files of `source`, outside
    /// Rust `mod tests`, best first: references to its name in the source divided by definitions
    /// of that name (so `new`, `parse` do not win by sharing a name), then shorter path, earlier line.
    /// shortcut: test modules are found by the `tests` name, not `#[cfg(test)]`; store an
    /// in-test flag if other names show up in repo maps.
    pub fn map_rows(&self, source: &str) -> Result<Vec<(String, u32, String)>> {
        let mut st = self.db.prepare(
            "WITH f AS (SELECT f.* FROM file f JOIN source src ON src.id = f.source_id
                        WHERE src.name = ?1),
                  n AS (SELECT r.name, count(*) AS n FROM ref r JOIN f ON f.id = r.file_id
                        GROUP BY r.name),
                  d AS (SELECT s.name, count(*) AS d FROM symbol s JOIN f ON f.id = s.file_id
                        GROUP BY s.name)
             SELECT f.path, s.start_line, s.signature FROM symbol s
             JOIN f ON f.id = s.file_id
             JOIN d ON d.name = s.name
             LEFT JOIN n ON n.name = s.name
             WHERE f.is_test = 0
               AND NOT EXISTS (SELECT 1 FROM symbol m WHERE m.file_id = s.file_id
                               AND m.kind = 'module' AND m.name = 'tests'
                               AND s.start_line BETWEEN m.start_line AND m.end_line)
             ORDER BY coalesce(n.n, 0) * 1.0 / d.d DESC, length(f.path), f.path, s.start_line",
        )?;
        st.query_map([source], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
    }
}
