//! Step 1.2: local store schema, per-file replace, cascades and keyword candidates.

use hoard_core::model::{Chunk, File, Source, SourceKind};
use hoard_local::store::{Filter, Store};

fn source(name: &str, kind: SourceKind) -> Source {
    Source {
        name: name.into(),
        root: format!("/{name}"),
        kind,
        writable: false,
        auto_approve: false,
        push: false,
    }
}

fn file(source: &str, path: &str, hash: &str, is_test: bool) -> File {
    File {
        source: source.into(),
        path: path.into(),
        lang: "rust".into(),
        hash: hash.into(),
        is_test,
    }
}

fn chunks(contents: &[&str]) -> Vec<Chunk> {
    contents
        .iter()
        .enumerate()
        .map(|(i, c)| Chunk {
            ord: i as u32,
            kind: "function".into(),
            symbol: Some(format!("f{i}")),
            start_line: i as u32 * 10 + 1,
            end_line: i as u32 * 10 + 9,
            content: (*c).into(),
        })
        .collect()
}

fn terms(ts: &[&str]) -> Vec<String> {
    ts.iter().map(|t| t.to_string()).collect()
}

fn paths(store: &Store, ts: &[&str], filter: &Filter) -> Vec<String> {
    store
        .keyword_candidates(&terms(ts), filter, 50)
        .unwrap()
        .into_iter()
        .map(|h| format!("{}:{}", h.source, h.path))
        .collect()
}

fn store_with(name: &str) -> Store {
    let s = Store::open_in_memory().unwrap();
    s.upsert_source(&source(name, SourceKind::Code)).unwrap();
    s
}

#[test]
fn reindex_same_file_twice_has_no_duplicates() {
    let mut s = store_with("a");
    let f = file("a", "src/lib.rs", "h1", false);
    let c = chunks(&["parse config", "load config"]);
    s.replace_file(&f, &c).unwrap();
    s.replace_file(&f, &c).unwrap();
    assert_eq!(s.counts("a").unwrap(), Some((1, 2)));
    let hits = s
        .keyword_candidates(&terms(&["config"]), &Filter::default(), 50)
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(s.file_hashes("a").unwrap()["src/lib.rs"], "h1");
}

#[test]
fn replace_with_fewer_chunks_leaves_no_orphan_fts_rows() {
    let mut s = store_with("a");
    let f = file("a", "x.rs", "h1", false);
    s.replace_file(&f, &chunks(&["alpha", "beta", "gamma"]))
        .unwrap();
    s.replace_file(&file("a", "x.rs", "h2", false), &chunks(&["alpha"]))
        .unwrap();
    assert_eq!(s.counts("a").unwrap(), Some((1, 1)));
    assert!(paths(&s, &["beta", "gamma"], &Filter::default()).is_empty());
    assert_eq!(paths(&s, &["alpha"], &Filter::default()), ["a:x.rs"]);
    assert_eq!(s.file_hashes("a").unwrap()["x.rs"], "h2");
}

#[test]
fn delete_file_and_remove_source_cascade() {
    let mut s = store_with("a");
    s.upsert_source(&source("b", SourceKind::Knowledge))
        .unwrap();
    s.replace_file(&file("a", "one.rs", "h", false), &chunks(&["shared one"]))
        .unwrap();
    s.replace_file(&file("a", "two.rs", "h", false), &chunks(&["shared two"]))
        .unwrap();
    s.replace_file(&file("b", "n.md", "h", false), &chunks(&["shared note"]))
        .unwrap();

    s.delete_file("a", "one.rs").unwrap();
    s.delete_file("a", "missing.rs").unwrap();
    assert_eq!(s.counts("a").unwrap(), Some((1, 1)));
    assert_eq!(
        paths(&s, &["shared"], &Filter::default()).len(),
        2,
        "one.rs gone from FTS"
    );

    s.remove_source("a").unwrap();
    assert_eq!(s.counts("a").unwrap(), None);
    assert!(s.file_hashes("a").unwrap().is_empty());
    assert_eq!(paths(&s, &["shared"], &Filter::default()), ["b:n.md"]);
}

