//! Steps 2.3 + 2.4: tag-query extraction, symbol/ref store queries, repo map.
//! Inputs are the chunker fixtures; regenerate snapshots with `HOARD_BLESS=1`.

use std::path::Path;

use hoard_core::model::{File, Source, SourceKind};
use hoard_local::ingest::{chunk_text, lang_of, symbols};
use hoard_local::store::Store;

const INPUTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/chunk");
const SNAPS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/symbols");

fn inputs() -> Vec<(String, String)> {
    let mut out: Vec<_> = std::fs::read_dir(INPUTS)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_none_or(|e| e != "snap"))
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (
                name,
                std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n"),
            )
        })
        .collect();
    out.sort();
    out
}

/// Compares against `SNAPS/name`, or writes it under `HOARD_BLESS`.
fn snapshot(name: &str, got: &str, failed: &mut Vec<String>) {
    let snap = Path::new(SNAPS).join(name);
    if std::env::var_os("HOARD_BLESS").is_some() {
        std::fs::create_dir_all(SNAPS).unwrap();
        std::fs::write(&snap, got).unwrap();
    } else if std::fs::read_to_string(&snap)
        .unwrap_or_default()
        .replace("\r\n", "\n")
        != got
    {
        failed.push(format!("--- {name}\n{got}"));
    }
}

fn indexed() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    s.upsert_source(&Source {
        name: "fx".into(),
        root: "/fx".into(),
        kind: SourceKind::Code,
        writable: false,
        auto_approve: false,
        push: false,
    })
    .unwrap();
    for (name, text) in inputs() {
        let (defs, refs) = symbols::extract(&name, &text);
        let file = File {
            source: "fx".into(),
            path: name.clone(),
            lang: lang_of(&name).unwrap_or("text").into(),
            hash: "h".into(),
            is_test: false,
        };
        s.replace_file_with(
            &file,
            &chunk_text(lang_of(&name), &text),
            &defs,
            &refs,
            None,
        )
        .unwrap();
    }
    s
}

#[test]
fn extraction_snapshots() {
    let mut failed = Vec::new();
    for (name, text) in inputs() {
        let (defs, refs) = symbols::extract(&name, &text);
        let mut got = String::new();
        for d in &defs {
            got += &format!(
                "def {} {} parent={} {}-{} | {} | doc={}\n",
                d.kind,
                d.name,
                d.parent.as_deref().unwrap_or("-"),
                d.start_line,
                d.end_line,
                d.signature,
                d.doc.as_deref().unwrap_or("-")
            );
        }
        for r in &refs {
            got += &format!("ref {} {} | {}\n", r.name, r.line, r.ctx);
        }
        snapshot(&format!("{name}.snap"), &got, &mut failed);
    }
    assert!(
        failed.is_empty(),
        "snapshots differ:\n{}",
        failed.join("\n")
    );
}

#[test]
fn markdown_and_unknown_have_no_symbols() {
    assert_eq!(
        symbols::extract("a.md", "# T\n\nfn x() {}\n"),
        (vec![], vec![])
    );
    assert_eq!(
        symbols::extract("a.txt", "def x(): pass\n"),
        (vec![], vec![])
    );
}

#[test]
fn repo_map_snapshot_and_budget() {
    let s = indexed();
    let rows = s.map_rows("fx").unwrap();
    let mut failed = Vec::new();
    snapshot(
        "repo_map.snap",
        &symbols::repo_map(rows.clone(), 1500),
        &mut failed,
    );
    snapshot(
        "repo_map_small.snap",
        &symbols::repo_map(rows, 40),
        &mut failed,
    );
    assert!(
        failed.is_empty(),
        "snapshots differ:\n{}",
        failed.join("\n")
    );
    let small = std::fs::read_to_string(Path::new(SNAPS).join("repo_map_small.snap")).unwrap();
    assert!(small.len() <= 40 * 4 && !small.is_empty(), "{small}");
}

#[test]
fn exact_then_fuzzy_refs_outline_and_cascade() {
    let mut s = indexed();
    let exact = s.symbols_by_name("keyword", None, 10).unwrap();
    assert!(!exact.is_empty() && exact.iter().all(|h| !h.fuzzy && h.symbol.name == "keyword"));
    let fuzzy = s.symbols_by_name("KEYWOR", Some("fx"), 10).unwrap();
    assert!(
        !fuzzy.is_empty() && fuzzy.iter().all(|h| h.fuzzy),
        "{fuzzy:?}"
    );
    assert!(
        s.symbols_by_name("keyword", Some("other"), 10)
            .unwrap()
            .is_empty()
    );

    let path = &exact[0].path;
    let outline = s.outline("fx", path).unwrap();
    assert!(
        outline
            .windows(2)
            .all(|w| w[0].start_line <= w[1].start_line)
    );

    let (any_ref, in_tests) = s.references("append", None, false, 500).unwrap();
    assert_eq!(in_tests, 0);
    assert_eq!(any_ref.len(), 5);
    assert!(
        any_ref
            .windows(2)
            .all(|w| (&w[0].path, w[0].line) <= (&w[1].path, w[1].line))
    );

    // Replacing a file without symbols drops its old rows (cascade from the file row).
    let file = File {
        source: "fx".into(),
        path: path.clone(),
        lang: "rust".into(),
        hash: "h2".into(),
        is_test: false,
    };
    s.replace_file(&file, &[]).unwrap();
    assert!(s.outline("fx", path).unwrap().is_empty());
    s.delete_file("fx", "users.ts").unwrap();
    assert!(s.outline("fx", "users.ts").unwrap().is_empty());
}

