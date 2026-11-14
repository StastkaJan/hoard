//! Plan 5.0 spike routes; replaced by the real D1/Vectorize backend in 5.1.

use std::collections::BTreeMap;

use hoard_core::query::analyze;
use hoard_core::rank::{self, Candidate, DEFAULT_TOKEN_BUDGET, List};
use serde::Deserialize;
use serde_json::{Value, json};
use wasm_bindgen::JsValue;
use worker::{D1Database, Env, Result};

use crate::vectorize::{QueryOptions, Vector, Vectorize};

const MODEL: &str = "@cf/baai/bge-base-en-v1.5";
const CHUNKS: &[(&str, &str, &str)] = &[
    (
        "src/args.rs",
        "parse_args",
        "fn parse_args() -> Args { /* parses command line arguments into Args */ }",
    ),
    (
        "src/render.rs",
        "render",
        "fn render(ui: &Ui) { /* draws every widget of the terminal UI */ }",
    ),
    (
        "src/net.rs",
        "fetch_page",
        "fn fetch_page(url: &str) -> String { /* downloads a web page over HTTP */ }",
    ),
    (
        "docs/setup.md",
        "Setup",
        "Install the binary, then register a folder with hoard add.",
    ),
];

async fn rows(db: &D1Database, sql: &str, args: &[JsValue]) -> std::result::Result<Value, String> {
    let stmt = db.prepare(sql).bind(args).map_err(|e| e.to_string())?;
    let res = stmt.all().await.map_err(|e| e.to_string())?;
    res.results::<Value>()
        .map(Value::from)
        .map_err(|e| e.to_string())
}

