//! `hoard serve` (plan 4.1) against a temp `HOARD_HOME` with one indexed source.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

fn hoard(home: &Path, args: &[&str]) {
    let o = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// Kills the server when the test ends, pass or fail.
struct Serve {
    child: Child,
    port: u16,
    token: String,
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(home: &Path) -> Serve {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hoard"))
        .env("HOARD_HOME", home)
        .args(["serve", "--port", "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    // http://127.0.0.1:<port>/#token=<token>
    let rest = line.trim().strip_prefix("http://127.0.0.1:").expect(&line);
    let (port, token) = rest.split_once("/#token=").expect(&line);
    Serve {
        port: port.parse().unwrap(),
        token: token.into(),
        child,
    }
}

struct Resp {
    status: u16,
    head: String,
    body: String,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

/// One raw HTTP/1.1 exchange; `Host` defaults to `127.0.0.1:<port>` unless given.
fn send(s: &Serve, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Resp {
    let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| *k == "Host") {
        req += &format!("Host: 127.0.0.1:{}\r\n", s.port);
    }
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    req += &format!("Content-Length: {}\r\n\r\n", body.len());
    c.write_all(req.as_bytes()).unwrap();
    // The server may answer (413) before reading it all.
    let _ = c.write_all(body);
    let mut out = Vec::new();
    let _ = c.read_to_end(&mut out);
    let out = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    Resp {
        status: head.split(' ').nth(1).unwrap_or("0").parse().unwrap(),
        head: head.into(),
        body: body.into(),
    }
}

fn get(s: &Serve, path: &str) -> Resp {
    let auth = format!("Bearer {}", s.token);
    send(s, "GET", path, &[("Authorization", &auth)], b"")
}

fn rpc(s: &Serve, session: Option<&str>, msg: Value) -> Resp {
    let auth = format!("Bearer {}", s.token);
    let mut h = vec![
        ("Authorization", auth.as_str()),
        ("Content-Type", "application/json"),
    ];
    h.extend(session.map(|id| ("Mcp-Session-Id", id)));
    send(s, "POST", "/mcp", &h, msg.to_string().as_bytes())
}

fn call(id: u32, name: &str, args: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": args } })
}

#[test]
fn serve_gates_mcp_and_api() {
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
    hoard(home.path(), &["add", proj.to_str().unwrap()]);
    hoard(home.path(), &["index"]);
    let s = serve(home.path());
    assert_eq!(s.token.len(), 64);
    let saved = std::fs::read_to_string(home.path().join("token")).unwrap();
    assert_eq!(saved.trim(), s.token);

    // Auth and the Host/Origin gate come before anything is read.
    let r = send(&s, "GET", "/api/sources", &[], b"");
    assert_eq!((r.status, r.body.as_str()), (401, ""));
    let r = send(
        &s,
        "GET",
        "/api/sources",
        &[("Authorization", "Bearer nope")],
        b"",
    );
    assert_eq!(r.status, 401);
    let wrong = format!("Bearer {}0", &s.token[..63]);
    let r = send(&s, "GET", "/api/sources", &[("Authorization", &wrong)], b"");
    assert_eq!(r.status, 401);
    let auth = format!("Bearer {}", s.token);
    let r = send(
        &s,
        "GET",
        "/api/sources",
        &[("Authorization", &auth), ("Host", "evil.example:80")],
        b"",
    );
    assert_eq!(r.status, 403);
    let r = send(
        &s,
        "GET",
        "/api/sources",
        &[("Authorization", &auth), ("Origin", "http://evil.example")],
        b"",
    );
    assert_eq!(r.status, 403);
    let local = format!("http://localhost:{}", s.port);
    let r = send(
        &s,
        "GET",
        "/api/sources",
        &[("Authorization", &auth), ("Origin", &local)],
        b"",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(get(&s, "/nope").status, 404);

    // MCP: initialize issues a session; notifications get 202; tools work.
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "http-agent", "version": "0" } } });
    let r = rpc(&s, None, init);
    assert_eq!(r.status, 200);
    assert!(
        r.header("Content-Type")
            .unwrap()
            .starts_with("application/json")
    );
    assert_eq!(r.json()["result"]["serverInfo"]["name"], "hoard");
    let sid = r.header("Mcp-Session-Id").expect(&r.head).to_string();
    let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let r = rpc(&s, Some(&sid), note);
    assert_eq!((r.status, r.body.as_str()), (202, ""));
    let r = rpc(
        &s,
        Some(&sid),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    let tools = r.json()["result"]["tools"].to_string();
    assert!(tools.contains("\"search\"") && tools.contains("\"propose\""));
    let r = rpc(
        &s,
        Some(&sid),
        call(3, "search", json!({ "query": "parse_args" })),
    );
    let t = r.json()["result"]["content"][0]["text"].to_string();
    assert!(t.contains("src/lib.rs"), "{t}");
    assert_eq!(get(&s, "/mcp").status, 405);
    let big = vec![b' '; (1 << 20) + 1];
    let r = send(&s, "POST", "/mcp", &[("Authorization", &auth)], &big);
    assert_eq!(r.status, 413);

    // The session's client is the proposal author; no session falls back to hoard-agent.
    let new = |id, path| {
        call(
            id,
            "propose",
            json!({ "path": path, "content": "# N\n", "reason": "r" }),
        )
    };
    let r = rpc(&s, Some(&sid), new(4, "notes/a.md"));
    assert_eq!(r.json()["result"]["isError"], false, "{}", r.body);
    let r = rpc(&s, Some("unknown"), new(5, "notes/b.md"));
    assert_eq!(r.json()["result"]["isError"], false, "{}", r.body);
    let list = get(&s, "/api/proposals").json();
    let author = |path: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|p| p["path"] == path)
            .map(|p| p["author"].clone())
    };
    assert_eq!(author("notes/a.md"), Some("http-agent".into()), "{list}");
    assert_eq!(author("notes/b.md"), Some("hoard-agent".into()), "{list}");
    let id = list[0]["id"].as_str().unwrap();
    let d = get(&s, &format!("/api/proposals/{id}")).json();
    assert!(d["diff"].as_str().unwrap().contains("+# N"), "{d}");

    // API: search, file (with a range), the path guard, and errors as JSON.
    let r = get(&s, "/api/search?q=parse%5Fargs&k=5");
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["files"][0]["path"], "src/lib.rs", "{}", r.body);
    let r = get(&s, "/api/file?source=app&path=src/lib.rs&start=2&end=2");
    assert_eq!(r.status, 200);
    assert!(
        r.json()["text"]
            .as_str()
            .unwrap()
            .starts_with("pub fn parse_args")
    );
    let r = get(&s, "/api/file?source=app&path=..%2Foutside.txt");
    assert_eq!(r.status, 400, "{}", r.body);
    let e = r.json()["error"].as_str().unwrap().to_string();
    assert!(e.contains("refused") && !e.contains("nope"), "{e}");
    assert!(!e.contains(&*src.path().to_string_lossy()), "{e}");
    let r = get(&s, "/api/file?source=missing&path=x");
    assert_eq!(r.status, 404);
    assert!(r.json()["error"].is_string());
    let r = get(&s, "/api/sources").json();
    assert!(r.to_string().contains("\"name\":\"app\""), "{r}");
}

