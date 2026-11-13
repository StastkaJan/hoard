//! `hoard serve`: MCP (Streamable HTTP, JSON responses only) on `/mcp` and the JSON API on
//! `/api/*`, bound to 127.0.0.1, behind a bearer token and a Host/Origin check.
//!
//! Blocking `tiny_http` with a few worker threads, each owning its own `Services`: `Services`
//! is `!Sync` (RefCells, one SQLite connection) and the core futures are `!Send` (CF2), so no
//! async runtime is needed; handlers are driven with `pollster`, as in `mcp_stdio`.

use std::io::{Read, Write};
use std::sync::Mutex;

use serde_json::Value;
use tiny_http::{Header, Method, Request, Response, Server};

use crate::compose::Services;
use crate::config;

const WORKERS: usize = 4;
const MAX_BODY: usize = 1 << 20;
/// Session id → MCP client name; the oldest is dropped beyond this.
const MAX_SESSIONS: usize = 256;

/// What a request must match before anything is read. `--public` (4.4) builds another one.
struct Gate {
    token: String,
    hosts: Vec<String>,
    origins: Vec<String>,
}

impl Gate {
    fn loopback(port: u16, token: String) -> Self {
        let hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        let origins = hosts.iter().map(|h| format!("http://{h}")).collect();
        Self {
            token,
            hosts,
            origins,
        }
    }
}

struct Shared {
    server: Server,
    gate: Gate,
    sessions: Mutex<Vec<(String, String)>>,
}

type Resp = Response<std::io::Cursor<Vec<u8>>>;

/// Serves until the process is killed.
pub fn serve(port: u16) -> Result<(), String> {
    let token = token()?;
    let svcs = (0..WORKERS)
        .map(|_| Services::local())
        .collect::<Result<Vec<_>, _>>()?;
    let server = Server::http(("127.0.0.1", port)).map_err(|e| format!("serve: {e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .ok_or("serve: not an IP listener")?
        .port();
    let sh = Shared {
        server,
        gate: Gate::loopback(port, token),
        sessions: Mutex::new(Vec::new()),
    };
    println!("http://127.0.0.1:{port}/#token={}", sh.gate.token);
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    // Start the background index now rather than on the first request.
    svcs[0].try_become_indexer();
    std::thread::scope(|s| {
        for svc in svcs {
            let sh = &sh;
            s.spawn(move || {
                for mut req in sh.server.incoming_requests() {
                    // Lazy takeover, as in `hoard mcp`.
                    svc.try_become_indexer();
                    let resp = respond(sh, &svc, &mut req);
                    if let Err(e) = req.respond(resp) {
                        eprintln!("serve: {e}");
                    }
                }
            });
        }
    });
    Ok(())
}

/// `$HOARD_HOME/token`, created on first use (owner-only on Unix; on Windows the file inherits
/// the user-only ACL of the profile directory).
fn token() -> Result<String, String> {
    let path = config::hoard_home().join("token");
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::read_to_string(&path) {
        Ok(t) if t.trim().len() >= 32 => return Ok(t.trim().to_string()),
        Ok(_) => return Err(format!("{}: too short; delete it", path.display())),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(err(e)),
        Err(_) => {}
    }
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).map_err(|e| format!("token: {e}"))?;
    let t: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(&path)
        .and_then(|mut f| f.write_all(t.as_bytes()))
        .map_err(err)?;
    Ok(t)
}

fn eq_ct(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn header<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn reply(code: u16, body: impl Into<Vec<u8>>, json: bool) -> Resp {
    let r = Response::from_data(body.into()).with_status_code(code);
    match json {
        true => r.with_header(Header::from_bytes("Content-Type", "application/json").unwrap()),
        false => r,
    }
}

fn respond(sh: &Shared, svc: &Services, req: &mut Request) -> Resp {
    let g = &sh.gate;
    // DNS rebinding: a page on another name resolving to 127.0.0.1 sends its own Host.
    if !header(req, "Host").is_some_and(|h| g.hosts.iter().any(|a| a == h)) {
        return reply(403, "", false);
    }
    if header(req, "Origin").is_some_and(|o| !g.origins.iter().any(|a| a == o)) {
        return reply(403, "", false);
    }
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    if path != "/mcp" && !path.starts_with("/api/") {
        return reply(404, "", false);
    }
    let authed = header(req, "Authorization")
        .and_then(|a| a.strip_prefix("Bearer "))
        .is_some_and(|t| eq_ct(t.as_bytes(), g.token.as_bytes()));
    if !authed {
        return reply(401, "", false);
    }
    match (path, req.method()) {
        ("/mcp", Method::Post) => mcp(sh, svc, req),
        (_, Method::Get) if path != "/mcp" => {
            let (code, body) = pollster::block_on(hoard_core::api::handle(svc, path, query));
            reply(code, body, true)
        }
        _ => reply(405, "", false),
    }
}

/// One JSON-RPC message in, one JSON response (or 202 for notifications) out.
fn mcp(sh: &Shared, svc: &Services, req: &mut Request) -> Resp {
    if req.body_length().is_some_and(|n| n > MAX_BODY) {
        return reply(413, "", false);
    }
    let mut body = String::new();
    let read = req
        .as_reader()
        .take(MAX_BODY as u64 + 1)
        .read_to_string(&mut body);
    if read.is_err() {
        return reply(400, "", false);
    }
    if body.len() > MAX_BODY {
        return reply(413, "", false);
    }
    // Every worker's Services is reused across sessions: set this request's author first.
    let known = header(req, "Mcp-Session-Id").and_then(|id| {
        let sessions = sh.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions
            .iter()
            .find(|(s, _)| s == id)
            .map(|(_, n)| n.clone())
    });
    hoard_core::ports::Backend::set_client(svc, known.as_deref().unwrap_or(""));
    let msg: Option<Value> = serde_json::from_str(&body).ok();
    let session = msg
        .as_ref()
        .filter(|m| m["method"] == "initialize")
        .and_then(|m| new_session(sh, m["params"]["clientInfo"]["name"].as_str()));
    let Some(out) = pollster::block_on(hoard_core::mcp::handle(svc, &body)) else {
        return reply(202, "", false);
    };
    let r = reply(200, out, true);
    match session {
        Some(id) => r.with_header(Header::from_bytes("Mcp-Session-Id", id).unwrap()),
        None => r,
    }
}

fn new_session(sh: &Shared, client: Option<&str>) -> Option<String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).ok()?;
    let id: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    let mut sessions = sh.sessions.lock().unwrap_or_else(|e| e.into_inner());
    if sessions.len() >= MAX_SESSIONS {
        sessions.remove(0);
    }
    sessions.push((id.clone(), client.unwrap_or("").to_string()));
    Some(id)
}
