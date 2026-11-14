//! `/sync/*`: push/pull wire types and handlers over [`SyncStore`], served by every remote
//! (`hoard serve --public` now, the Worker in v1.1). Transport-free: the host checks the admin
//! token, then passes method, path, raw query and body, and sends back `(status, JSON body)`.
//!
//! - `POST /sync/manifest` [`Manifest`] → [`Need`]: paths whose hash differs; paths the client
//!   no longer has are deleted here and listed in `delete`.
//! - `POST /sync/files` [`Files`] → `{stored}`: replaces each file (idempotent on
//!   `(source, path, hash)`); the remote embeds the chunks itself, vectors never cross hosts.
//! - `GET /sync/proposals?status=approved` → `[`[`RemoteProposal`]`]` for pushed sources.
//! - `POST /sync/proposals/<id>/applied` (or `/conflict`, `/rejected` by the owner) →
//!   `{id, status}`; idempotent.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::model::{Chunk, Note, Ref, SourceKind, Symbol};
use crate::secrets::{is_secret_path, redact};

/// A pushed source as the remote knows it: no root, it lives on the pushing machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSource {
    pub name: String,
    pub kind: SourceKind,
    /// Agents may `propose` to it (replayed by `hoard pull` on the owner).
    #[serde(default)]
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHash {
    pub path: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub source: PushSource,
    /// Every indexed file of the source on the client.
    pub files: Vec<FileHash>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Need {
    pub need: Vec<String>,
    pub delete: Vec<String>,
}

/// One indexed file: redacted text plus what the client's indexer derived from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushFile {
    pub path: String,
    pub hash: String,
    pub lang: String,
    pub is_test: bool,
    /// The text `read` serves (extracted for documents), secret lines already `[redacted]`.
    pub content: String,
    pub chunks: Vec<Chunk>,
    pub symbols: Vec<Symbol>,
    pub refs: Vec<Ref>,
    pub note: Option<Note>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Files {
    pub source: PushSource,
    pub files: Vec<PushFile>,
}

/// A proposal for a pushed source, held as a row on the remote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProposal {
    pub id: String,
    pub source: String,
    pub path: String,
    /// Hash of the file the proposal was written against; `None` for a new file.
    pub base_hash: Option<String>,
    pub content: String,
    pub reason: String,
    pub author: String,
}

// cf-adapt(CF2): no Send bound because Workers futures are !Send. Remove: add `+ Send` to the futures (`-> impl Future<Output = ..> + Send`) and use the multi-thread runtime.
/// What a remote's store does for `/sync/*`. Errors starting with `index:` are internal (500).
#[allow(async_fn_in_trait)]
pub trait SyncStore {
    /// Registers (or updates) a pushed source; refuses a name this host owns.
    async fn push_source(&self, s: &PushSource) -> Result<(), String>;
    /// `path -> hash` of the source's files here (empty if unknown).
    async fn pushed_hashes(&self, source: &str) -> Result<HashMap<String, String>, String>;
    /// Replaces these files of a registered source, all or nothing, then embeds new chunks.
    async fn put_files(&self, source: &str, files: &[PushFile]) -> Result<(), String>;
    async fn delete_files(&self, source: &str, paths: &[String]) -> Result<(), String>;
    /// Proposals of pushed sources in `status`, oldest first.
    async fn remote_proposals(&self, status: &str) -> Result<Vec<RemoteProposal>, String>;
    /// Moves an `approved` pushed-source proposal to `status` (`applied`, `conflict` or
    /// `rejected`);
    /// already there counts as done. False if no such proposal.
    async fn finish_proposal(&self, id: &str, status: &str) -> Result<bool, String>;
}

type Reply = Result<serde_json::Value, (u16, String)>;

/// Answers one `/sync/*` request (already authenticated with the admin token).
pub async fn handle(
    s: &impl SyncStore,
    method: &str,
    path: &str,
    query: &str,
    body: &str,
) -> (u16, String) {
    let out = match (method, path) {
        ("POST", "/sync/manifest") => manifest(s, body).await,
        ("POST", "/sync/files") => files(s, body).await,
        ("GET", "/sync/proposals") => {
            let q = crate::api::parse_query(query);
            let status = q
                .iter()
                .find(|(k, _)| k == "status")
                .map_or("approved", |(_, v)| v.as_str());
            match status {
                "open" | "approved" | "rejected" | "applied" | "conflict" => s
                    .remote_proposals(status)
                    .await
                    .map(|ps| json!(ps))
                    .map_err(be),
                _ => Err((400, format!("unknown status {status}"))),
            }
        }
        ("POST", p) => match p
            .strip_prefix("/sync/proposals/")
            .and_then(|r| r.split_once('/'))
        {
            Some((id, status @ ("applied" | "conflict" | "rejected"))) => {
                match s.finish_proposal(id, status).await.map_err(be) {
                    Ok(true) => Ok(json!({ "id": id, "status": status })),
                    Ok(false) => Err((404, format!("no approved proposal {id}"))),
                    Err(e) => Err(e),
                }
            }
            _ => Err((404, "not found".into())),
        },
        _ => Err((404, "not found".into())),
    };
    match out {
        Ok(v) => (200, v.to_string()),
        Err((code, e)) => {
            let e = if code >= 500 {
                "internal error".into()
            } else {
                e
            };
            (code, json!({ "error": e }).to_string())
        }
    }
}