#[test]
fn upsert_source_updates_by_name() {
    let s = Store::open_in_memory().unwrap();
    let id = s.upsert_source(&source("a", SourceKind::Code)).unwrap();
    let again = s
        .upsert_source(&source("a", SourceKind::Knowledge))
        .unwrap();
    assert_eq!(id, again);
}

#[test]
fn replace_file_needs_a_known_source() {
    let mut s = Store::open_in_memory().unwrap();
    assert!(
        s.replace_file(&file("nope", "x.rs", "h", false), &chunks(&["x"]))
            .is_err()
    );
}

#[test]
fn keyword_candidates_rank_and_match_symbol_and_path() {
    let mut s = store_with("a");
    s.replace_file(
        &file("a", "src/net.rs", "h", false),
        &chunks(&["config config config loader", "unrelated socket code"]),
    )
    .unwrap();
    s.replace_file(
        &file("a", "src/other.rs", "h", false),
        &chunks(&["a long chunk that mentions config once among many other words here"]),
    )
    .unwrap();
    let hits = s
        .keyword_candidates(&terms(&["config"]), &Filter::default(), 50)
        .unwrap();
    assert_eq!(hits[0].path, "src/net.rs");
    assert!(hits[0].bm25 < hits[1].bm25);
    assert_eq!(hits[0].symbol.as_deref(), Some("f0"));
    assert_eq!((hits[0].start_line, hits[0].end_line), (1, 9));
    assert_eq!(hits[0].lang, "rust");
    assert_eq!(hits[0].kind, "function");
    // symbol and path are indexed too
    assert_eq!(paths(&s, &["f0"], &Filter::default()).len(), 2);
    assert_eq!(paths(&s, &["net"], &Filter::default()).len(), 2);
    // limit
    assert_eq!(
        s.keyword_candidates(&terms(&["config"]), &Filter::default(), 1)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn hostile_terms_never_error() {
    let mut s = store_with("a");
    s.replace_file(
        &file("a", "x.rs", "h", false),
        &chunks(&["say \"hi\" to foo-bar and std::io AND more"]),
    )
    .unwrap();
    let f = Filter::default();
    assert!(paths(&s, &[], &f).is_empty());
    assert!(paths(&s, &["", "  "], &f).is_empty());
    for t in [
        "\"",
        "\"hi\"",
        "*",
        "foo*",
        "-",
        "foo-bar",
        ":",
        "std::io",
        "AND",
        "OR",
        "NOT",
        "(",
        "^",
        "NEAR(a b)",
        "col:foo",
    ] {
        s.keyword_candidates(&terms(&[t]), &f, 10)
            .unwrap_or_else(|e| panic!("{t:?}: {e}"));
    }
    assert_eq!(paths(&s, &["foo-bar"], &f), ["a:x.rs"]);
    assert_eq!(paths(&s, &["std::io"], &f), ["a:x.rs"]);
    assert_eq!(paths(&s, &["AND"], &f), ["a:x.rs"], "AND is a literal word");
    assert_eq!(paths(&s, &["\"hi\""], &f), ["a:x.rs"]);
}

#[test]
fn filters_by_source_kind_and_tests() {
    let mut s = Store::open_in_memory().unwrap();
    s.upsert_source(&source("code", SourceKind::Code)).unwrap();
    s.upsert_source(&source("kb", SourceKind::Knowledge))
        .unwrap();
    s.upsert_source(&source("mix", SourceKind::Both)).unwrap();
    s.replace_file(&file("code", "lib.rs", "h", false), &chunks(&["widget"]))
        .unwrap();
    s.replace_file(
        &file("code", "lib_test.rs", "h", true),
        &chunks(&["widget"]),
    )
    .unwrap();
    s.replace_file(&file("kb", "w.md", "h", false), &chunks(&["widget"]))
        .unwrap();
    s.replace_file(&file("mix", "m.md", "h", false), &chunks(&["widget"]))
        .unwrap();

    let mut all = paths(&s, &["widget"], &Filter::default());
    all.sort();
    // Tests are candidates too; ranking down-ranks them.
    assert_eq!(
        all,
        ["code:lib.rs", "code:lib_test.rs", "kb:w.md", "mix:m.md"]
    );
    let hits = s
        .keyword_candidates(&["widget".into()], &Filter::default(), 10)
        .unwrap();
    assert!(hits.iter().any(|h| h.is_test && h.path == "lib_test.rs"));

    let only = Filter {
        sources: vec!["kb".into(), "nope".into()],
        ..Filter::default()
    };
    assert_eq!(paths(&s, &["widget"], &only), ["kb:w.md"]);

    let code = Filter {
        kind: Some(SourceKind::Code),
        ..Filter::default()
    };
    let mut got = paths(&s, &["widget"], &code);
    got.sort();
    assert_eq!(got, ["code:lib.rs", "code:lib_test.rs", "mix:m.md"]);
}

#[test]
fn on_disk_open_twice_and_migrations_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/hoard.db");
    let mut a = Store::open(&path).unwrap();
    a.upsert_source(&source("a", SourceKind::Code)).unwrap();
    a.replace_file(&file("a", "x.rs", "h", false), &chunks(&["persisted"]))
        .unwrap();
    // Second connection while the first is open (WAL), then a reopen after both close.
    let b = Store::open(&path).unwrap();
    assert_eq!(paths(&b, &["persisted"], &Filter::default()), ["a:x.rs"]);
    drop((a, b));
    let c = Store::open(&path).unwrap();
    assert_eq!(c.counts("a").unwrap(), Some((1, 1)));
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 5);
}

