//! JSON API over `Backend`, transport-free: the host passes the path (and raw query string)
//! after auth, and sends back `(status, JSON body)`. `GET /api/*` reads; `POST` is only the
//! human's approve/reject of a proposal (the web UI).

use serde_json::{Value, json};

use crate::mcp::{DEFAULT_LIMIT, MAX_LIMIT, MAX_QUERY_BYTES};
use crate::model::Proposal;
use crate::notes;
use crate::ports::{Backend, SearchParams};

type Reply = Result<Value, (u16, String)>;

/// Answers `GET <path>?<query>`; `path` starts with `/api/`.
pub async fn handle(b: &impl Backend, path: &str, query: &str) -> (u16, String) {
    let q = parse_query(query);
    let get = |k: &str| q.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let out = match path {
        "/api/search" => search(b, get("q"), get("k"), get("source"), get("expand")).await,
        "/api/file" => file(b, get("source"), get("path"), get("start"), get("end")).await,
        "/api/note" => note(b, get("source"), get("path"), get("title")).await,
        "/api/sources" => sources(b).await,
        "/api/proposals" => b
            .proposals()
            .await
            .map(|ps| Value::Array(ps.iter().map(proposal).collect()))
            .map_err(be),
        p => match p.strip_prefix("/api/proposals/") {
            Some(id) => b.proposal_diff(id).await.map(|(p, diff)| {
                let mut v = proposal(&p);
                v["diff"] = diff.into();
                v
            }),
            None => Err("not found".into()),
        }
        .map_err(be),
    };
    finish(b, out).await
}

/// Answers `POST /api/proposals/<id>/approve` or `/reject`.
pub async fn post(b: &impl Backend, path: &str) -> (u16, String) {
    let route = path
        .strip_prefix("/api/proposals/")
        .and_then(|r| r.rsplit_once('/'));
    let out = match route {
        Some((id, "approve")) => b
            .approve(id)
            .await
            .map(|m| json!({ "id": id, "status": "approved", "message": m })),
        Some((id, "reject")) => b
            .reject(id)
            .await
            .map(|()| json!({ "id": id, "status": "rejected" })),
        _ => Err("not found".into()),
    }
    .map_err(be);
    finish(b, out).await
}

async fn finish(b: &impl Backend, out: Reply) -> (u16, String) {
    let out = match out {
        Ok(v) => (200, v),
        Err((code, e)) => (code, json!({ "error": scrub(b, code, e).await })),
    };
    (out.0, out.1.to_string())
}

/// Backend errors become 4xx with their message; store failures become a bare 500.
fn status(e: &str) -> u16 {
    if e.starts_with("index:") {
        500
    } else if e.starts_with("conflict:") || e.contains(" is already ") || e.contains("meanwhile") {
        409
    } else if e == "not found" || e.starts_with("no ") || e.contains("not indexed") {
        404
    } else {
        400
    }
}

/// Never leak internals: 500s say nothing, and source roots become `[name]`.
async fn scrub(b: &impl Backend, code: u16, mut e: String) -> String {
    if code >= 500 {
        return "internal error".into();
    }
    for s in b.sources().await.unwrap_or_default() {
        if !s.root.is_empty() {
            e = e.replace(&s.root, &format!("[{}]", s.name));
        }
    }
    e
}

fn bad(e: impl Into<String>) -> (u16, String) {
    (400, e.into())
}

/// The backend's error, mapped to a status.
fn be(e: String) -> (u16, String) {
    (status(&e), e)
}

fn num<T: std::str::FromStr>(name: &str, v: Option<&str>) -> Result<Option<T>, (u16, String)> {
    v.filter(|v| !v.is_empty())
        .map(|v| v.parse().map_err(|_| bad(format!("{name}: not a number"))))
        .transpose()
}

