//! `hoard serve`: MCP (Streamable HTTP, JSON responses only) on `/mcp`, the JSON API on
//! `/api/*` and the web UI on `/`, bound to 127.0.0.1, behind a bearer token and a Host/Origin check.
//! `--public` (a remote, plan 4.4): any bind address, Host = `[serve] public_host`, two tokens
//! (MCP token: `/mcp` + read-only `/api`; admin token: also `/sync/*` and approve/reject), plain
//! HTTP meant to sit behind a TLS reverse proxy.
//!
//! A small blocking HTTP/1.1 server on `std::net` (`httparse` for the head): one accept loop
//! hands sockets to a few workers, each owning its own `Services`: `Services` is `!Sync`
//! (RefCells, one SQLite connection) and the core futures are `!Send` (CF2), so no async
//! runtime is needed; handlers are driven with `pollster`, as in `mcp_stdio`. One request per
//! connection (`Connection: close`), `Content-Length` bodies only, one deadline per request,
//! and a body is never read (or allocated) before its declared length passed the route's cap.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::compose::Services;
use crate::config;

const WORKERS: usize = 4;
const MAX_BODY: usize = 1 << 20;
/// `/sync/files` batches carry file text plus chunks (admin token only).
const MAX_SYNC_BODY: usize = 64 << 20;
/// Session id → MCP client name; the oldest is dropped beyond this.
const MAX_SESSIONS: usize = 256;
/// To read one request (head and body), and per write.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Request line plus headers.
const MAX_HEAD: usize = 16 << 10;
const MAX_HEADERS: usize = 64;

/// What a request must match before anything is read.
struct Gate {
    /// `/mcp` and read-only `/api`.
    token: String,
    /// Also `/sync/*` and approve/reject; the same token on loopback.
    admin: String,
    hosts: Vec<String>,
    origins: Vec<String>,
    /// Serve `/sync/*` (only `--public`).
    sync: bool,
}

impl Gate {
    fn loopback(port: u16, token: String) -> Self {
        let hosts = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        let origins = hosts.iter().map(|h| format!("http://{h}")).collect();
        Self {
            admin: token.clone(),
            token,
            hosts,
            origins,
            sync: false,
        }
    }

    /// From `[serve]`; refuses without `public_host` and both token files, or with one token
    /// for both roles.
    fn public(cfg: Option<&config::Serve>) -> Result<Self, String> {
        let need = |v: &Option<String>, key: &str| {
            v.clone()
                .filter(|v| !v.trim().is_empty())
                .ok_or(format!("serve --public: set [serve] {key} in config.toml"))
        };
        let cfg = cfg.cloned().unwrap_or_default();
        let host = need(&cfg.public_host, "public_host")?;
        let token = config::read_token(&need(&cfg.mcp_token_file, "mcp_token_file")?)?;
        let admin = config::read_token(&need(&cfg.admin_token_file, "admin_token_file")?)?;
        if eq_ct(token.as_bytes(), admin.as_bytes()) {
            return Err("serve --public: mcp and admin tokens must differ".into());
        }
        Ok(Self {
            token,
            admin,
            origins: vec![format!("https://{host}")],
            hosts: vec![host],
            sync: true,
        })
    }
}

struct Shared {
    gate: Gate,
    sessions: Mutex<Vec<(String, String)>>,
}

/// A parsed request head; the body is read only by [`Req::body`].
struct Req<'a> {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    /// Declared `Content-Length` (0 if none; `u64::MAX` if it does not fit).
    len: u64,
    /// Bytes read past the head.
    early: Vec<u8>,
    stream: &'a mut TcpStream,
    deadline: Instant,
}

struct Resp {
    code: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn with_header(mut self, k: &'static str, v: impl Into<String>) -> Self {
        self.headers.push((k, v.into()));
        self
    }
}

