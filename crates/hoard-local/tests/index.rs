//! Step 1.4/1.5: incremental indexing and search through `Services`.

use std::fs;
use std::path::Path;

use hoard_core::model::{Source, SourceKind};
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
    let r: IndexReport = svc.index(Some("s")).unwrap().remove(0);
    (r.scanned, r.changed, r.deleted)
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
    let mut svc = services(src.path(), &home.path().join("hoard.db"));
    run(&mut svc);

    let opts = SearchOpts::default();
    let files = svc.search("keyword_candidates", &opts, 10).unwrap();
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["store.rs"]);
    assert_eq!(
        files[0].hits[0].symbol.as_deref(),
        Some("Store.keyword_candidates")
    );

    let with_tests = SearchOpts {
        include_tests: true,
        ..opts
    };
    let files = svc.search("keyword_candidates", &with_tests, 10).unwrap();
    assert_eq!(files.len(), 2);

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