fn be(e: String) -> (u16, String) {
    (if e.starts_with("index:") { 500 } else { 400 }, e)
}

fn parse<T: for<'de> Deserialize<'de>>(body: &str) -> Result<T, (u16, String)> {
    serde_json::from_str(body).map_err(|e| (400, format!("bad body: {e}")))
}

/// Paths are only keys here, but a pushed path must still look like an indexed one, and
/// secret files are refused even if a client sends them.
fn check_path(p: &str) -> Result<(), (u16, String)> {
    let bad = p.is_empty()
        || p.len() > 1024
        || p.starts_with('/')
        || p.contains(['\\', ':'])
        || p.contains(char::is_control)
        || p.split('/').any(|seg| matches!(seg, "" | "." | ".."));
    if bad {
        return Err((400, format!("bad path {p:?}")));
    }
    if is_secret_path(p) {
        return Err((400, format!("refused {p:?}: secret file")));
    }
    Ok(())
}

fn check_source(s: &PushSource) -> Result<(), (u16, String)> {
    let n = &s.name;
    if n.is_empty() || n.len() > 64 || n.contains(char::is_control) || n.contains(['/', '\\']) {
        return Err((400, format!("bad source name {n:?}")));
    }
    Ok(())
}

fn scrub(s: &mut String) {
    *s = redact(s).0;
}

fn scrub_json(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::String(s) => scrub(s),
        serde_json::Value::Array(a) => a.iter_mut().for_each(scrub_json),
        serde_json::Value::Object(o) => o.values_mut().for_each(scrub_json),
        _ => {}
    }
}

async fn manifest(s: &impl SyncStore, body: &str) -> Reply {
    let m: Manifest = parse(body)?;
    check_source(&m.source)?;
    for f in &m.files {
        check_path(&f.path)?;
    }
    s.push_source(&m.source).await.map_err(be)?;
    let known = s.pushed_hashes(&m.source.name).await.map_err(be)?;
    let mut need: Vec<String> = m
        .files
        .iter()
        .filter(|f| known.get(&f.path) != Some(&f.hash))
        .map(|f| f.path.clone())
        .collect();
    need.dedup();
    let sent: HashSet<&str> = m.files.iter().map(|f| f.path.as_str()).collect();
    let mut delete: Vec<String> = known
        .into_keys()
        .filter(|p| !sent.contains(p.as_str()))
        .collect();
    delete.sort();
    s.delete_files(&m.source.name, &delete).await.map_err(be)?;
    Ok(json!(Need { need, delete }))
}