async fn search(
    b: &impl Backend,
    q: Option<&str>,
    k: Option<&str>,
    source: Option<&str>,
    expand: Option<&str>,
) -> Reply {
    let q = q
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .ok_or(bad("q is empty"))?;
    if q.len() > MAX_QUERY_BYTES {
        return Err(bad(format!("q is over {MAX_QUERY_BYTES} bytes")));
    }
    let p = SearchParams {
        query: q.into(),
        sources: source
            .filter(|s| !s.is_empty())
            .map(String::from)
            .into_iter()
            .collect(),
        kind: None,
        include_tests: false,
        limit: num::<u64>("k", k)?
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, MAX_LIMIT) as usize,
        expand: matches!(expand, Some("1" | "true")),
    };
    let files = b.search(&p).await.map_err(be)?;
    Ok(json!({ "files": files }))
}

async fn file(
    b: &impl Backend,
    source: Option<&str>,
    path: Option<&str>,
    start: Option<&str>,
    end: Option<&str>,
) -> Reply {
    let (Some(source), Some(path)) = (source, path) else {
        return Err(bad("pass source and path"));
    };
    let (start, end) = (num("start", start)?, num("end", end)?);
    let text = b.read(source, path, start, end).await.map_err(be)?;
    Ok(json!({ "source": source, "path": path, "text": text }))
}

async fn note(
    b: &impl Backend,
    source: Option<&str>,
    path: Option<&str>,
    title: Option<&str>,
) -> Reply {
    let source = source.filter(|s| !s.is_empty());
    let path = path.filter(|p| !p.is_empty()).map(|p| p.replace('\\', "/"));
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    if path.is_none() && title.is_none() {
        return Err(bad("pass path or title"));
    }
    let title = if path.is_some() { None } else { title };
    let mut hits = b.notes(source, path.as_deref(), title).await.map_err(be)?;
    let h = match hits.len() {
        0 => return Err((404, "no indexed note".into())),
        1 => hits.remove(0),
        _ => {
            let list: Vec<String> = hits
                .iter()
                .map(|h| format!("[{}] {}", h.source, h.path))
                .collect();
            return Err(bad(format!(
                "several notes; pass source and path: {}",
                list.join(", ")
            )));
        }
    };
    let backlinks = b.backlinks(&h.source, &h.path).await.map_err(be)?;
    let text = b.read(&h.source, &h.path, None, None).await.map_err(be)?;
    let n = &h.note;
    Ok(json!({
        "source": h.source,
        "path": h.path,
        "title": n.title,
        "type": n.kind,
        "tags": n.tags,
        "meta": n.meta,
        "links": n.links,
        "backlinks": backlinks,
        "body": notes::split(&text).1,
    }))
}

async fn sources(b: &impl Backend) -> Reply {
    let srcs = b.sources().await.map_err(be)?;
    Ok(srcs
        .iter()
        .map(|s| {
            let (files, chunks) = s.indexed.unzip();
            json!({
                "name": s.name,
                "kind": s.kind,
                "root": s.root,
                "files": files,
                "chunks": chunks,
                "indexing": s.indexing,
            })
        })
        .collect())
}

fn proposal(p: &Proposal) -> Value {
    json!({
        "id": p.id,
        "source": p.source,
        "path": p.path,
        "reason": p.reason,
        "author": p.author,
        "status": p.status,
        "created_at": p.created_at,
    })
}

/// `a=1&b=x%20y` → pairs; `+` is a space; bad escapes stay as they are.
pub(crate) fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| {
        let h = std::str::from_utf8(b.get(i..i + 2)?).ok()?;
        u8::from_str_radix(h, 16).ok()
    };
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1)) {
            (b'%', Some(c)) => {
                out.push(c);
                i += 3;
                continue;
            }
            (b'+', _) => out.push(b' '),
            (c, _) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings_decode() {
        let q = parse_query("q=a+b%20c&path=..%2Fx&bad=%zz%4&flag");
        let got: Vec<(&str, &str)> = q.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            got,
            [
                ("q", "a b c"),
                ("path", "../x"),
                ("bad", "%zz%4"),
                ("flag", "")
            ]
        );
    }

    #[test]
    fn errors_map_to_status() {
        assert_eq!(status("index: disk I/O error"), 500);
        assert_eq!(status("no source named x"), 404);
        assert_eq!(status("proposal 01X is already approved"), 409);
        assert_eq!(status("refused \"../x\": outside the source"), 400);
    }
}
