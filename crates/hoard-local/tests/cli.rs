//! `hoard add|remove|sources` against a temp `HOARD_HOME`.

use std::process::{Command, Output};

fn hoard(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn add_list_remove() {
    let home = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let proj = src.path().join("my-proj");
    std::fs::create_dir(&proj).unwrap();
    let proj = proj.to_str().unwrap();

    let o = hoard(home.path(), &["add", proj, "--push"]);
    assert!(o.status.success(), "{}", stderr(&o));

    let o = hoard(
        home.path(),
        &["add", proj, "--name", "kb", "--kind", "knowledge"],
    );
    assert!(o.status.success(), "{}", stderr(&o));

    let cfg = hoard_local::config::Config::load(&home.path().join("config.toml")).unwrap();
    let root = &cfg.sources[0].root;
    assert_eq!(root, dunce::canonicalize(proj).unwrap().to_str().unwrap());
    assert!(
        std::path::Path::new(root).is_absolute() && !root.starts_with(r"\\?\"),
        "{root}"
    );

    let list = stdout(&hoard(home.path(), &["sources"]));
    let row = |name: &str| {
        list.lines()
            .find(|l| l.starts_with(name))
            .unwrap()
            .to_string()
    };
    assert!(
        row("my-proj ").contains("code") && row("my-proj ").ends_with("push"),
        "{list}"
    );
    assert!(row("kb ").contains("knowledge"), "{list}");

    let o = hoard(home.path(), &["remove", "my-proj"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let list = stdout(&hoard(home.path(), &["sources"]));
    let names: Vec<&str> = list
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert_eq!(names, ["kb"], "{list}");
}

#[test]
fn duplicate_name_missing_path_and_unknown_name_fail() {
    let home = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let path = src.path().to_str().unwrap();
    assert!(
        hoard(home.path(), &["add", path, "--name", "a"])
            .status
            .success()
    );

    let o = hoard(home.path(), &["add", path, "--name", "a"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stderr(&o).contains("source a already exists"),
        "{}",
        stderr(&o)
    );

    let missing = src.path().join("nope");
    let o = hoard(home.path(), &["add", missing.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("nope"), "{}", stderr(&o));

    let o = hoard(home.path(), &["remove", "b"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("no source named b"), "{}", stderr(&o));
}

#[test]
fn index_search_sources_and_remove_cascade() {
    let home = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let proj = src.path().join("proj");
    std::fs::create_dir(&proj).unwrap();
    std::fs::write(proj.join("lib.rs"), "fn frobnicate_widget() {}\n").unwrap();
    let proj = proj.to_str().unwrap();
    assert!(hoard(home.path(), &["add", proj]).status.success());

    let list = stdout(&hoard(home.path(), &["sources"]));
    assert!(list.lines().nth(1).unwrap().contains("  -  "), "{list}");

    let o = hoard(home.path(), &["index"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stdout(&o).starts_with("proj: scanned 1, changed 1, deleted 0, skipped 0"),
        "{}",
        stdout(&o)
    );
    let o = hoard(home.path(), &["index", "proj"]);
    assert!(
        stdout(&o).contains("changed 0, deleted 0"),
        "{}",
        stdout(&o)
    );

    let list = stdout(&hoard(home.path(), &["sources"]));
    let row: Vec<&str> = list.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(row[3..5], ["1", "1"], "{list}");

    let o = hoard(home.path(), &["search", "frobnicate_widget"]);
    let out = stdout(&o);
    assert!(
        out.starts_with("proj: lib.rs\n  lib.rs:1-1  frobnicate_widget  "),
        "{out}"
    );
    let o = hoard(
        home.path(),
        &["search", "frobnicate_widget", "--json", "-k", "1"],
    );
    let json: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(json[0]["path"], "lib.rs");

    assert!(hoard(home.path(), &["remove", "proj"]).status.success());
    let o = hoard(home.path(), &["search", "frobnicate_widget"]);
    assert_eq!(stdout(&o), "no results\n");
}
