//! Pushed sources (plan 4.3–4.5). On a remote: the `/sync/*` store, and `read`/`propose` for
//! sources whose root is on another machine (rows with root `""`, read by exact
//! `(source, path)` key). On the owning machine: what `hoard push` sends and how `hoard pull`
//! replays an approved remote proposal (HTTP lives in `remote.rs`).

use std::collections::HashMap;
use std::path::Path;

use hoard_core::model::{Proposal, Source};
use hoard_core::notes;
use hoard_core::ports::{ProposeParams, Proposed};
use hoard_core::secrets::{is_secret_path, redact};
use hoard_core::sync::{FileHash, PushFile, PushSource, RemoteProposal, SyncStore};

use super::{Services, db};
use crate::{config, git, guard, ingest};

/// Remote side.
impl Services {
    pub(super) fn read_pushed(
        &self,
        source: &str,
        path: &str,
        start: Option<u32>,
        end: Option<u32>,
    ) -> Result<String, String> {
        let missing = || format!("refused {path:?}: no such file in pushed source {source}");
        if is_secret_path(path) {
            return Err(missing());
        }
        let (_, text) = db(self.store.file_content(source, path))?.ok_or_else(missing)?;
        guard::line_range(text, path, start, end)
    }

    /// No git here: the proposal is a row with its content and the hash it was written against.
    pub(super) fn propose_row(&self, src: &Source, p: &ProposeParams) -> Result<Proposed, String> {
        if !src.writable {
            return Err(format!(
                "propose: source {} is not writable (proposals need `hoard add --writable` on the machine that pushes it)",
                src.name
            ));
        }
        // shortcut: no patch applier without git; add one to core if agents need patches on remotes.
        let content = p.content.as_deref().ok_or_else(|| {
            format!(
                "propose: source {} is pushed from another machine; send the whole note as content, not a patch",
                src.name
            )
        })?;
        if let Some(line) = redact(content).1.first() {
            return Err(format!("propose: refused: line {line} looks like a secret"));
        }
        let base = db(self.store.file_content(&src.name, &p.path))?;
        if base.as_ref().is_some_and(|(_, old)| old == content) {
            return Err(format!("propose: no change to {}", p.path));
        }
        let row = Proposal {
            id: git::ulid(),
            source: src.name.clone(),
            path: p.path.clone(),
            reason: p.reason.clone(),
            author: git::author(self.client.borrow().as_deref()),
            status: "open".into(),
            created_at: 0,
        };
        let base_hash = base.as_ref().map(|(h, _)| h.as_str());
        db(self.store.insert_row_proposal(&row, content, base_hash))?;
        Ok(Proposed {
            id: row.id,
            applied: false,
            held: None,
        })
    }

    /// A row proposal against the pushed file's content.
    pub(super) fn row_diff(&self, p: &Proposal) -> Result<String, String> {
        let new = db(self.store.row_proposal_content(&p.id))?.unwrap_or_default();
        let old = db(self.store.file_content(&p.source, &p.path))?
            .map(|(_, t)| t)
            .unwrap_or_default();
        git::diff_texts(&config::hoard_home().join("tmp"), &p.path, &old, &new)
    }
}

/// Sync writes come from whichever process serves `/sync/*`, like proposal rows: the indexer
/// (lock holder) never touches pushed sources, so the two cannot race on the same rows.
impl SyncStore for Services {
    async fn push_source(&self, s: &PushSource) -> Result<(), String> {
        let owned = self.sources.iter().any(|c| c.name == s.name)
            || db(self.store.source_root(&s.name))?.is_some_and(|r| !r.is_empty());
        if owned {
            return Err(format!(
                "source {} belongs to this host; push it under another name",
                s.name
            ));
        }
        db(self.store.upsert_source(&Source {
            name: s.name.clone(),
            root: String::new(),
            kind: s.kind,
            writable: s.writable,
            auto_approve: false,
            push: true,
        }))
        .map(drop)
    }

    async fn pushed_hashes(&self, source: &str) -> Result<HashMap<String, String>, String> {
        db(self.store.file_hashes(source))
    }

    async fn put_files(&self, source: &str, files: &[PushFile]) -> Result<(), String> {
        db(self.store.put_pushed(source, files))?;
        // Vectors never cross hosts: this host embeds with its own model.
        self.prepare_vectors()?;
        self.embed_pending(source).map(drop)
    }

    async fn delete_files(&self, source: &str, paths: &[String]) -> Result<(), String> {
        db(self.store.delete_files(source, paths))
    }

    async fn remote_proposals(&self, status: &str) -> Result<Vec<RemoteProposal>, String> {
        db(self.store.row_proposals(status))
    }

    async fn finish_proposal(&self, id: &str, status: &str) -> Result<bool, String> {
        db(self.store.finish_proposal(id, status))
    }
}

/// Owning machine (client) side.
impl Services {
    /// `push = true` sources: all, or the one named.
    pub fn push_sources(&self, name: Option<&str>) -> Result<Vec<Source>, String> {
        let picked: Vec<Source> = self
            .sources
            .iter()
            .filter(|s| s.push && name.is_none_or(|n| s.name == n))
            .cloned()
            .collect();
        match name {
            Some(n) if picked.is_empty() => Err(format!("no source named {n} with push = true")),
            _ => Ok(picked),
        }
    }