/// Each check: what D1 (local) accepts or rejects, in order, with its rows or error.
pub async fn d1(env: &Env) -> Result<Vec<Value>> {
    let db = env.d1("DB")?;
    let insert_file = "INSERT INTO file(source_id, path, lang, hash) \
                       VALUES ((SELECT id FROM source WHERE name = 'spike'), 'src/args.rs', 'rust', 'h')";
    let insert_chunk = "INSERT INTO chunk(file_id, ord, kind, symbol, start_line, end_line, content) \
                        VALUES ((SELECT id FROM file WHERE path = 'src/args.rs'), ?1, 'def', ?2, 1, 3, ?3)";
    let fts = "SELECT c.symbol, bm25(chunk_fts) AS score FROM chunk_fts \
               JOIN chunk c ON c.id = chunk_fts.rowid WHERE chunk_fts MATCH ?1 ORDER BY score LIMIT 5";
    let s = |v: &str| JsValue::from_str(v);
    let checks: Vec<(&str, bool, &str, Vec<JsValue>)> = vec![
        (
            "sqlite_version",
            true,
            "SELECT sqlite_version() AS v",
            vec![],
        ),
        (
            "PRAGMA foreign_keys (default)",
            true,
            "PRAGMA foreign_keys",
            vec![],
        ),
        (
            "reset",
            true,
            "DELETE FROM source WHERE name IN ('spike', 'x')",
            vec![],
        ),
        (
            "STRICT rejects text in INTEGER column",
            false,
            "INSERT INTO source(name, root, kind, created_at) VALUES ('x', '', 'code', 'abc')",
            vec![],
        ),
        (
            "CHECK rejects unknown kind",
            false,
            "INSERT INTO source(name, root, kind) VALUES ('x', '', 'nope')",
            vec![],
        ),
        (
            "FK rejects orphan file",
            false,
            "INSERT INTO file(source_id, path, lang, hash) VALUES (999, 'a', 'rust', 'h')",
            vec![],
        ),
        (
            "insert source",
            true,
            "INSERT INTO source(name, root, kind) VALUES ('spike', '', 'code')",
            vec![],
        ),
        ("insert file", true, insert_file, vec![]),
        (
            "insert chunk 1 (FTS trigger)",
            true,
            insert_chunk,
            vec![
                1.into(),
                s("parse_args"),
                s("fn parse_args() parses command line arguments"),
            ],
        ),
        (
            "insert chunk 2 (FTS trigger)",
            true,
            insert_chunk,
            vec![
                2.into(),
                s("render"),
                s("fn render() draws the terminal UI"),
            ],
        ),
        (
            "bm25 MATCH, porter stem 'parsing' -> parse_args",
            true,
            fts,
            vec![s("\"parsing\"")],
        ),
        (
            "bm25 MATCH on path column",
            true,
            fts,
            vec![s("path:\"args\"")],
        ),
        (
            "update trigger",
            true,
            "UPDATE chunk SET content = 'fn render() tokenizes input' WHERE symbol = 'render'",
            vec![],
        ),
        (
            "MATCH sees updated text",
            true,
            fts,
            vec![s("\"tokenizes\"")],
        ),
        ("MATCH drops old text", true, fts, vec![s("\"terminal\"")]),
        (
            "cascade delete source",
            true,
            "DELETE FROM source WHERE name = 'spike'",
            vec![],
        ),
        (
            "chunks gone after cascade",
            true,
            "SELECT count(*) AS n FROM chunk",
            vec![],
        ),
        (
            "FTS rows gone after cascade (delete trigger)",
            true,
            fts,
            vec![s("\"parsing\"")],
        ),
        (
            "PRAGMA foreign_keys = OFF",
            true,
            "PRAGMA foreign_keys = OFF",
            vec![],
        ),
        (
            "PRAGMA foreign_keys (after OFF)",
            true,
            "PRAGMA foreign_keys",
            vec![],
        ),
        (
            "PRAGMA defer_foreign_keys = ON",
            true,
            "PRAGMA defer_foreign_keys = ON",
            vec![],
        ),
    ];
    let mut out = Vec::new();
    for (name, expect_ok, sql, args) in checks {
        let r = rows(&db, sql, &args).await;
        out.push(match r {
            Ok(rows) => json!({"check": name, "ok": true, "as_expected": expect_ok, "rows": rows}),
            Err(e) => json!({"check": name, "ok": false, "as_expected": !expect_ok, "error": e}),
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
struct Embeddings {
    shape: Vec<usize>,
    data: Vec<Vec<f32>>,
}

async fn embed(env: &Env, texts: Vec<String>) -> Result<Embeddings> {
    env.ai("AI")?.run(MODEL, json!({ "text": texts })).await
}

/// Fixture rows in D1 and their Workers AI vectors in Vectorize (id = chunk id; spike only).
pub async fn seed(env: &Env) -> Result<Value> {
    let db = env.d1("DB")?;
    db.prepare("DELETE FROM source WHERE name = 'spike'")
        .run()
        .await?;
    db.prepare("INSERT INTO source(name, root, kind) VALUES ('spike', '', 'both')")
        .run()
        .await?;
    let mut ids = Vec::new();
    for (ord, (path, symbol, content)) in CHUNKS.iter().enumerate() {
        let lang = if path.ends_with(".md") {
            "markdown"
        } else {
            "rust"
        };
        db.prepare(
            "INSERT INTO file(source_id, path, lang, hash) \
             VALUES ((SELECT id FROM source WHERE name = 'spike'), ?1, ?2, 'h')",
        )
        .bind(&[(*path).into(), lang.into()])?
        .run()
        .await?;
        let id: Option<f64> = db
            .prepare(
                "INSERT INTO chunk(file_id, ord, kind, symbol, start_line, end_line, content) \
                 VALUES ((SELECT id FROM file WHERE path = ?1), ?2, 'def', ?3, 1, 1, ?4) RETURNING id",
            )
            .bind(&[(*path).into(), (ord as u32).into(), (*symbol).into(), (*content).into()])?
            .first(Some("id"))
            .await?;
        ids.push((id.unwrap_or_default() as i64, lang));
    }
    let e = embed(env, CHUNKS.iter().map(|c| c.2.to_string()).collect()).await?;
    let vectors: Vec<Vector> = ids
        .iter()
        .zip(e.data)
        .map(|((id, lang), values)| Vector {
            id: id.to_string(),
            values,
            metadata: json!({"source": "spike", "kind": "code", "lang": lang, "is_test": false})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        })
        .collect();
    let m = Vectorize::from_env(env, "VECTORIZE")?
        .upsert(&vectors)
        .await?;
    Ok(json!({"chunks": ids.len(), "shape": e.shape, "mutation": m.mutation_id}))
}

#[derive(Deserialize)]
struct Row {
    id: i64,
    source: String,
    path: String,
    lang: String,
    is_test: i64,
    kind: String,
    symbol: Option<String>,
    start_line: u32,
    end_line: u32,
    content: String,
}

/// Keyword (D1 bm25) + vector (Workers AI + Vectorize, metadata filter) candidates,
/// fused and shaped by `hoard_core::rank` exactly as on the local host.
pub async fn search(env: &Env, q: &str) -> Result<Value> {
    let db = env.d1("DB")?;
    let a = analyze(q);
    let expr = a
        .fts_terms
        .iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" OR ");
    let keyword: Vec<i64> = if expr.is_empty() {
        Vec::new()
    } else {
        db.prepare(
            "SELECT chunk_fts.rowid AS id FROM chunk_fts WHERE chunk_fts MATCH ?1 \
             ORDER BY bm25(chunk_fts) LIMIT 50",
        )
        .bind(&[expr.into()])?
        .all()
        .await?
        .results::<Value>()?
        .iter()
        .filter_map(|r| r["id"].as_i64())
        .collect()
    };
    let qv = embed(env, vec![q.to_string()]).await?.data.remove(0);
    let opts = QueryOptions {
        top_k: 50,
        filter: Some(json!({"source": "spike"})),
        return_metadata: "none",
        return_values: false,
    };
    let matches = Vectorize::from_env(env, "VECTORIZE")?
        .query(&qv, &opts)
        .await?;
    let vector: Vec<i64> = matches
        .matches
        .iter()
        .filter_map(|m| m.id.parse().ok())
        .collect();

    let mut ranks: BTreeMap<i64, Vec<(List, u32)>> = BTreeMap::new();
    for (list, ids) in [(List::Keyword, &keyword), (List::Vector, &vector)] {
        for (i, id) in ids.iter().enumerate() {
            ranks.entry(*id).or_default().push((list, i as u32 + 1));
        }
    }
    let mut candidates = Vec::new();
    if !ranks.is_empty() {
        let marks = vec!["?"; ranks.len()].join(",");
        let args: Vec<JsValue> = ranks.keys().map(|&id| (id as f64).into()).collect();
        let sql = format!(
            "SELECT c.id, s.name AS source, f.path, f.lang, f.is_test, c.kind, c.symbol, \
             c.start_line, c.end_line, c.content FROM chunk c JOIN file f ON f.id = c.file_id \
             JOIN source s ON s.id = f.source_id WHERE c.id IN ({marks})"
        );
        for r in db.prepare(sql).bind(&args)?.all().await?.results::<Row>()? {
            candidates.push(Candidate {
                ranks: ranks.remove(&r.id).unwrap_or_default(),
                id: r.id,
                source: r.source,
                path: r.path,
                lang: r.lang,
                is_test: r.is_test != 0,
                kind: r.kind,
                symbol: r.symbol,
                start_line: r.start_line,
                end_line: r.end_line,
                content: r.content,
            });
        }
    }
    let scored = rank::score(candidates, &a, false);
    let hits = rank::shape(&scored, 10, DEFAULT_TOKEN_BUDGET);
    Ok(json!({
        "keyword_ids": keyword,
        "vector": matches.matches.iter().map(|m| json!([m.id, m.score])).collect::<Vec<_>>(),
        "hits": hits,
    }))
}