async fn files(s: &impl SyncStore, body: &str) -> Reply {
    let mut f: Files = parse(body)?;
    check_source(&f.source)?;
    for file in &mut f.files {
        check_path(&file.path)?;
        // Redacted by the client already; again here, so no secret value is ever stored.
        scrub(&mut file.content);
        file.chunks.iter_mut().for_each(|c| scrub(&mut c.content));
        for sym in &mut file.symbols {
            scrub(&mut sym.signature);
            sym.doc.iter_mut().for_each(scrub);
        }
        file.refs.iter_mut().for_each(|r| scrub(&mut r.ctx));
        if let Some(n) = &mut file.note {
            scrub(&mut n.title);
            n.tags.iter_mut().chain(&mut n.links).for_each(scrub);
            n.meta.values_mut().for_each(scrub_json);
        }
    }
    s.push_source(&f.source).await.map_err(be)?;
    s.put_files(&f.source.name, &f.files).await.map_err(be)?;
    Ok(json!({ "stored": f.files.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Mem {
        files: RefCell<HashMap<String, String>>,
        props: RefCell<Vec<(RemoteProposal, String)>>,
    }

    impl SyncStore for Mem {
        async fn push_source(&self, s: &PushSource) -> Result<(), String> {
            match s.name.as_str() {
                "owned" => Err("source owned is owned by this host".into()),
                _ => Ok(()),
            }
        }
        async fn pushed_hashes(&self, _: &str) -> Result<HashMap<String, String>, String> {
            Ok(self.files.borrow().clone())
        }
        async fn put_files(&self, _: &str, files: &[PushFile]) -> Result<(), String> {
            for f in files {
                assert!(!f.content.contains("hunter2"), "{}", f.content);
                self.files
                    .borrow_mut()
                    .insert(f.path.clone(), f.hash.clone());
            }
            Ok(())
        }
        async fn delete_files(&self, _: &str, paths: &[String]) -> Result<(), String> {
            for p in paths {
                self.files.borrow_mut().remove(p);
            }
            Ok(())
        }
        async fn remote_proposals(&self, status: &str) -> Result<Vec<RemoteProposal>, String> {
            let props = self.props.borrow();
            Ok(props
                .iter()
                .filter(|(_, s)| s == status)
                .map(|(p, _)| p.clone())
                .collect())
        }
        async fn finish_proposal(&self, id: &str, status: &str) -> Result<bool, String> {
            let mut props = self.props.borrow_mut();
            let Some((_, s)) = props.iter_mut().find(|(p, _)| p.id == id) else {
                return Ok(false);
            };
            if s != "approved" && s != status {
                return Ok(false);
            }
            *s = status.into();
            Ok(true)
        }
    }

    fn call(
        m: &Mem,
        method: &str,
        path: &str,
        body: serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let (q, path) = match path.split_once('?') {
            Some((p, q)) => (q, p),
            None => ("", path),
        };
        let (code, out) = pollster::block_on(handle(m, method, path, q, &body.to_string()));
        (code, serde_json::from_str(&out).unwrap())
    }

    fn file(path: &str, hash: &str, content: &str) -> serde_json::Value {
        json!({ "path": path, "hash": hash, "lang": "markdown", "is_test": false,
                "content": content, "chunks": [], "symbols": [], "refs": [], "note": null })
    }

    #[test]
    fn manifest_files_and_delete_round_trip() {
        let m = Mem::default();
        let src = json!({ "name": "kb", "kind": "knowledge" });
        let man = |files: serde_json::Value| {
            call(
                &m,
                "POST",
                "/sync/manifest",
                json!({ "source": src, "files": files }),
            )
        };
        let (code, need) =
            man(json!([{ "path": "a.md", "hash": "1" }, { "path": "b.md", "hash": "2" }]));
        assert_eq!((code, &need["need"]), (200, &json!(["a.md", "b.md"])));
        let body = json!({ "source": src, "files": [
            file("a.md", "1", "token = hunter2hunter2abc123\nok"), file("b.md", "2", "b") ] });
        assert_eq!(call(&m, "POST", "/sync/files", body).0, 200);
        // Unchanged → nothing needed; b.md gone on the client → deleted here.
        let (_, need) = man(json!([{ "path": "a.md", "hash": "1" }]));
        assert_eq!(need, json!({ "need": [], "delete": ["b.md"] }));
        assert_eq!(m.files.borrow().len(), 1);
    }

    #[test]
    fn bad_paths_secrets_and_owned_names_are_refused() {
        let m = Mem::default();
        for p in [
            "",
            "/abs",
            "../x",
            "a//b",
            "c:/x",
            "a\\b",
            ".env",
            "keys/id_rsa",
        ] {
            let body = json!({ "source": { "name": "kb", "kind": "code" },
                               "files": [{ "path": p, "hash": "1" }] });
            assert_eq!(call(&m, "POST", "/sync/manifest", body).0, 400, "{p}");
        }
        let body = json!({ "source": { "name": "kb", "kind": "code" },
                           "files": [file(".env.local", "1", "x")] });
        assert_eq!(call(&m, "POST", "/sync/files", body).0, 400);
        let body = json!({ "source": { "name": "owned", "kind": "code" }, "files": [] });
        let (code, e) = call(&m, "POST", "/sync/manifest", body);
        assert_eq!(code, 400, "{e}");
        assert_eq!(call(&m, "POST", "/sync/nope", json!({})).0, 404);
    }

    #[test]
    fn proposals_list_and_idempotent_ack() {
        let m = Mem::default();
        let p = RemoteProposal {
            id: "01J".into(),
            source: "kb".into(),
            path: "a.md".into(),
            base_hash: None,
            content: "x".into(),
            reason: "r".into(),
            author: "a".into(),
        };
        m.props.borrow_mut().push((p, "approved".into()));
        let (code, list) = call(&m, "GET", "/sync/proposals?status=approved", json!(null));
        assert_eq!((code, list[0]["id"].as_str()), (200, Some("01J")));
        assert_eq!(
            call(&m, "GET", "/sync/proposals?status=x", json!(null)).0,
            400
        );
        for _ in 0..2 {
            let (code, v) = call(&m, "POST", "/sync/proposals/01J/applied", json!(null));
            assert_eq!((code, v["status"].as_str()), (200, Some("applied")));
        }
        assert_eq!(
            call(&m, "POST", "/sync/proposals/01J/conflict", json!(null)).0,
            404
        );
        assert_eq!(
            call(&m, "POST", "/sync/proposals/02X/applied", json!(null)).0,
            404
        );
    }
}