    /// `(path, hash)` of every indexed file of `src`. Secret files are never indexed; they are
    /// dropped here too so no change to the walker can ever push one.
    pub fn push_manifest(&self, src: &Source) -> Result<Vec<FileHash>, String> {
        let mut files: Vec<FileHash> = db(self.store.file_hashes(&src.name))?
            .into_iter()
            .filter(|(p, _)| !is_secret_path(p))
            .map(|(path, hash)| FileHash { path, hash })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// An indexed file as `hoard push` sends it: the redacted text `read` serves, and its rows.
    pub fn push_file(&self, src: &Source, path: &str, hash: &str) -> Result<PushFile, String> {
        if is_secret_path(path) {
            return Err(format!("refused {path:?}: secret file"));
        }
        let (lang, is_test, chunks, refs) = db(self.store.file_parts(&src.name, path))?
            .ok_or_else(|| format!("{}: {path} is not indexed", src.name))?;
        let content = guard::read(&src.root, src.kind, path, None, None, |p| {
            db(self.store.has_file(&src.name, p))
        })?;
        let note = db(self.store.notes(Some(&src.name), Some(path), None))?
            .into_iter()
            .next()
            .map(|h| h.note);
        Ok(PushFile {
            path: path.into(),
            hash: hash.into(),
            lang,
            is_test,
            content,
            chunks,
            symbols: db(self.store.outline(&src.name, path))?,
            refs,
            note,
        })
    }

    /// Replays an approved remote proposal into git here through the local proposal path.
    /// The remote is not trusted with main: by default the proposal becomes a local `open`
    /// one for `hoard review` (`None`: nothing to ack yet); `apply` prints its diff and merges
    /// it at once. `applied`: merged now, or earlier (the default branch has its
    /// `Hoard-Proposal` trailer, so a crash between merge and ack never merges twice).
    /// `conflict`: the file changed since `base_hash` or the merge conflicted; the branch is
    /// kept and the local row is `conflict` for `hoard review`. `rejected`: rejected here.
    pub fn pull_one(
        &self,
        rp: &RemoteProposal,
        apply: bool,
    ) -> Result<Option<&'static str>, String> {
        let src = self
            .sources
            .iter()
            .find(|s| s.name == rp.source && s.push)
            .cloned()
            .ok_or_else(|| format!("no source named {} with push = true", rp.source))?;
        let root = Path::new(&src.root);
        let id =
            git::proposal_id(&rp.id).ok_or_else(|| format!("{:?} is not a proposal id", rp.id))?;
        if git::merged(root, &id)? {
            return Ok(Some("applied"));
        }
        let rel = notes::proposal_path(&rp.path)?;
        let local = db(self.store.proposal(&id))?;
        if let Some(p) = &local {
            if p.source != src.name || p.path != rel {
                return Err(format!(
                    "refused: local proposal {id} is for [{}] {}",
                    p.source, p.path
                ));
            }
            if p.status == "rejected" {
                return Ok(Some("rejected"));
            }
        }
        if git::branch_exists(root, &id) {
            // Same id, other content: never review or merge what the remote did not send.
            if git::branch_file(root, &id, &rel).as_deref() != Some(rp.content.as_str()) {
                return Err(format!(
                    "refused: branch proposal/{id} here holds other content than the remote's"
                ));
            }
        } else if local.is_none() {
            let author = git::author(Some(&rp.author));
            let draft = git::Draft {
                id: &id,
                rel: &rel,
                content: Some(&rp.content),
                patch: None,
                reason: &rp.reason,
                author: &author,
            };
            let manual = Source {
                auto_approve: false,
                ..src.clone()
            };
            git::propose(&manual, &config::hoard_home().join("tmp"), &draft)?;
        }
        if local.is_some() && !apply {
            return Ok(None); // still waiting for `hoard review`
        }
        let conflict = disk_hash(&src, &rel) != rp.base_hash
            || (apply && {
                println!("{}", git::diff(root, &id)?);
                matches!(git::merge(root, &id)?, git::Merged::Conflict(_))
            });
        if apply && !conflict {
            if local.is_some() {
                db(self.store.set_proposal_status(&id, "approved"))?;
            }
            return Ok(Some("applied"));
        }
        let row = Proposal {
            id: id.clone(),
            source: src.name.clone(),
            path: rel,
            reason: rp.reason.clone(),
            author: git::author(Some(&rp.author)),
            status: if conflict { "conflict" } else { "open" }.into(),
            created_at: 0,
        };
        match local {
            None => db(self.store.insert_proposal(&src, &row))?,
            Some(_) => drop(db(self.store.set_proposal_status(&id, "conflict"))?),
        }
        Ok(conflict.then_some("conflict"))
    }
}

/// The index hash of `rel` as on disk now (`None` if missing): same read and redaction as
/// the indexer, so it equals the `base_hash` a remote recorded from the pushed file.
fn disk_hash(src: &Source, rel: &str) -> Option<String> {
    let bytes = std::fs::read(Path::new(&src.root).join(rel)).ok()?;
    let text = ingest::read::text(ingest::lang_in(rel, src.kind), &bytes).ok()?;
    Some(
        blake3::hash(redact(&text).0.as_bytes())
            .to_hex()
            .to_string(),
    )
}
