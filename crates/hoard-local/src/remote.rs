//! `hoard push` / `hoard pull`: the client of a remote's `/sync/*` (`hoard serve --public`, or
//! the v1.1 Worker) with the remote's admin token. Wire format: `hoard_core::sync`.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use hoard_core::model::Source;
use hoard_core::sync::{Files, Manifest, Need, PushFile, PushSource, RemoteProposal};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::compose::Services;
use crate::config::{self, Config};
use crate::indexer;

// cf-adapt(CF5): small sync batches because of D1 per-request query limits and Workers Free CPU. Remove: raise the default or make the batch size a server-announced value.
const BATCH_FILES: usize = 50;
/// JSON bytes per `/sync/files` request; a single bigger file still goes alone.
const BATCH_BYTES: usize = 8 << 20;

struct Client {
    url: String,
    auth: String,
    batch: usize,
    agent: ureq::Agent,
}

impl Client {
    fn new(cfg: &Config) -> Result<Self, String> {
        let r = cfg
            .remote
            .as_ref()
            .ok_or("no [remote] in config.toml (url, token_file)")?;
        let url = r.url.trim_end_matches('/').to_string();
        // The admin token and pushed text never travel in clear, except to a local proxy.
        if !crate::embed::key_safe(&url) {
            return Err(format!(
                "[remote] url must be https (or a loopback host), got {url}"
            ));
        }
        let mut agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(600)))
            .http_status_as_error(false);
        if let Some(f) = &r.ca_file {
            agent = agent.tls_config(ca_tls(&config::expand(f))?);
        }
        let agent = agent.build().into();
        Ok(Self {
            url,
            auth: format!("Bearer {}", config::read_token(&r.token_file)?),
            batch: r.batch_files.unwrap_or(BATCH_FILES).max(1),
            agent,
        })
    }

    fn get<R: DeserializeOwned>(&self, path: &str) -> Result<R, String> {
        let r = self
            .agent
            .get(format!("{}{path}", self.url))
            .header("Authorization", &self.auth)
            .call();
        finish(path, r)
    }

    fn post<R: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<R, String> {
        let r = self
            .agent
            .post(format!("{}{path}", self.url))
            .header("Authorization", &self.auth)
            .send_json(body);
        finish(path, r)
    }
}

/// TLS that trusts only the certificates in the PEM file `[remote] ca_file`.
fn ca_tls(path: &std::path::Path) -> Result<ureq::tls::TlsConfig, String> {
    use ureq::tls::{PemItem, RootCerts, TlsConfig};
    let pem = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let certs: Vec<_> = ureq::tls::parse_pem(&pem)
        .filter_map(|i| match i {
            Ok(PemItem::Certificate(c)) => Some(c),
            _ => None,
        })
        .collect();
    if certs.is_empty() {
        return Err(format!("{}: no PEM certificate", path.display()));
    }
    Ok(TlsConfig::builder()
        .root_certs(RootCerts::new_with_certs(&certs))
        .build())
}