#[test]
fn rust_gaps_in_bundled_query_are_covered() {
    let src = "trait T {\n    fn sig(&self);\n}\nfn f() {\n    assert_eq!(helper(1), 2);\n    a::b::run();\n}\n";
    let (defs, refs) = symbols::extract("x.rs", src);
    let d: Vec<_> = defs
        .iter()
        .map(|d| (d.kind.as_str(), d.name.as_str(), d.parent.as_deref()))
        .collect();
    assert_eq!(
        d,
        [
            ("trait", "T", None),
            ("method", "sig", Some("T")),
            ("function", "f", None)
        ]
    );
    let r: Vec<_> = refs.iter().map(|r| (r.name.as_str(), r.line)).collect();
    assert_eq!(r, [("assert_eq", 5), ("helper", 5), ("run", 6)]);
}

#[test]
fn repo_map_divides_by_same_name_defs_and_skips_mod_tests() {
    let mut s = Store::open_in_memory().unwrap();
    s.upsert_source(&Source {
        name: "r".into(),
        root: "/r".into(),
        kind: SourceKind::Code,
        writable: false,
        auto_approve: false,
        push: false,
    })
    .unwrap();
    let files = [
        (
            "a.rs",
            "fn new() {}\nfn go() {}\nfn x() { go(); go(); new(); new(); }\n",
        ),
        (
            "b.rs",
            "fn new() {}\n#[cfg(test)]\nmod tests {\n    fn helper() { helper(); helper(); helper(); }\n}\n",
        ),
    ];
    for (path, text) in files {
        let (defs, refs) = symbols::extract(path, text);
        let file = File {
            source: "r".into(),
            path: path.into(),
            lang: "rust".into(),
            hash: "h".into(),
            is_test: false,
        };
        s.replace_file_with(&file, &[], &defs, &refs, None).unwrap();
    }
    let rows: Vec<String> = s.map_rows("r").unwrap().into_iter().map(|r| r.2).collect();
    // go: 2 refs / 1 def beats new: 2 refs / 2 defs; nothing from `mod tests`.
    assert_eq!(
        rows,
        [
            "fn go() {}",
            "fn new() {}",
            "fn new() {}",
            "fn x() { go(); go(); new(); new(); }"
        ]
    );
}

#[test]
fn references_carry_enclosing_definition_and_test_flag() {
    let mut s = Store::open_in_memory().unwrap();
    s.upsert_source(&Source {
        name: "r".into(),
        root: "/r".into(),
        kind: SourceKind::Code,
        writable: false,
        auto_approve: false,
        push: false,
    })
    .unwrap();
    let files = [
        (
            "a.rs",
            false,
            "struct S;\nimpl S {\n    fn go(&self) {\n        run();\n    }\n}\nfn top() { run(); }\nconst X: u8 = run();\n#[cfg(test)]\nmod tests {\n    fn t() { run(); }\n}\n",
        ),
        ("tests/b.rs", true, "fn it() { run(); }\n"),
    ];
    for (path, is_test, text) in files {
        let (defs, refs) = symbols::extract(path, text);
        let file = File {
            source: "r".into(),
            path: path.into(),
            lang: "rust".into(),
            hash: "h".into(),
            is_test,
        };
        s.replace_file_with(&file, &[], &defs, &refs, None).unwrap();
    }
    let show = |hits: &[hoard_core::ports::RefHit]| -> Vec<String> {
        hits.iter()
            .map(|h| format!("{}:{} {:?} {}", h.path, h.line, h.enclosing, h.test))
            .collect()
    };
    let (hits, in_tests) = s.references("run", None, false, 50).unwrap();
    assert_eq!(in_tests, 2);
    assert_eq!(
        show(&hits),
        [
            "a.rs:4 Some(\"S::go\") false",
            "a.rs:7 Some(\"top\") false",
            "a.rs:8 Some(\"X\") false"
        ]
    );
    let (hits, in_tests) = s.references("run", Some("r"), true, 50).unwrap();
    assert_eq!(in_tests, 0);
    let shown = show(&hits);
    assert_eq!(shown.len(), 5);
    assert_eq!(shown[3], "a.rs:11 Some(\"tests::t\") true", "{shown:?}");
    assert_eq!(shown[4], "tests/b.rs:1 Some(\"it\") true");
}