/// Serves on loopback until the process is killed.
pub fn serve(port: u16) -> Result<(), String> {
    let token = token()?;
    #[cfg(windows)]
    warn_outside_profile(&config::hoard_home());
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("serve: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let gate = Gate::loopback(port, token);
    let banner = format!("http://127.0.0.1:{port}/#token={}", gate.token);
    run(listener, gate, &banner)
}

/// `hoard serve --public`: checks `[serve]` before binding; never prints a token.
pub fn serve_public(bind: &str) -> Result<(), String> {
    let cfg = config::Config::load(&config::hoard_home().join("config.toml"))?;
    let gate = Gate::public(cfg.serve.as_ref())?;
    let listener = TcpListener::bind(bind).map_err(|e| format!("serve: {bind}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let banner = format!(
        "serving https://{} on {addr} (behind a TLS proxy)",
        gate.hosts[0]
    );
    run(listener, gate, &banner)
}

/// On Windows the token file is only as private as `HOARD_HOME`'s inherited ACL.
#[cfg(windows)]
fn warn_outside_profile(home: &std::path::Path) {
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && outside(home, std::path::Path::new(&profile))
    {
        eprintln!(
            "warning: HOARD_HOME ({}) is outside %USERPROFILE%; other users may be able to read its token file",
            home.display()
        );
    }
}

#[cfg(windows)]
fn outside(home: &std::path::Path, profile: &std::path::Path) -> bool {
    let low = |p: &std::path::Path| std::path::PathBuf::from(p.to_string_lossy().to_lowercase());
    let home = std::path::absolute(home).unwrap_or_else(|_| home.into());
    !low(&home).starts_with(low(profile))
}

fn run(listener: TcpListener, gate: Gate, banner: &str) -> Result<(), String> {
    let svcs = (0..WORKERS)
        .map(|_| Services::local())
        .collect::<Result<Vec<_>, _>>()?;
    let sh = Shared {
        gate,
        sessions: Mutex::new(Vec::new()),
    };
    println!("{banner}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    // Start the background index now rather than on the first request.
    svcs[0].try_become_indexer();
    let (tx, rx) = mpsc::sync_channel::<TcpStream>(64);
    let rx = Mutex::new(rx);
    std::thread::scope(|s| {
        for svc in svcs {
            let (sh, rx) = (&sh, &rx);
            s.spawn(move || {
                loop {
                    let next = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok(stream) = next else { return };
                    // Lazy takeover, as in `hoard mcp`.
                    svc.try_become_indexer();
                    handle(sh, &svc, stream);
                }
            });
        }
        for conn in listener.incoming() {
            match conn.map(|c| tx.send(c)) {
                Ok(Ok(())) => {}
                Ok(Err(_)) => break,
                Err(e) => eprintln!("serve: {e}"),
            }
        }
    });
    Ok(())
}

/// One request, one response, then close.
fn handle(sh: &Shared, svc: &Services, mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(TIMEOUT));
    let resp = match read_head(&mut stream) {
        Ok(mut req) => respond(sh, svc, &mut req),
        Err(Some(r)) => r,
        Err(None) => return,
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.code,
        reason(resp.code),
        resp.body.len()
    );
    let web = hoard_core::web::HEADERS.iter().map(|(k, v)| (*k, *v));
    for (k, v) in web.chain(resp.headers.iter().map(|(k, v)| (*k, v.as_str()))) {
        head += &format!("{k}: {v}\r\n");
    }
    head += "\r\n";
    if let Err(e) = stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&resp.body))
    {
        eprintln!("serve: {e}");
        return;
    }
    // Closing with unread request bytes sends a RST that can destroy the reply in flight:
    // signal the end, then discard what the client still sends, briefly.
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut sink = [0u8; 8192];
    while matches!(read_by(&mut stream, deadline, &mut sink), Ok(1..)) {}
}

/// One `read`, or `TimedOut` once `deadline` has passed.
fn read_by(s: &mut TcpStream, deadline: Instant, buf: &mut [u8]) -> std::io::Result<usize> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(ErrorKind::TimedOut.into());
    }
    s.set_read_timeout(Some(left))?;
    s.read(buf)
}

/// Reads and parses the head (at most `MAX_HEAD` bytes). `Err(None)`: the client went away
/// or stalled; just close.
fn read_head(stream: &mut TcpStream) -> Result<Req<'_>, Option<Resp>> {
    let deadline = Instant::now() + TIMEOUT;
    let mut buf = vec![0u8; MAX_HEAD];
    let mut n = 0;
    loop {
        if n == MAX_HEAD {
            return Err(Some(reply(431, "", false)));
        }
        match read_by(stream, deadline, &mut buf[n..]) {
            Ok(0) | Err(_) => return Err(None),
            Ok(k) => n += k,
        }
        let mut hs = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut r = httparse::Request::new(&mut hs);
        let end = match r.parse(&buf[..n]) {
            Ok(httparse::Status::Partial) => continue,
            Ok(httparse::Status::Complete(end)) => end,
            Err(httparse::Error::TooManyHeaders) => return Err(Some(reply(431, "", false))),
            Err(_) => return Err(Some(reply(400, "", false))),
        };
        let headers: Vec<(String, String)> = r
            .headers
            .iter()
            .map(|h| {
                let v = String::from_utf8_lossy(h.value).trim().to_string();
                (h.name.to_string(), v)
            })
            .collect();
        let named = |n: &'static str| {
            headers
                .iter()
                .filter(move |(k, _)| k.eq_ignore_ascii_case(n))
        };
        // Only Content-Length framing: a chunked body left unread would be the next request.
        if named("Transfer-Encoding").next().is_some() {
            return Err(Some(reply(501, "", false)));
        }
        let mut lens = named("Content-Length").map(|(_, v)| v.as_str());
        let len = match (lens.next(), lens.next()) {
            (None, _) => 0,
            (Some(v), None) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => {
                v.parse().unwrap_or(u64::MAX)
            }
            _ => return Err(Some(reply(400, "", false))),
        };
        return Ok(Req {
            method: r.method.unwrap_or_default().to_string(),
            url: r.path.unwrap_or_default().to_string(),
            len,
            early: buf[end..n].to_vec(),
            headers,
            stream,
            deadline,
        });
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        _ => "",
    }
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

