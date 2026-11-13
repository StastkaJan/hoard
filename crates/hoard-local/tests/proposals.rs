//! Plan 3.2 + 3.3 over real `hoard mcp` sessions and `hoard review`, on temp git repos.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

fn hoard(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

/// `hoard <args>` must succeed; its stdout.
fn ok(home: &Path, args: &[&str]) -> String {
    let o = hoard(home, args);
    assert!(
        o.status.success(),
        "hoard {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Ann")
        .env("GIT_AUTHOR_EMAIL", "ann@example.com")
        .env("GIT_COMMITTER_NAME", "Ann")
        .env("GIT_COMMITTER_EMAIL", "ann@example.com")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A repo on `main` with `files` committed.
fn repo(dir: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    for (p, c) in files {
        std::fs::create_dir_all(dir.join(p).parent().unwrap()).unwrap();
        std::fs::write(dir.join(p), c).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
}

fn session(home: &Path, msgs: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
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

fn init() -> Value {
    json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": { "name": "test-agent", "version": "1" } } })
}

fn call(id: u32, name: &str, args: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": args } })
}

fn text(reply: &Value) -> (String, bool) {
    let r = &reply["result"];
    (
        r["content"][0]["text"].as_str().unwrap().to_string(),
        r["isError"].as_bool().unwrap(),
    )
}

/// The ULID in a "Proposal <id> ..." / "... (proposal <id>)" reply.
fn id_in(t: &str) -> String {
    t.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| w.len() == 26)
        .unwrap_or_else(|| panic!("no id in {t}"))
        .to_string()
}

/// Files in the working tree (no `.git`), sorted.
fn tree(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.file_name() == ".git" {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                out.push(e.path().strip_prefix(dir).unwrap().display().to_string());
            }
        }
    }
    out.sort();
    out
}

const TONE: &str = "---\ntype: tone\ntitle: Press\napplies_to: [press-release]\n---\n# Press\n\nVoice: calm, zebrafinch-precise.\n";

#[test]
fn propose_review_approve_reject_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let kb = home.join("kb");
    let r = session(
        home,
        &[
            init(),
            call(
                1,
                "propose",
                json!({ "path": "tones/press.md", "content": TONE, "reason": "User corrected the press tone" }),
            ),
            call(
                2,
                "propose",
                json!({ "path": "notes/drop.md", "content": "# Drop me\n", "reason": "to reject" }),
            ),
            call(
                3,
                "propose",
                json!({ "path": "../escape.md", "content": "x", "reason": "r" }),
            ),
            call(
                4,
                "propose",
                json!({ "path": "notes/key.md", "content": concat!("aws_access_key_id = AKIA", "IOSFODNN7EXAMPLE\n"), "reason": "r" }),
            ),
            call(
                5,
                "propose",
                json!({ "path": "notes/p.md", "reason": "r",
                "patch": "--- a/notes/p.md\n+++ b/notes/p.md\n@@ -1 +1 @@\n-not there\n+new\n" }),
            ),
            call(
                6,
                "propose",
                json!({ "source": "nope", "path": "a.md", "content": "x", "reason": "r" }),
            ),
        ],
    );
    let (t1, err) = text(&r[1]);
    assert!(!err && t1.contains("waiting for human review"), "{t1}");
    let (t2, err) = text(&r[2]);
    assert!(!err, "{t2}");
    let (keep, drop) = (id_in(&t1), id_in(&t2));
    for (i, why) in [
        (3, "refused path"),
        (4, "looks like a secret"),
        (5, "patch"),
        (6, "no source named nope"),
    ] {
        let (t, err) = text(&r[i]);
        assert!(err && t.contains(why), "{why}: {t}");
    }

    // Main and its working tree are untouched; only the two branches exist besides main.
    let main0 = git(&kb, &["rev-parse", "main"]);
    assert_eq!(git(&kb, &["rev-list", "--count", "main"]), "1");
    assert!(tree(&kb).is_empty(), "{:?}", tree(&kb));
    let branches = git(&kb, &["branch", "--format=%(refname:short)"]);
    assert_eq!(branches.lines().count(), 3, "{branches}");
    assert!(
        std::fs::read_dir(home.join("worktrees"))
            .unwrap()
            .next()
            .is_none(),
        "worktree left behind"
    );

    let list = ok(home, &["review"]);
    assert!(
        list.contains(&keep) && list.contains(&drop) && list.contains("by test-agent"),
        "{list}"
    );
    let show = ok(home, &["review", "show", &keep.to_lowercase()]);
    assert!(
        show.contains("+Voice: calm, zebrafinch-precise.") && show.contains("User corrected"),
        "{show}"
    );

    let out = ok(home, &["review", "approve", &keep]);
    assert!(out.contains("approved") && out.contains("indexed"), "{out}");
    assert_eq!(read(&kb.join("tones/press.md")), TONE);
    assert_eq!(
        git(
            &kb,
            &["log", "-1", "--format=%an|%s", "--", "tones/press.md"]
        ),
        "test-agent|hoard: propose tones/press.md"
    );
    let hits = ok(home, &["search", "zebrafinch"]);
    assert!(hits.contains("kb: tones/press.md"), "{hits}");
    let again = hoard(home, &["review", "approve", &keep]);
    assert!(String::from_utf8_lossy(&again.stderr).contains("already approved"));

    let main1 = git(&kb, &["rev-parse", "main"]);
    assert_ne!(main0, main1);
    ok(home, &["review", "reject", &drop]);
    assert_eq!(git(&kb, &["rev-parse", "main"]), main1, "reject moved main");
    assert_eq!(git(&kb, &["branch", "--format=%(refname:short)"]), "main");
    assert!(!kb.join("notes/drop.md").exists());
    assert_eq!(ok(home, &["review", "list"]).trim(), "no open proposals");
    let bad = hoard(home, &["review", "show", "../../etc"]);
    assert!(String::from_utf8_lossy(&bad.stderr).contains("not a proposal id"));

    // 3.6: the approved tone is an MCP prompt.
    let r = session(
        home,
        &[
            init(),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "prompts/list" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "prompts/get", "params": { "name": "tone/press" } }),
        ],
    );
    let names: Vec<&str> = r[1]["result"]["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["tone/press"]);
    let body = r[2]["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(body.contains("zebrafinch"), "{body}");
}

#[test]
fn writable_sources_conflict_auto_approve_and_read_only() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = tempfile::tempdir().unwrap();
    let (notes, auto, ro) = (
        dir.path().join("notes"),
        dir.path().join("auto"),
        dir.path().join("ro"),
    );
    repo(
        &notes,
        &[("note.md", "line one\nline two\n"), ("other.md", "x\n")],
    );
    repo(&auto, &[]);
    repo(&ro, &[]);
    let add = |p: &Path, extra: &[&str]| {
        let mut a = vec!["add", p.to_str().unwrap(), "--kind", "knowledge"];
        a.extend_from_slice(extra);
        ok(home, &a);
    };
    add(&notes, &["--writable"]);
    add(&auto, &["--writable", "--auto-approve"]);
    add(&ro, &[]);

    let edit = "--- a/note.md\n+++ b/note.md\n@@ -1,2 +1,2 @@\n line one\n-line two\n+line two, proposed\n";
    let both = "--- a/other.md\n+++ b/other.md\n@@ -1 +1 @@\n-x\n+y\n";
    let r = session(
        home,
        &[
            init(),
            call(
                1,
                "propose",
                json!({ "source": "notes", "path": "note.md", "patch": edit, "reason": "fix" }),
            ),
            call(
                2,
                "propose",
                json!({ "source": "notes", "path": "note.md", "patch": both, "reason": "sneaky" }),
            ),
            call(
                3,
                "propose",
                json!({ "source": "auto", "path": "a/new.md", "content": "# New\n", "reason": "auto" }),
            ),
            call(
                4,
                "propose",
                json!({ "source": "ro", "path": "a.md", "content": "x", "reason": "r" }),
            ),
        ],
    );
    let (t, err) = text(&r[1]);
    assert!(!err, "{t}");
    let id = id_in(&t);
    let (t, err) = text(&r[2]);
    assert!(err && t.contains("must change note.md only"), "{t}");
    let (t, err) = text(&r[3]);
    assert!(!err && t.starts_with("Committed [auto] a/new.md"), "{t}");
    assert_eq!(read(&auto.join("a/new.md")), "# New\n");
    assert_eq!(git(&auto, &["branch", "--format=%(refname:short)"]), "main");
    let (t, err) = text(&r[4]);
    assert!(err && t.contains("not writable"), "{t}");

    // Main moves under the proposal: approve conflicts, aborts, keeps the branch.
    std::fs::write(
        notes.join("note.md"),
        "line one\nline two, edited on main\n",
    )
    .unwrap();
    git(&notes, &["commit", "-qam", "edit on main"]);
    let head = git(&notes, &["rev-parse", "HEAD"]);
    let o = hoard(home, &["review", "approve", &id]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success() && err.contains("conflict"), "{err}");
    assert_eq!(git(&notes, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&notes, &["status", "--porcelain"]), "");
    git(
        &notes,
        &["rev-parse", "--verify", &format!("proposal/{id}")],
    );
    let list = ok(home, &["review"]);
    assert!(list.contains(&id) && list.contains("conflict"), "{list}");
    // The auto-approved one is recorded, but not waiting for review.
    assert_eq!(list.lines().count(), 1, "{list}");
}

