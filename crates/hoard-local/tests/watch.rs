//! Plan 2.5: the holder of `index.lock` watches; edits are searchable within 5 s; takeover.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn hoard(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

/// A `hoard` child whose stderr is collected by a thread.
struct Proc {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    err: Arc<Mutex<String>>,
}

impl Proc {
    fn spawn(home: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hoard"))
            .env("HOARD_HOME", home)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let err = Arc::new(Mutex::new(String::new()));
        let (sink, mut stderr) = (err.clone(), child.stderr.take().unwrap());
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                sink.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        Proc {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            err,
        }
    }

    fn stderr(&self) -> String {
        self.err.lock().unwrap().clone()
    }

    fn wait_stderr(&self, needle: &str) {
        let t = Instant::now();
        while !self.stderr().contains(needle) {
            assert!(
                t.elapsed() < Duration::from_secs(60),
                "no {needle:?} in:\n{}",
                self.stderr()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn rpc(&mut self, msg: Value) -> Value {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn search(&mut self, q: &str) -> String {
        let r = self.rpc(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "search", "arguments": { "query": q } } }));
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Polls `f` until it is true; returns how long it took, failing after `limit`.
fn within(limit: Duration, mut f: impl FnMut() -> bool) -> Duration {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < limit, "not within {limit:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    t.elapsed()
}

fn cli_search(home: &Path, q: &str) -> String {
    String::from_utf8(hoard(home, &["search", q]).stdout).unwrap()
}

#[test]
fn index_watch_reindexes_edits_and_deletes_but_not_ignored_or_secret_files() {
    let home = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let root = src.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.rs"), "fn alpha_one() {}\n").unwrap();
    std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    assert!(
        hoard(home.path(), &["add", root.to_str().unwrap()])
            .status
            .success()
    );

    let w = Proc::spawn(home.path(), &["index", "--watch"]);
    w.wait_stderr("watch: 1 source(s)");
    let held = hoard(home.path(), &["index"]);
    assert!(!held.status.success());
    assert!(String::from_utf8_lossy(&held.stderr).contains("another hoard process is indexing"));

    std::fs::write(root.join("new.rs"), "fn zebra_quux() {}\n").unwrap();
    let took = within(Duration::from_secs(5), || {
        cli_search(home.path(), "zebra_quux").contains("new.rs")
    });
    eprintln!("edit searchable after {took:?}");

    std::fs::write(root.join("ignored.txt"), "xyzzyplugh\n").unwrap();
    std::fs::write(root.join(".env"), "API_KEY=frobozzwand\n").unwrap();
    std::fs::remove_file(root.join("lib.rs")).unwrap();
    within(Duration::from_secs(5), || {
        cli_search(home.path(), "alpha_one").contains("no results")
    });
    assert!(cli_search(home.path(), "xyzzyplugh").contains("no results"));
    assert!(cli_search(home.path(), "frobozzwand").contains("no results"));

    // A directory removed at once drops everything under it.
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/deep.rs"), "fn deep_marker() {}\n").unwrap();
    within(Duration::from_secs(5), || {
        cli_search(home.path(), "deep_marker").contains("deep.rs")
    });
    std::fs::remove_dir_all(root.join("sub")).unwrap();
    within(Duration::from_secs(5), || {
        cli_search(home.path(), "deep_marker").contains("no results")
    });
}

#[test]
fn one_mcp_process_indexes_and_another_takes_over_when_it_dies() {
    let home = tempfile::tempdir().unwrap();
    let src = tempfile::tempdir().unwrap();
    let root = src.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.rs"), "fn alpha_one() {}\n").unwrap();
    assert!(
        hoard(home.path(), &["add", root.to_str().unwrap()])
            .status
            .success()
    );
    let init = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "test", "version": "0" } } });

    let mut a = Proc::spawn(home.path(), &["mcp"]);
    let mut b = Proc::spawn(home.path(), &["mcp"]);
    a.rpc(init.clone());
    a.wait_stderr("watch: 1 source(s)");
    b.rpc(init.clone());
    assert!(b.search("alpha_one").contains("lib.rs"));
    assert!(!b.stderr().contains("indexer:"), "{}", b.stderr());

    a.child.kill().unwrap();
    a.child.wait().unwrap();
    // The OS may release the lock a moment after the process is gone.
    within(Duration::from_secs(5), || {
        b.rpc(init.clone());
        b.stderr().contains("indexer: holding lock")
    });
    b.wait_stderr("watch: 1 source(s)");
    std::fs::write(root.join("new.rs"), "fn zebra_quux() {}\n").unwrap();
    within(Duration::from_secs(5), || {
        b.search("zebra_quux").contains("new.rs")
    });
    assert_eq!(a.stderr().matches("indexer: holding lock").count(), 1);
    assert_eq!(b.stderr().matches("indexer: holding lock").count(), 1);
}
