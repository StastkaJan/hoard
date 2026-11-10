//! Spike 0.2: the native stack (bundled SQLite + FTS5, sqlite-vec, tree-sitter) works on this host.

use rusqlite::{Connection, ffi};
use tree_sitter::{Node, Parser};

fn open() -> Connection {
    // sqlite-vec is statically linked; register it for every connection opened afterwards.
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        #[allow(clippy::missing_transmute_annotations)]
        let init = std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
        assert_eq!(ffi::sqlite3_auto_extension(Some(init)), ffi::SQLITE_OK);
    });
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE source(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
             kind TEXT NOT NULL CHECK (kind IN ('code','knowledge','both'))) STRICT;
         CREATE TABLE file(id INTEGER PRIMARY KEY,
             source_id INTEGER NOT NULL REFERENCES source ON DELETE CASCADE,
             path TEXT NOT NULL, UNIQUE(source_id, path)) STRICT;
         CREATE TABLE chunk(id INTEGER PRIMARY KEY,
             file_id INTEGER NOT NULL REFERENCES file ON DELETE CASCADE,
             ord INTEGER NOT NULL, content TEXT NOT NULL, UNIQUE(file_id, ord)) STRICT;
         CREATE VIRTUAL TABLE chunk_fts USING fts5(content, content='chunk', content_rowid='id');
         CREATE TRIGGER chunk_ai AFTER INSERT ON chunk BEGIN
             INSERT INTO chunk_fts(rowid, content) VALUES (new.id, new.content);
         END;
         CREATE TRIGGER chunk_ad AFTER DELETE ON chunk BEGIN
             INSERT INTO chunk_fts(chunk_fts, rowid, content) VALUES ('delete', old.id, old.content);
         END;
         CREATE TRIGGER chunk_au AFTER UPDATE ON chunk BEGIN
             INSERT INTO chunk_fts(chunk_fts, rowid, content) VALUES ('delete', old.id, old.content);
             INSERT INTO chunk_fts(rowid, content) VALUES (new.id, new.content);
         END;
         INSERT INTO source(id, name, kind) VALUES (1, 's', 'code');
         INSERT INTO file(id, source_id, path) VALUES (1, 1, 'a.rs'), (2, 1, 'b.rs');
         INSERT INTO chunk(id, file_id, ord, content) VALUES
             (1, 1, 0, 'parse the config file'),
             (2, 1, 1, 'config config config loader reads config'),
             (3, 2, 0, 'unrelated network socket code');",
    )
    .unwrap();
    db
}

fn matches(db: &Connection, q: &str) -> Vec<i64> {
    let mut st = db
        .prepare("SELECT rowid FROM chunk_fts WHERE chunk_fts MATCH ?1 ORDER BY bm25(chunk_fts)")
        .unwrap();
    st.query_map([q], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn fts5_external_content_with_triggers() {
    let db = open();
    assert_eq!(matches(&db, "config"), vec![2, 1]);
    db.execute(
        "UPDATE chunk SET content = 'socket config' WHERE id = 3",
        [],
    )
    .unwrap();
    assert_eq!(matches(&db, "socket"), vec![3]);
    db.execute("DELETE FROM chunk WHERE id = 2", []).unwrap();
    assert_eq!(matches(&db, "config"), vec![3, 1]); // shorter doc ranks higher
    assert_eq!(matches(&db, "loader"), Vec::<i64>::new());
}

#[test]
fn foreign_keys_cascade_and_check() {
    let db = open();
    db.execute("DELETE FROM file WHERE id = 1", []).unwrap();
    let left: Vec<i64> = db
        .prepare("SELECT id FROM chunk")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(left, vec![3]);
    assert_eq!(matches(&db, "config"), Vec::<i64>::new());
    assert!(
        db.execute("INSERT INTO source(name, kind) VALUES ('x', 'bogus')", [])
            .is_err()
    );
    assert!(
        db.execute("INSERT INTO file(source_id, path) VALUES (99, 'x')", [])
            .is_err()
    );
}

#[test]
fn sqlite_vec_knn() {
    let db = open();
    db.execute_batch(
        "CREATE VIRTUAL TABLE chunk_vec USING vec0(chunk_id INTEGER PRIMARY KEY, embedding float[4]);
         INSERT INTO chunk_vec(chunk_id, embedding) VALUES
             (1, '[1, 0, 0, 0]'), (2, '[0, 1, 0, 0]'), (3, '[0.9, 0.1, 0, 0]');",
    )
    .unwrap();
    let ids: Vec<i64> = db
        .prepare(
            "SELECT chunk_id FROM chunk_vec WHERE embedding MATCH ?1 AND k = 2 ORDER BY distance",
        )
        .unwrap()
        .query_map(["[1, 0.05, 0, 0]"], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ids, vec![1, 3]);
}

/// Name of the first `kind` node in the tree.
fn find_fn<'a>(node: Node, kind: &str, src: &'a str) -> Option<&'a str> {
    if node.kind() == kind {
        return node
            .child_by_field_name("name")
            .map(|n| n.utf8_text(src.as_bytes()).unwrap());
    }
    let mut c = node.walk();
    node.children(&mut c).find_map(|ch| find_fn(ch, kind, src))
}

#[test]
fn tree_sitter_rust_and_typescript() {
    let cases = [
        (
            tree_sitter::Language::new(tree_sitter_rust::LANGUAGE),
            "fn add(a: i32, b: i32) -> i32 { a + b }",
            "function_item",
            "add",
        ),
        (
            tree_sitter::Language::new(tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
            "export function greet(name: string): string { return `hi ${name}`; }",
            "function_declaration",
            "greet",
        ),
    ];
    for (lang, src, kind, name) in cases {
        let mut p = Parser::new();
        p.set_language(&lang).unwrap();
        let tree = p.parse(src, None).unwrap();
        let root = tree.root_node();
        assert!(!root.has_error(), "{}", root.to_sexp());
        assert_eq!(find_fn(root, kind, src), Some(name));
    }
}