#[test]
fn history_log_and_blame() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    repo(&app, &[("src/lib.rs", "fn a() {}\nfn b() {}\n")]);
    std::fs::write(
        app.join("src/lib.rs"),
        "fn a() {}\nfn b() { 2 }\nfn c() {}\n",
    )
    .unwrap();
    git(
        &app,
        &["commit", "-qam", "change b, add c", "--author=Bo <bo@x>"],
    );
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("a.txt"), "x\n").unwrap();
    ok(home, &["add", app.to_str().unwrap()]);
    ok(home, &["add", plain.to_str().unwrap()]);
    ok(home, &["index"]);
    let r = session(
        home,
        &[
            init(),
            call(
                1,
                "history",
                json!({ "source": "app", "path": "src/lib.rs", "start": 1, "end": 3 }),
            ),
            call(
                2,
                "history",
                json!({ "source": "app", "path": "src/lib.rs", "limit": 1 }),
            ),
            call(3, "history", json!({ "source": "plain", "path": "a.txt" })),
            call(
                4,
                "history",
                json!({ "source": "app", "path": "../plain/a.txt" }),
            ),
        ],
    );
    let (t, err) = text(&r[1]);
    assert!(!err, "{t}");
    let lines: Vec<&str> = t.lines().collect();
    assert_eq!(lines[0], "[app] src/lib.rs: last 2 commits, newest first");
    assert!(
        lines[1].ends_with("Bo: change b, add c") && lines[2].ends_with("Ann: init"),
        "{t}"
    );
    assert_eq!(lines[4], "blame 1-3:");
    assert!(
        lines[5].starts_with("1 ") && lines[5].ends_with("Ann: init"),
        "{t}"
    );
    assert!(
        lines[6].starts_with("2-3 ") && lines[6].ends_with("Bo: change b, add c"),
        "{t}"
    );
    let (t, _) = text(&r[2]);
    assert_eq!(t.lines().count(), 2, "{t}");
    let (t, err) = text(&r[3]);
    assert!(err && t.contains("not a git repository"), "{t}");
    let (t, err) = text(&r[4]);
    assert!(
        err && t.contains("no such file inside the source root"),
        "{t}"
    );
}

/// File text with `\r\n` as `\n` (git may check out CRLF, e.g. `core.autocrlf` on Windows).
fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap().replace("\r\n", "\n")
}