/// The JSON reply, or the remote's `error` with the status. ureq errors never carry headers,
/// so the token stays out of messages.
fn finish<R: DeserializeOwned>(
    path: &str,
    r: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<R, String> {
    let mut r = r.map_err(|e| format!("remote {path}: {e}"))?;
    let status = r.status().as_u16();
    let v: Value = r
        .body_mut()
        .with_config()
        .limit(64 << 20)
        .read_json()
        .unwrap_or(Value::Null);
    if status != 200 {
        let why = v["error"]
            .as_str()
            .map(|e| format!(": {e}"))
            .unwrap_or_default();
        return Err(format!("remote {path}: HTTP {status}{why}"));
    }
    serde_json::from_value(v).map_err(|e| format!("remote {path}: {e}"))
}

/// Sends new and changed files of `push = true` sources (all, or `name`) and deletes on the
/// remote what is gone here. Indexes first when this process can take the indexer lock;
/// otherwise the running indexer keeps the index current.
pub fn push(svc: &mut Services, cfg: &Config, name: Option<&str>) -> Result<(), String> {
    let client = Client::new(cfg)?;
    let sources = svc.push_sources(name)?;
    if sources.is_empty() {
        println!("no sources with push = true (`hoard add --push`)");
        return Ok(());
    }
    if let Some(_lock) = indexer::try_lock()? {
        for s in &sources {
            for r in svc.index(Some(&s.name))? {
                r?;
            }
        }
    }
    for src in &sources {
        push_one(&client, svc, src)?;
    }
    Ok(())
}

fn push_one(c: &Client, svc: &Services, src: &Source) -> Result<(), String> {
    let source = PushSource {
        name: src.name.clone(),
        kind: src.kind,
        writable: src.writable,
    };
    let files = svc.push_manifest(src)?;
    let hashes: HashMap<&str, &str> = files
        .iter()
        .map(|f| (f.path.as_str(), f.hash.as_str()))
        .collect();
    let need: Need = c.post(
        "/sync/manifest",
        &Manifest {
            source: source.clone(),
            files: files.clone(),
        },
    )?;
    let send = |batch: Vec<PushFile>| -> Result<(), String> {
        let _: Value = c.post(
            "/sync/files",
            &Files {
                source: source.clone(),
                files: batch,
            },
        )?;
        Ok(())
    };
    let (mut batch, mut bytes, mut sent) = (Vec::new(), 0, 0);
    for path in &need.need {
        // Only files of our own manifest: a remote cannot ask for anything else.
        let Some(hash) = hashes.get(path.as_str()) else {
            continue;
        };
        let f = match svc.push_file(src, path, hash) {
            Ok(f) => f,
            // Changed or gone since indexed: the next index + push sends it.
            Err(e) => {
                eprintln!("skip: {e}");
                continue;
            }
        };
        let n = serde_json::to_string(&f).map_or(0, |s| s.len());
        if !batch.is_empty() && (batch.len() >= c.batch || bytes + n > BATCH_BYTES) {
            send(std::mem::take(&mut batch))?;
            bytes = 0;
        }
        batch.push(f);
        bytes += n;
        sent += 1;
    }
    if !batch.is_empty() {
        send(batch)?;
    }
    println!("{}: sent {sent}, deleted {}", src.name, need.delete.len());
    Ok(())
}

/// Turns approved remote proposals into local ones for `hoard review` (or, with `apply`, shows
/// and merges them), acks each once decided here (`applied`, `conflict` or `rejected`), then
/// pushes the sources that changed so the remote serves the merged notes.
pub fn pull(svc: &mut Services, cfg: &Config, apply: bool) -> Result<(), String> {
    let client = Client::new(cfg)?;
    let list: Vec<RemoteProposal> = client.get("/sync/proposals?status=approved")?;
    if list.is_empty() {
        println!("no approved proposals");
    }
    let (mut changed, mut failed) = (BTreeSet::new(), 0);
    for rp in &list {
        // Ok only for a valid ULID id and a normalised .md path, so both are safe to print.
        match svc.pull_one(rp, apply) {
            Ok(None) => println!(
                "{} held for review: [{}] {} (hoard review show {})",
                rp.id, rp.source, rp.path, rp.id
            ),
            Ok(Some(status)) => {
                let _: Value =
                    client.post(&format!("/sync/proposals/{}/{status}", rp.id), &Value::Null)?;
                println!("{} {status}: [{}] {}", rp.id, rp.source, rp.path);
                if status == "applied" {
                    changed.insert(rp.source.clone());
                }
            }
            Err(e) => {
                eprintln!("error: {:?}: {e}", rp.id);
                failed += 1;
            }
        }
    }
    for name in &changed {
        push(svc, cfg, Some(name))?;
    }
    match failed {
        0 => Ok(()),
        n => Err(format!("{n} proposal(s) not applied; see above")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ca_file_must_hold_a_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("ca.pem");
        std::fs::write(&f, "not a pem").unwrap();
        assert!(
            super::ca_tls(&f)
                .unwrap_err()
                .contains("no PEM certificate")
        );
        assert!(super::ca_tls(&dir.path().join("missing.pem")).is_err());
    }
}
