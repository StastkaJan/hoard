//! Step 1.4/1.5: incremental indexing and search through `Services`.

use std::fs;
use std::path::Path;

use hoard_core::model::{Source, SourceKind};
use hoard_core::ports::Backend;
use hoard_local::compose::{IndexReport, SearchOpts, Services};

fn services(root: &Path, db: &Path) -> Services {
    let source = Source {
        name: "s".into(),
        root: root.to_str().unwrap().into(),
        kind: SourceKind::Code,
        writable: false,
        auto_approve: false,
        push: false,
    };
    Services::open(vec![source], db).unwrap()
}

fn run(svc: &mut Services) -> (usize, usize, usize) {
    let r: IndexReport = svc.index(Some("s")).unwrap().remove(0).unwrap();
    (r.scanned, r.changed, r.deleted)
}

#[test]
fn secret_line_is_redacted_in_index_and_read() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // Split so this test file does not itself look like it holds a key.
    let value = concat!("AKIA", "IOSFODNN7EXAMPLE");
    fs::write(
        src.path().join("deploy.txt"),
        format!("frobnicate the deploy\naws_access_key_id = {value}\nzanzibar region\n"),
    )
    .unwrap();
    let db = home.path().join("hoard.db");
    let mut svc = services(src.path(), &db);
    assert_eq!(run(&mut svc), (1, 1, 0));

    for word in ["frobnicate", "zanzibar"] {
        let hits = svc.search(word, &SearchOpts::default(), 10).unwrap();
        assert_eq!(hits[0].path, "deploy.txt", "{word}");
    }
    let conn = rusqlite::Connection::open(&db).unwrap();
    let (leaks, redacted): (i64, i64) = conn
        .query_row(
            "SELECT sum(instr(content, ?1) > 0), sum(instr(content, '[redacted]') > 0) FROM chunk",
            [value],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((leaks, redacted), (0, 1));
    assert!(
        svc.search(value, &SearchOpts::default(), 10)
            .unwrap()
            .is_empty()
    );

    let text = pollster::block_on(Backend::read(&svc, "s", "deploy.txt", None, None)).unwrap();
    assert_eq!(text, "frobnicate the deploy\n[redacted]\nzanzibar region\n");
}

#[test]
fn sources_gone_from_config_are_pruned() {
    let (a, b, home) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    fs::write(a.path().join("a.txt"), "alpha\n").unwrap();
    fs::write(b.path().join("b.txt"), "beta\n").unwrap();
    let db = home.path().join("hoard.db");
    let src = |name: &str, root: &Path| Source {
        name: name.into(),
        root: root.to_str().unwrap().into(),
        kind: SourceKind::Code,
        writable: false,
        auto_approve: false,
        push: false,
    };
    let mut svc = Services::open(vec![src("a", a.path()), src("b", b.path())], &db).unwrap();
    assert!(svc.index(None).unwrap().iter().all(Result::is_ok));
    assert_eq!(svc.counts("b").unwrap(), Some((1, 1)));

    let mut svc = Services::open(vec![src("a", a.path())], &db).unwrap();
    svc.index(Some("a")).unwrap();
    assert_eq!(svc.counts("b").unwrap(), None);
    assert_eq!(svc.counts("a").unwrap(), Some((1, 1)));
}

#[test]
fn second_run_touches_nothing_then_edit_and_delete_count_one() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::write(src.path().join("a.rs"), "fn alpha() {}\n").unwrap();
    fs::write(src.path().join("b.md"), "# Beta\n\nbeta notes\n").unwrap();
    fs::write(src.path().join("c.txt"), "gamma\n").unwrap();
    let mut svc = services(src.path(), &home.path().join("hoard.db"));

    assert_eq!(run(&mut svc), (3, 3, 0));
    assert_eq!(run(&mut svc), (3, 0, 0));

    fs::write(src.path().join("a.rs"), "fn alpha2() {}\n").unwrap();
    assert_eq!(run(&mut svc), (3, 1, 0));

    fs::remove_file(src.path().join("c.txt")).unwrap();
    assert_eq!(run(&mut svc), (2, 0, 1));
    assert_eq!(svc.counts("s").unwrap().map(|(f, _)| f), Some(2));

    // Reopening the same DB keeps the hashes.
    let mut svc = services(src.path(), &home.path().join("hoard.db"));
    assert_eq!(run(&mut svc), (2, 0, 0));

    svc.forget("s").unwrap();
    assert_eq!(svc.counts("s").unwrap(), None);
}

#[test]
fn crlf_and_lf_checkouts_hash_and_chunk_the_same() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let lf = "fn alpha() {\n    1\n}\n\nfn beta() {}\n";
    fs::write(src.path().join("a.rs"), lf.replace('\n', "\r\n")).unwrap();
    let mut svc = services(src.path(), &home.path().join("hoard.db"));
    assert_eq!(run(&mut svc), (1, 1, 0));
    let crlf_hits = svc.search("alpha", &SearchOpts::default(), 10).unwrap();

    fs::write(src.path().join("a.rs"), lf).unwrap();
    assert_eq!(
        run(&mut svc),
        (1, 0, 0),
        "LF rewrite must not count as a change"
    );
    assert!(!crlf_hits[0].hits[0].snippet.contains('\r'));
}

#[test]
fn search_finds_method_definition_by_symbol_and_honours_filters() {
    let (src, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::create_dir(src.path().join("tests")).unwrap();
    // Over MAX_LINES, so the impl splits into `Store.<method>` chunks.
    let filler = "        let _ = 1;\n".repeat(90);
    fs::write(
        src.path().join("store.rs"),
        format!(
            "struct Store;\n\nimpl Store {{\n    fn open() {{\n{filler}    }}\n\n    fn keyword_candidates(&self) {{}}\n}}\n"
        ),
    )
    .unwrap();
    fs::write(
        src.path().join("tests/store.rs"),
        "fn t() { s.keyword_candidates(); }\n",
    )
    .unwrap();
    // Short and dense in `store` + `open`: beats the long definition on BM25 alone.
    fs::write(
        src.path().join("cli.rs"),
        "fn reopen() { let store = open(store); open(store) }\n",
    )
    .unwrap();
    let mut svc = services(src.path(), &home.path().join("hoard.db"));
    run(&mut svc);

    let opts = SearchOpts::default();
    let files = svc.search("keyword_candidates", &opts, 10).unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        ["store.rs", "tests/store.rs"],
        "tests down-ranked, not dropped"
    );
    assert_eq!(
        files[0].hits[0].symbol.as_deref(),
        Some("Store.keyword_candidates")
    );

    // Hits are in line order within a file; the best one is the highest score.
    let files = svc.search("Store::open", &opts, 10).unwrap();
    let best = files
        .iter()
        .flat_map(|f| &f.hits)
        .max_by(|a, b| a.score.total_cmp(&b.score))
        .unwrap();
    assert_eq!(best.symbol.as_deref(), Some("Store.open"));

    let with_tests = SearchOpts {
        include_tests: true,
        ..opts
    };
    let test_score =
        |o: &SearchOpts| svc.search("keyword_candidates", o, 10).unwrap()[1].hits[0].score;
    assert!(test_score(&with_tests) > test_score(&SearchOpts::default()));

    let other = SearchOpts {
        sources: vec!["nope".into()],
        ..SearchOpts::default()
    };
    assert!(
        svc.search("keyword_candidates", &other, 10)
            .unwrap()
            .is_empty()
    );
}