fn header<'a>(req: &'a Req, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn reply(code: u16, body: impl Into<Vec<u8>>, json: bool) -> Resp {
    let r = Resp {
        code,
        headers: Vec::new(),
        body: body.into(),
    };
    match json {
        true => r.with_header("Content-Type", "application/json"),
        false => r,
    }
}

fn respond(sh: &Shared, svc: &Services, req: &mut Req) -> Resp {
    let g = &sh.gate;
    // DNS rebinding: a page on another name resolving to 127.0.0.1 sends its own Host.
    let host = header(req, "Host");
    if !host.is_some_and(|h| g.hosts.iter().any(|a| a.eq_ignore_ascii_case(h))) {
        return reply(403, "", false);
    }
    let origin = header(req, "Origin");
    if origin.is_some_and(|o| !g.origins.iter().any(|a| a.eq_ignore_ascii_case(o))) {
        return reply(403, "", false);
    }
    let url = req.url.clone();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    // The UI loads without the token; it sends it on every `/api` call.
    if let Some((ct, body)) = hoard_core::web::asset(path) {
        return match req.method.as_str() {
            "GET" => reply(200, body, false).with_header("Content-Type", ct),
            _ => reply(405, "", false),
        };
    }
    let sync = g.sync && path.starts_with("/sync/");
    if path != "/mcp" && !path.starts_with("/api/") && !sync {
        return reply(404, "", false);
    }
    let bearer = header(req, "Authorization").and_then(|a| a.strip_prefix("Bearer "));
    let admin = bearer.is_some_and(|t| eq_ct(t.as_bytes(), g.admin.as_bytes()));
    if !admin && !bearer.is_some_and(|t| eq_ct(t.as_bytes(), g.token.as_bytes())) {
        return reply(401, "", false);
    }
    // Writes (sync, approve/reject) need the admin token.
    if !admin && (sync || (path != "/mcp" && req.method != "GET")) {
        return reply(403, "", false);
    }
    if sync {
        let body = match req.body(MAX_SYNC_BODY) {
            Ok(b) => b,
            Err(r) => return r,
        };
        let (code, out) = pollster::block_on(hoard_core::sync::handle(
            svc,
            &req.method,
            path,
            query,
            &body,
        ));
        return reply(code, out, true);
    }
    match (path, req.method.as_str()) {
        ("/mcp", "POST") => mcp(sh, svc, req),
        (_, "GET") if path != "/mcp" => {
            let (code, body) = pollster::block_on(hoard_core::api::handle(svc, path, query));
            reply(code, body, true)
        }
        (_, "POST") if path != "/mcp" => {
            let (code, body) = pollster::block_on(hoard_core::api::post(svc, path));
            reply(code, body, true)
        }
        _ => reply(405, "", false),
    }
}

/// One JSON-RPC message in, one JSON response (or 202 for notifications) out.
fn mcp(sh: &Shared, svc: &Services, req: &mut Req) -> Resp {
    let body = match req.body(MAX_BODY) {
        Ok(b) => b,
        Err(r) => return r,
    };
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
        Some(id) => r.with_header("Mcp-Session-Id", id),
        None => r,
    }
}

impl Req<'_> {
    /// The UTF-8 body, at most `max` bytes: a longer declared length is a 413 before anything
    /// is read; only the declared bytes are read, by the request's deadline.
    fn body(&mut self, max: usize) -> Result<String, Resp> {
        if self.len > max as u64 {
            return Err(reply(413, "", false));
        }
        let len = self.len as usize;
        let expect = header(self, "Expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue"));
        if expect && len > self.early.len() {
            let _ = self.stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
        let mut body = std::mem::take(&mut self.early);
        body.truncate(len);
        let mut have = body.len();
        body.resize(len, 0);
        while have < len {
            match read_by(self.stream, self.deadline, &mut body[have..]) {
                Ok(0) => return Err(reply(400, "", false)),
                Ok(k) => have += k,
                Err(_) => return Err(reply(408, "", false)),
            }
        }
        String::from_utf8(body).map_err(|_| reply(400, "", false))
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

#[cfg(all(test, windows))]
mod tests {
    use std::path::Path;

    #[test]
    fn home_outside_the_profile_is_flagged() {
        let p = Path::new(r"C:\Users\ann");
        assert!(!super::outside(Path::new(r"c:\users\ANN\.hoard"), p));
        assert!(super::outside(Path::new(r"C:\Users\anna\.hoard"), p));
        assert!(super::outside(Path::new(r"D:\hoard"), p));
    }
}
