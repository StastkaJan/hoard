//! `hoard mcp` over stdio against a temp `HOARD_HOME` with one indexed source.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn hoard(home: &Path, args: &[&str]) {
    let o = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .env("HOARD_EMBED", "none")
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// Sends every message, closes stdin, returns one parsed reply per stdout line.
fn session(home: &Path, msgs: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .env("HOARD_EMBED", "none")
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for m in msgs {
        writeln!(stdin, "{m}").unwrap();
    }
    drop(stdin);
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn call(id: u32, name: &str, args: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": args } })
}

fn text(reply: &Value) -> (&str, bool) {
    let r = &reply["result"];
    (
        r["content"][0]["text"].as_str().unwrap(),
        r["isError"].as_bool().unwrap(),
    )
}

#[test]
fn initialize_list_search_read() {
    let home = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let proj = src.path().join("app");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(
        proj.join("src/lib.rs"),
        "/// Parses the command line.\npub fn parse_args(raw: &str) -> Vec<String> {\n    raw.split(' ').map(String::from).collect()\n}\n",
    )
    .unwrap();
    std::fs::write(src.path().join("outside.txt"), "nope\n").unwrap();
    // Inside the root but never indexed: gitignored, and `.git/` (remote URLs can carry tokens).
    std::fs::write(proj.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(proj.join("ignored.txt"), "local notes\n").unwrap();
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join(".git/config"), "[remote \"origin\"]\n").unwrap();
    hoard(home.path(), &["add", proj.to_str().unwrap()]);

    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "test", "version": "0" } } });
    let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });

    // Before indexing, with another process holding the indexer lock: a hint, not an error.
    let lock = std::fs::File::create(home.path().join("index.lock")).unwrap();
    lock.try_lock().unwrap();
    let r = session(
        home.path(),
        &[
            init.clone(),
            call(2, "search", json!({ "query": "parse_args" })),
        ],
    );
    let (t, err) = text(&r[1]);
    assert!(!err && t.contains("hoard index"), "{t}");
    drop(lock);

    hoard(home.path(), &["index"]);
    let r = session(
        home.path(),
        &[
            init,
            initialized,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            call(3, "search", json!({ "query": "parse_args" })),
            call(
                4,
                "read",
                json!({ "source": "app", "path": "src/lib.rs", "start": 2, "end": 2 }),
            ),
            call(
                5,
                "read",
                json!({ "source": "app", "path": "../outside.txt" }),
            ),
            call(6, "sources", json!({})),
            call(7, "read", json!({ "source": "app", "path": "ignored.txt" })),
            call(8, "read", json!({ "source": "app", "path": ".git/config" })),
            call(
                9,
                "read",
                json!({ "source": "app", "path": r"src\lib.rs", "end": 1 }),
            ),
            call(10, "symbol", json!({ "name": "parse_args" })),
            call(
                11,
                "outline",
                json!({ "source": "app", "path": "src/lib.rs" }),
            ),
            call(12, "outline", json!({ "source": "app" })),
        ],
    );
    assert_eq!(r.len(), 12, "notification got a reply: {r:?}");
    assert_eq!(r[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(r[0]["result"]["serverInfo"]["name"], "hoard");
    let tools: Vec<&str> = r[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tools,
        [
            "search",
            "read",
            "symbol",
            "references",
            "outline",
            "history",
            "note",
            "propose",
            "sources"
        ]
    );

    let (t, err) = text(&r[2]);
    assert!(!err, "{t}");
    // The auto-created, empty `kb` source may still be in its first index.
    let t = t
        .split_once(
            "

",
        )
        .filter(|_| t.starts_with("partial"))
        .map_or(t, |(_, hits)| hits);
    assert!(t.starts_with("[app] src/lib.rs:"), "{t}");
    assert!(t.contains("parse_args"), "{t}");

    let (t, err) = text(&r[3]);
    assert!(!err, "{t}");
    assert_eq!(t, "pub fn parse_args(raw: &str) -> Vec<String> {\n");

    let (t, err) = text(&r[4]);
    assert!(
        err && t.contains("no such file inside the source root"),
        "{t}"
    );

    let (t, err) = text(&r[5]);
    assert!(
        !err && t.starts_with("app (code) ") && t.contains(": 2 files, "),
        "{t}"
    );

    for reply in &r[6..8] {
        let (t, err) = text(reply);
        assert!(
            err && t.contains("no such file inside the source root"),
            "{t}"
        );
    }
    // `\` is normalised to the stored `/` form (Windows only; on Unix it is a name char).
    if cfg!(windows) {
        let (t, err) = text(&r[8]);
        assert!(!err && t == "/// Parses the command line.\n", "{t}");
    }

    assert_eq!(
        text(&r[9]),
        (
            "[app] src/lib.rs:2-4 function parse_args
pub fn parse_args(raw: &str) -> Vec<String> {
doc: Parses the command line.",
            false
        )
    );
    assert_eq!(
        text(&r[10]),
        (
            "[app] src/lib.rs
2-4 function pub fn parse_args(raw: &str) -> Vec<String> {",
            false
        )
    );
    let (t, err) = text(&r[11]);
    assert!(
        !err && t.contains(
            "
src/lib.rs
  pub fn parse_args("
        ),
        "{t}"
    );
}