/// Plan 4.2: the UI files load without the token and carry the ADR 0005 headers; approve and
/// reject over `/api` need it.
#[test]
fn serve_ui_and_review() {
    let home = tempfile::tempdir().unwrap();
    let s = serve(home.path());
    for (path, ct, has) in [
        ("/", "text/html", "/app.js"),
        ("/app.js", "text/javascript", "textContent"),
        ("/style.css", "text/css", "prefers-color-scheme"),
    ] {
        let r = send(&s, "GET", path, &[], b"");
        assert_eq!(r.status, 200, "{path}");
        assert!(r.header("Content-Type").unwrap().starts_with(ct), "{path}");
        assert!(r.body.contains(has), "{path}");
        assert_eq!(
            r.header("Content-Security-Policy"),
            Some("default-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'none'")
        );
        assert_eq!(r.header("X-Content-Type-Options"), Some("nosniff"));
        assert_eq!(r.header("Referrer-Policy"), Some("no-referrer"));
    }
    assert_eq!(send(&s, "POST", "/", &[], b"").status, 405);
    let r = send(&s, "GET", "/", &[("Host", "evil.example:80")], b"");
    assert_eq!(r.status, 403);
    assert_eq!(send(&s, "GET", "/api/proposals", &[], b"").status, 401);

    let propose = |id, path| {
        let msg = call(
            id,
            "propose",
            json!({ "path": path, "content": "<b>x</b>
", "reason": "r" }),
        );
        let r = rpc(&s, None, msg);
        assert_eq!(r.json()["result"]["isError"], false, "{}", r.body);
    };
    propose(1, "notes/yes.md");
    propose(2, "notes/no.md");
    let list = get(&s, "/api/proposals").json();
    let id = |path: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|p| p["path"] == path)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (yes, no) = (id("notes/yes.md"), id("notes/no.md"));
    let auth = format!("Bearer {}", s.token);
    let post = |path: &str, auth: &[(&str, &str)]| send(&s, "POST", path, auth, b"");

    let r = post(&format!("/api/proposals/{yes}/approve"), &[]);
    assert_eq!(r.status, 401);
    let r = post(
        &format!("/api/proposals/{yes}/approve"),
        &[("Authorization", &auth)],
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["status"], "approved");
    let r = post(
        &format!("/api/proposals/{yes}/approve"),
        &[("Authorization", &auth)],
    );
    assert_eq!(r.status, 409, "{}", r.body);
    let r = post(
        &format!("/api/proposals/{no}/reject"),
        &[("Authorization", &auth)],
    );
    assert_eq!(
        (r.status, r.json()["status"].clone()),
        (200, "rejected".into()),
        "{}",
        r.body
    );
    let r = post(
        &format!("/api/proposals/{no}/merge"),
        &[("Authorization", &auth)],
    );
    assert_eq!(r.status, 404);
    assert_eq!(get(&s, "/api/proposals").json(), json!([]));
    let merged = std::fs::read_to_string(home.path().join("kb/notes/yes.md")).unwrap();
    assert!(merged.contains("<b>x</b>"), "{merged}");
}