#[test]
fn migration_2_reindexes_existing_rows_with_stemming() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hoard.db");
    let v1 = rusqlite::Connection::open(&path).unwrap();
    v1.execute_batch(include_str!("../src/store/0001_init.sql"))
        .unwrap();
    v1.execute_batch(
        "PRAGMA user_version = 1;
         INSERT INTO source(id, name, root, kind) VALUES (1, 'a', '/a', 'code');
         INSERT INTO file(id, source_id, path, lang, hash) VALUES (1, 1, 'p.rs', 'rust', 'h');
         INSERT INTO chunk(file_id, ord, kind, start_line, end_line, content)
             VALUES (1, 0, 'function', 1, 2, 'parsing the arguments');",
    )
    .unwrap();
    drop(v1);
    let mut s = Store::open(&path).unwrap();
    // Migration 3 forgets hashes so the next `hoard index` extracts symbols for old files.
    assert_eq!(s.file_hashes("a").unwrap()["p.rs"], "");
    // Old row, stemmed: `parse` matches `parsing`.
    assert_eq!(paths(&s, &["parse"], &Filter::default()), ["a:p.rs"]);
    // Triggers still keep the index in step.
    s.replace_file(&file("a", "p.rs", "h2", false), &chunks(&["other"]))
        .unwrap();
    assert!(paths(&s, &["parse"], &Filter::default()).is_empty());
    assert_eq!(paths(&s, &["other"], &Filter::default()), ["a:p.rs"]);
}

#[test]
fn many_connections_opening_a_fresh_db_at_once_all_succeed() {
    // Two `hoard mcp` on a fresh HOARD_HOME: the WAL switch upgrades a read lock to a write
    // lock, which SQLite does not retry through busy_timeout.
    for _ in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hoard.db");
        let gate = std::sync::Arc::new(std::sync::Barrier::new(8));
        let opens: Vec<_> = (0..8)
            .map(|_| {
                let (path, gate) = (path.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    Store::open(&path).map(drop)
                })
            })
            .collect();
        for t in opens {
            t.join().unwrap().unwrap();
        }
    }
}

#[test]
fn proposal_status_changes_once_from_open_or_conflict() {
    let s = Store::open_in_memory().unwrap();
    let src = source("kb", SourceKind::Knowledge);
    let p = |id: &str| hoard_core::model::Proposal {
        id: id.into(),
        source: "kb".into(),
        path: "a.md".into(),
        reason: "r".into(),
        author: "a".into(),
        status: "open".into(),
        created_at: 0,
    };
    s.insert_proposal(&src, &p("A")).unwrap();
    assert!(s.set_proposal_status("A", "conflict").unwrap());
    assert!(s.set_proposal_status("A", "approved").unwrap());
    // A second decision (two `hoard review approve` at once) changes nothing.
    assert!(!s.set_proposal_status("A", "rejected").unwrap());
    assert_eq!(s.proposal("A").unwrap().unwrap().status, "approved");
    assert!(!s.set_proposal_status("missing", "approved").unwrap());
}
