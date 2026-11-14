//! Composition root: config + store built once; surfaces get `&Services` and never name `store::`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hoard_core::model::{File, Proposal, Source, SourceKind, Symbol};
use hoard_core::notes;
use hoard_core::ports::{
    Backend, Caps, History, NoteHit, ProposeParams, Proposed, RefHit, SearchParams, SourceInfo,
    SymbolHit,
};
use hoard_core::query;
use hoard_core::rank::{self, Candidate, DEFAULT_TOKEN_BUDGET, FileHits, List};
use hoard_core::secrets::redact;

use crate::embed::{self, Embed};
use crate::store::{Filter, KeywordHit, Store};
use crate::{config, git, guard, indexer, ingest, sources};

mod sync;

/// Candidates fetched per list before fusion.
const CANDIDATES: usize = 50;

pub struct Services {
    sources: Vec<Source>,
    store: Store,
    /// `sources` is the whole registry, so indexed sources missing from it may be dropped.
    prune: bool,
    /// `[embed]`; `None` = keyword only.
    embed_cfg: Option<config::Embed>,
    /// Held while this `Services` indexes (or set by `with_embedder`); otherwise each use
    /// borrows `embed::SHARED`, which loads on first use and drops the model when idle.
    embedder: RefCell<Option<Arc<dyn Embed>>>,
    embed_warned: Cell<bool>,
    batch: usize,
    /// The background indexer thread (`try_become_indexer`), which owns `index.lock`; the
    /// flag is set when its initial index has finished; the list names the sources it has
    /// finished so far.
    #[allow(clippy::type_complexity)]
    indexer: RefCell<Option<(JoinHandle<()>, Arc<AtomicBool>, Arc<Mutex<Vec<String>>>)>>,
    /// MCP `clientInfo.name`: the git author of this session's proposals.
    client: RefCell<Option<String>>,
    /// (source, path, byte hash) of documents whose extraction failed: not retried while unchanged.
    failed: HashSet<(String, String, String)>,
}

/// What one `index` run did to one source.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexReport {
    pub source: String,
    /// Files the walker returned.
    pub scanned: usize,
    /// New or changed content, re-chunked.
    pub changed: usize,
    /// In the index but gone from disk (or now ignored).
    pub deleted: usize,
    /// Returned by the walker but unreadable at index time.
    pub skipped: usize,
    /// Chunks given a vector this run.
    pub embedded: usize,
    pub elapsed: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOpts {
    /// Restrict to these sources; empty searches all.
    pub sources: Vec<String>,
    /// `None` searches code and knowledge.
    pub kind: Option<SourceKind>,
    pub include_tests: bool,
    /// Add neighbour and header chunks of each hit.
    pub expand: bool,
    pub mode: Mode,
}

/// Which candidate lists `search` fuses (`hoard eval --mode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// Keyword + symbol.
    Bm25,
    Vector,
    #[default]
    Hybrid,
}

fn db<T>(r: rusqlite::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("index: {e}"))
}

impl Services {
    /// Sources from `$HOARD_HOME/config.toml`, index at `$HOARD_HOME/hoard.db`.
    /// A missing config.toml loads as empty; it must not prune (wipe) the index.
    pub fn local() -> Result<Self, String> {
        let path = config::hoard_home().join("config.toml");
        let cfg = config::Config::load(&path)?;
        let embed = cfg.embed_in_effect();
        let mut svc =
            Self::open(cfg.sources, &Store::default_path())?.with_embed_config(Some(embed));
        svc.prune = path.exists();
        Ok(svc)
    }

    pub fn open(sources: Vec<Source>, db_path: &Path) -> Result<Self, String> {
        Ok(Self {
            sources,
            store: db(Store::open(db_path))?,
            prune: true,
            embed_cfg: None,
            embedder: RefCell::new(None),
            embed_warned: Cell::new(false),
            batch: embed::DEFAULT_BATCH,
            indexer: RefCell::new(None),
            client: RefCell::new(None),
            failed: HashSet::new(),
        })
    }

    /// Embeds with the `[embed]` provider (built lazily); `None` or `none` = keyword only.
    pub fn with_embed_config(mut self, cfg: Option<config::Embed>) -> Self {
        self.batch = cfg
            .as_ref()
            .and_then(|c| c.batch)
            .unwrap_or(embed::DEFAULT_BATCH)
            .clamp(1, 128);
        self.embed_cfg = cfg;
        self
    }

    /// Embeds with `e` (tests use a fake).
    pub fn with_embedder(self, e: Box<dyn Embed>) -> Self {
        *self.embedder.borrow_mut() = Some(Arc::from(e));
        self
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// Whether `cfg` has other sources or `[embed]` (in effect) than this was built from.
    pub fn differs_from(&self, cfg: &config::Config) -> bool {
        self.sources != cfg.sources || self.embed_cfg.as_ref() != Some(&cfg.embed_in_effect())
    }

    /// `(files, chunks)` indexed for the source; `None` if never indexed.
    pub fn counts(&self, source: &str) -> Result<Option<(i64, i64)>, String> {
        db(self.store.counts(source))
    }

    /// Drops the source and everything indexed under it.
    pub fn forget(&self, source: &str) -> Result<(), String> {
        db(self.store.remove_source(source))
    }

    /// Incrementally indexes one source, or all when `name` is `None`; one result per source,
    /// so a failing source does not stop the others. First drops indexed sources that are no
    /// longer configured (e.g. removed from config.toml by hand), unless config.toml is missing.
    pub fn index(
        &mut self,
        name: Option<&str>,
    ) -> Result<Vec<Result<IndexReport, String>>, String> {
        self.index_each(name, |_| {})
    }

    /// [`Self::index`], calling `finished` with each source name once it is done.
    fn index_each(
        &mut self,
        name: Option<&str>,
        mut finished: impl FnMut(&str),
    ) -> Result<Vec<Result<IndexReport, String>>, String> {
        let picked: Vec<Source> = match name {
            None => self.sources.clone(),
            Some(n) => vec![
                self.sources
                    .iter()
                    .find(|s| s.name == n)
                    .cloned()
                    .ok_or_else(|| format!("no source named {n}"))?,
            ],
        };
        for stale in db(self.store.source_names())? {
            if self.prune && !self.sources.iter().any(|s| s.name == stale) {
                db(self.store.remove_source(&stale))?;
                eprintln!("prune: {stale} (not in config)");
            }
        }
        self.prepare_vectors()?;
        Ok(picked
            .iter()
            .map(|s| {
                let r = self.index_source(s);
                finished(&s.name);
                r
            })
            .collect())
    }

    /// Brings `rels` (`/`-separated files or dirs under the root of `source`) in line with
    /// disk, as `index` does for the whole source: the watcher's per-path update.
    pub fn refresh(&mut self, source: &str, rels: &[String]) -> Result<IndexReport, String> {
        let src = self.known(source)?;
        self.index_under(&src, rels)
    }

    /// For long-running surfaces, called on every request: if `index.lock` is free, this
    /// process becomes the indexer and, in a background thread with its own connection,
    /// indexes all sources and then watches them until it exits.
    pub fn try_become_indexer(&self) {
        let mut slot = self.indexer.borrow_mut();
        // A thread that ended (e.g. config broken at start) released the lock: retry.
        if slot.as_ref().is_some_and(|(t, _, _)| !t.is_finished()) {
            return;
        }
        let lock = match indexer::try_lock() {
            Ok(Some(lock)) => lock,
            Ok(None) => return,
            Err(e) => return eprintln!("indexer: {e}"),
        };
        eprintln!("indexer: holding lock");
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        // Sources an earlier run already indexed count as finished: an empty one (kb) is
        // simply empty, not pending, so `search` does not report it as partial.
        let before: Vec<String> = self
            .sources
            .iter()
            .filter(|s| self.counts(&s.name).is_ok_and(|c| c.is_some()))
            .map(|s| s.name.clone())
            .collect();
        let finished = Arc::new(Mutex::new(before));
        let list = finished.clone();
        let thread = std::thread::spawn(move || {
            // Owned here, so the lock is released whenever this thread ends.
            let _lock = lock;
            let mut svc = match Services::local() {
                Ok(svc) => svc,
                Err(e) => return eprintln!("indexer: {e}"),
            };
            let results = svc.index_each(None, |name| {
                list.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(name.into());
            });
            flag.store(true, Ordering::Relaxed);
            for r in results.into_iter().flatten() {
                match r {
                    Ok(r) => eprintln!(
                        "index: {}: changed {}, deleted {}, embedded {}",
                        r.source, r.changed, r.deleted, r.embedded
                    ),
                    Err(e) => eprintln!("index: {e}"),
                }
            }
            if let Err(e) = indexer::watch(&mut svc, &[]) {
                eprintln!("indexer: {e}");
            }
        });
        *slot = Some((thread, done, finished));
    }

    fn index_source(&mut self, src: &Source) -> Result<IndexReport, String> {
        self.index_under(src, &[String::new()])
    }

    /// `rels` are files or dirs under the root; `""` is the whole source.
    fn index_under(&mut self, src: &Source, rels: &[String]) -> Result<IndexReport, String> {
        let t0 = Instant::now();
        let root = Path::new(&src.root);
        // A missing root must not look like "every file deleted".
        if !root.is_dir() {
            return Err(format!("{}: {} is not a directory", src.name, src.root));
        }
        db(self.store.upsert_source(src))?;
        let mut all_known = db(self.store.file_hashes(&src.name))?;
        let (mut scanned, mut changed, mut deleted, mut skipped) = (0, 0, 0, 0);
        for rel in rels {
            let mut known: HashMap<String, String> = all_known
                .extract_if(|p, _| {
                    rel.is_empty()
                        || p == rel
                        || p.strip_prefix(rel.as_str())
                            .is_some_and(|r| r.starts_with('/'))
                })
                .collect();
            let paths = sources::walk_under(root, rel, src.kind);
            for path in &paths {
                let Ok(bytes) = std::fs::read(root.join(path)) else {
                    skipped += 1;
                    continue;
                };
                // Documents hash their bytes, so an unchanged file is not re-extracted.
                let lang = ingest::lang_in(path, src.kind);
                let doc_hash = ingest::read::is_document(lang)
                    .then(|| blake3::hash(&bytes).to_hex().to_string());
                if doc_hash.is_some() && known.get(path) == doc_hash.as_ref() {
                    known.remove(path);
                    continue;
                }
                let failed_key = doc_hash
                    .clone()
                    .map(|h| (src.name.clone(), path.clone(), h));
                if failed_key.as_ref().is_some_and(|k| self.failed.contains(k)) {
                    skipped += 1;
                    continue;
                }
                let text = match ingest::read::text(lang, &bytes) {
                    Ok(t) => t,
                    Err(why) => {
                        eprintln!("skip ({why}): {path}");
                        skipped += 1;
                        self.failed.extend(failed_key);
                        // Not a passing read error: drop the old version from the index.
                        if known.remove(path).is_some() {
                            db(self.store.delete_file(&src.name, path))?;
                            deleted += 1;
                        }
                        continue;
                    }
                };
                // Other files are redacted before hashing, so what is checked is what is stored.
                let (text, redacted) = redact(&text);
                let hash =
                    doc_hash.unwrap_or_else(|| blake3::hash(text.as_bytes()).to_hex().to_string());
                if known.remove(path).as_ref() == Some(&hash) {
                    continue;
                }
                for line in redacted {
                    eprintln!("redact (secret): {path}:{line}");
                }
                let file = File {
                    source: src.name.clone(),
                    path: path.clone(),
                    lang: lang.unwrap_or("text").to_string(),
                    hash,
                    is_test: ingest::is_test_path(path),
                };
                // shortcut: chunker and tag queries each parse the file; share the tree if indexing gets slow.
                let (defs, refs) = ingest::symbols::extract(path, &text);
                let note = (file.lang == "markdown").then(|| {
                    let (n, warning) = notes::parse(path, &text);
                    if let Some(w) = warning {
                        eprintln!("note: {path}: {w}");
                    }
                    n
                });
                db(self.store.replace_file_with(
                    &file,
                    &ingest::chunk_text(lang, &text),
                    &defs,
                    &refs,
                    note.as_ref(),
                ))?;
                changed += 1;
            }
            // Left in `known`: gone from the walk, or walked but unreadable (keep those indexed).
            let gone: Vec<String> = known.into_keys().filter(|p| !paths.contains(p)).collect();
            for path in &gone {
                db(self.store.delete_file(&src.name, path))?;
            }
            scanned += paths.len();
            deleted += gone.len();
        }
        if changed + deleted > 0 {
            self.warn_default_tones(&src.name)?;
        }
        let embedded = self.embed_pending(&src.name)?;
        Ok(IndexReport {
            source: src.name.clone(),
            scanned,
            changed,
            deleted,
            skipped,
            embedded,
            elapsed: t0.elapsed(),
        })
    }

    /// Keyword, exact-symbol and vector candidates (per `opts.mode`), fused and boosted,
    /// grouped by file within the default token budget.
    pub fn search(
        &self,
        q: &str,
        opts: &SearchOpts,
        limit: usize,
    ) -> Result<Vec<FileHits>, String> {
        let analyzed = query::analyze(q);
        let filter = Filter {
            sources: opts.sources.clone(),
            kind: opts.kind,
        };
        let (mut keyword, mut symbol, mut vector) = (Vec::new(), Vec::new(), Vec::new());
        if opts.mode != Mode::Vector {
            keyword = db(self
                .store
                .keyword_candidates(&analyzed.fts_terms, &filter, CANDIDATES))?;
            for id in &analyzed.symbols {
                symbol.extend(db(self.store.symbol_candidates(id, &filter, CANDIDATES))?);
            }
        }
        if opts.mode != Mode::Bm25 {
            vector = self.vector_hits(q, &filter)?;
        }
        let mut by_id: HashMap<i64, Candidate> = HashMap::new();
        for (list, hits) in [
            (List::Keyword, keyword),
            (List::Symbol, symbol),
            (List::Vector, vector),
        ] {
            let mut rank = 0;
            for h in hits {
                let c = by_id.entry(h.chunk_id).or_insert_with(|| candidate(&h));
                // A chunk found by two identifiers keeps its first (best) symbol rank.
                if c.ranks.iter().all(|&(l, _)| l != list) {
                    rank += 1;
                    c.ranks.push((list, rank));
                }
            }
        }
        let scored = rank::score(by_id.into_values().collect(), &analyzed, opts.include_tests);
        if !opts.expand {
            return Ok(rank::shape(&scored, limit, DEFAULT_TOKEN_BUDGET));
        }
        let top = &scored[..limit.min(scored.len())];
        let ids: Vec<i64> = top.iter().map(|s| s.candidate.id).collect();
        let context = db(self.store.context_chunks(&ids))?;
        Ok(rank::shape_with_context(
            &scored,
            limit,
            context.iter().map(candidate).collect(),
            DEFAULT_TOKEN_BUDGET,
        ))
    }
}

impl Services {
    /// A configured source, else one pushed to this host (root `""`, see `compose::sync`).
    fn known(&self, source: &str) -> Result<Source, String> {
        if let Some(s) = self.sources.iter().find(|s| s.name == source) {
            return Ok(s.clone());
        }
        db(self.store.pushed_sources())?
            .into_iter()
            .find(|s| s.name == source)
            .ok_or_else(|| format!("no source named {source}"))
    }

    /// `notes::prompts` honours only the first `default: true` tone of a source.
    fn warn_default_tones(&self, source: &str) -> Result<(), String> {
        let defaults: Vec<String> = db(self.store.prompt_notes())?
            .into_iter()
            .filter(|h| h.source == source && h.note.kind == "tone")
            .filter(|h| h.note.meta.get("default") == Some(&true.into()))
            .map(|h| h.path)
            .collect();
        if defaults.len() > 1 {
            eprintln!(
                "warn: {source}: several default tones ({}); using {}",
                defaults.join(", "),
                defaults[0]
            );
        }
        Ok(())
    }
}

impl Backend for Services {
    async fn search(&self, p: &SearchParams) -> Result<Vec<FileHits>, String> {
        let opts = SearchOpts {
            sources: p.sources.clone(),
            kind: p.kind,
            include_tests: p.include_tests,
            expand: p.expand,
            mode: Mode::Hybrid,
        };
        Services::search(self, &p.query, &opts, p.limit)
    }

    async fn read(
        &self,
        source: &str,
        path: &str,
        start: Option<u32>,
        end: Option<u32>,
    ) -> Result<String, String> {
        let src = self.known(source)?;
        if src.root.is_empty() {
            return self.read_pushed(source, path, start, end);
        }
        guard::read(&src.root, src.kind, path, start, end, |p| {
            db(self.store.has_file(source, p))
        })
    }

    async fn sources(&self) -> Result<Vec<SourceInfo>, String> {
        let pushed = db(self.store.pushed_sources())?;
        self.sources
            .iter()
            .chain(&pushed)
            .map(|s| {
                Ok(SourceInfo {
                    name: s.name.clone(),
                    kind: s.kind,
                    root: s.root.clone(),
                    indexed: self.counts(&s.name)?,
                    indexing: self
                        .indexer
                        .borrow()
                        .as_ref()
                        .is_some_and(|(t, done, list)| {
                            // Pushed sources (root '') are never indexed here.
                            !s.root.is_empty()
                                && !t.is_finished()
                                && !done.load(Ordering::Relaxed)
                                && !list
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .contains(&s.name)
                        }),
                })
            })
            .collect()
    }

    async fn symbol(
        &self,
        name: &str,
        source: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SymbolHit>, String> {
        db(self.store.symbols_by_name(name, source, limit))
    }

    async fn references(
        &self,
        name: &str,
        source: Option<&str>,
        include_tests: bool,
        limit: usize,
    ) -> Result<(Vec<RefHit>, usize), String> {
        db(self.store.references(name, source, include_tests, limit))
    }

    async fn outline(&self, source: &str, path: &str) -> Result<Vec<Symbol>, String> {
        self.known(source)?;
        if !db(self.store.has_file(source, path))? {
            return Err(format!("{source}: {path} is not indexed"));
        }
        db(self.store.outline(source, path))
    }

    async fn repo_map(&self, source: &str, budget_tokens: usize) -> Result<String, String> {
        self.known(source)?;
        let rows = db(self.store.map_rows(source))?;
        Ok(ingest::symbols::repo_map(rows, budget_tokens))
    }

    async fn notes(
        &self,
        source: Option<&str>,
        path: Option<&str>,
        title: Option<&str>,
    ) -> Result<Vec<NoteHit>, String> {
        if let Some(s) = source {
            self.known(s)?;
        }
        db(self.store.notes(source, path, title))
    }

    async fn backlinks(&self, source: &str, path: &str) -> Result<Vec<String>, String> {
        db(self.store.backlinks(source, path))
    }

    async fn prompt_notes(&self) -> Result<Vec<NoteHit>, String> {
        db(self.store.prompt_notes())
    }

    async fn history(
        &self,
        source: &str,
        path: &str,
        lines: Option<(u32, u32)>,
        limit: usize,
    ) -> Result<History, String> {
        let src = self.known(source)?;
        if src.root.is_empty() {
            return Err(format!(
                "history: source {source} is pushed from another machine; no git history here"
            ));
        }
        let (_, rel) = guard::resolve(&src.root, path, |p| db(self.store.has_file(source, p)))?;
        let root = Path::new(&src.root);
        if !git::is_repo(root) {
            return Err(format!("history: source {source} is not a git repository"));
        }
        Ok(History {
            log: git::log(root, &rel, limit)?,
            blame: match lines {
                Some((s, e)) => git::blame(root, &rel, s, e)?,
                None => Vec::new(),
            },
        })
    }

    async fn propose(&self, p: &ProposeParams) -> Result<Proposed, String> {
        let src = self.known(&p.source)?;
        if src.root.is_empty() {
            return self.propose_row(&src, p);
        }
        let id = git::ulid();
        let author = git::author(self.client.borrow().as_deref());
        let draft = git::Draft {
            id: &id,
            rel: &p.path,
            content: p.content.as_deref(),
            patch: p.patch.as_deref(),
            reason: &p.reason,
            author: &author,
        };
        let (status, held) = git::propose(&src, &config::hoard_home().join("tmp"), &draft)?;
        let row = Proposal {
            id: id.clone(),
            source: src.name.clone(),
            path: p.path.clone(),
            reason: p.reason.clone(),
            author,
            status: status.into(),
            created_at: 0,
        };
        db(self.store.insert_proposal(&src, &row))
            .map_err(|e| format!("{e} (git branch proposal/{id} was created)"))?;
        Ok(Proposed {
            id,
            applied: status == "applied",
            held,
        })
    }

    async fn proposals(&self) -> Result<Vec<Proposal>, String> {
        Services::proposals(self)
    }

    async fn proposal_diff(&self, id: &str) -> Result<(Proposal, String), String> {
        Services::proposal_diff(self, id)
    }

    /// The serving process holds (or takes over) the indexer, whose watcher re-indexes it.
    async fn approve(&self, id: &str) -> Result<String, String> {
        let (p, src) = self.merge(id)?;
        if src.root.is_empty() {
            return Ok(pull_hint(&p));
        }
        self.try_become_indexer();
        Ok(format!(
            "approved {}: merged into [{}] {}; the running indexer picks it up",
            p.id, src.name, p.path
        ))
    }

    async fn reject(&self, id: &str) -> Result<(), String> {
        Services::reject(self, id)
    }

    fn set_client(&self, name: &str) {
        *self.client.borrow_mut() = Some(name.to_string());
    }

    fn caps(&self) -> Caps {
        Caps {
            git: git::available(),
            fs: true,
        }
    }
}

/// `hoard review` and the web UI: approve and reject are never MCP tools, so agents cannot pass
/// their own proposals.
impl Services {
    /// Open and conflicting proposals, oldest first.
    pub fn proposals(&self) -> Result<Vec<Proposal>, String> {
        db(self.store.pending_proposals())
    }

    fn proposal(&self, id: &str) -> Result<(Proposal, Source), String> {
        let id = git::proposal_id(id).ok_or_else(|| format!("{id:?} is not a proposal id"))?;
        let p = db(self.store.proposal(&id))?.ok_or_else(|| format!("no proposal {id}"))?;
        let src = self.known(&p.source)?;
        Ok((p, src))
    }

    fn pending(&self, id: &str) -> Result<(Proposal, Source), String> {
        let (p, src) = self.proposal(id)?;
        if !matches!(p.status.as_str(), "open" | "conflict") {
            return Err(format!("proposal {} is already {}", p.id, p.status));
        }
        Ok((p, src))
    }

    /// The proposal row and `git diff <default>...proposal/<id>`.
    pub fn proposal_diff(&self, id: &str) -> Result<(Proposal, String), String> {
        let (p, src) = self.proposal(id)?;
        if src.root.is_empty() {
            return Ok((p.clone(), self.row_diff(&p)?));
        }
        let diff = git::diff(Path::new(&src.root), &p.id)?;
        Ok((p, diff))
    }

    /// Merges the proposal into the default branch, then re-indexes the file here if this
    /// process can become the indexer (else the running indexer's watcher picks it up).
    /// A conflict aborts the merge, keeps the branch and marks it `conflict` (an `Err`).
    pub fn approve(&mut self, id: &str) -> Result<String, String> {
        let (p, src) = self.merge(id)?;
        if src.root.is_empty() {
            return Ok(pull_hint(&p));
        }
        let Some(_lock) = indexer::try_lock()? else {
            return Ok(format!(
                "approved {}: merged into [{}] {}; the running indexer picks it up",
                p.id, src.name, p.path
            ));
        };
        self.refresh(&src.name, std::slice::from_ref(&p.path))?;
        Ok(format!(
            "approved {}: merged into [{}] {} and indexed",
            p.id, src.name, p.path
        ))
    }

    fn merge(&self, id: &str) -> Result<(Proposal, Source), String> {
        let (p, src) = self.pending(id)?;
        // Pushed source: only marked; `hoard pull` on the owning machine merges it.
        if src.root.is_empty() {
            self.decide(&p.id, "approved")?;
            return Ok((p, src));
        }
        match git::merge(Path::new(&src.root), &p.id)? {
            git::Merged::Conflict(why) => {
                self.decide(&p.id, "conflict")?;
                Err(format!(
                    "conflict: kept branch proposal/{} (status conflict); resolve it there and approve again.
{why}",
                    p.id
                ))
            }
            git::Merged::Done => {
                self.decide(&p.id, "approved")?;
                Ok((p, src))
            }
        }
    }

    /// Deletes the proposal branch (if still there); the row stays as `rejected`.
    pub fn reject(&self, id: &str) -> Result<(), String> {
        let (p, src) = self.pending(id)?;
        if !src.root.is_empty() {
            git::delete_branch(Path::new(&src.root), &p.id)?;
        }
        self.decide(&p.id, "rejected")
    }

    fn decide(&self, id: &str, status: &str) -> Result<(), String> {
        match db(self.store.set_proposal_status(id, status))? {
            true => Ok(()),
            false => Err(format!("proposal {id} was decided meanwhile")),
        }
    }
}

/// Embeddings: every failure warns once and falls back to keyword search (spec: works offline).
impl Services {
    /// `hold`: keep the model while this `Services` lives (the indexer), so it is never
    /// dropped idle under it and readers in this process share it.
    fn embedder(&self, hold: bool) -> Option<Arc<dyn Embed>> {
        if let Some(e) = self.embedder.borrow().clone() {
            return Some(e);
        }
        let cfg = self.embed_cfg.as_ref()?;
        let models = config::hoard_home().join("models");
        let got = embed::SHARED.get(cfg, Instant::now(), || embed::from_config(cfg, &models));
        let e = got.unwrap_or_else(|e| {
            self.warn(&e);
            None
        })?;
        static SWEEPER: Once = Once::new();
        SWEEPER.call_once(|| {
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(30));
                    embed::SHARED.sweep(Instant::now());
                }
            });
        });
        if hold {
            *self.embedder.borrow_mut() = Some(e.clone());
        }
        Some(e)
    }

    fn warn(&self, e: &str) {
        if !self.embed_warned.replace(true) {
            eprintln!("warn: embeddings unavailable, keyword search only: {e}");
        }
    }

    /// Points `chunk_vec` at the configured model; a new model rebuilds vectors only.
    fn prepare_vectors(&self) -> Result<(), String> {
        if let Some(e) = self.embedder(true)
            && db(self.store.ensure_vectors(e.model_id(), e.dims()))?
        {
            eprintln!(
                "embed: new vector table for {}, embedding all chunks",
                e.model_id()
            );
        }
        Ok(())
    }

    /// Embeds the chunks of `source` that have no vector yet, in batches; returns how many.
    /// A failed batch stops this source; its chunks are retried on the next index run.
    fn embed_pending(&self, source: &str) -> Result<usize, String> {
        let Some(e) = self.embedder(true) else {
            return Ok(0);
        };
        let pending = db(self.store.chunks_without_vector(source))?;
        let mut done = 0;
        for batch in pending.chunks(self.batch) {
            let texts: Vec<String> = batch.iter().map(|(_, t)| t.clone()).collect();
            match e.documents(&texts) {
                Ok(vecs) => {
                    let rows: Vec<(i64, Vec<f32>)> =
                        batch.iter().map(|(id, _)| *id).zip(vecs).collect();
                    done += db(self.store.put_vectors(&rows))?;
                }
                Err(err) => {
                    self.warn(&err);
                    break;
                }
            }
        }
        Ok(done)
    }

    /// Nearest chunks to the query, if the index holds vectors of the configured model.
    fn vector_hits(&self, q: &str, filter: &Filter) -> Result<Vec<KeywordHit>, String> {
        // Checked before the embedder so a keyword-only index never loads a model.
        let Some(stored) = db(self.store.vector_model())? else {
            return Ok(Vec::new());
        };
        let Some(e) = self.embedder(false) else {
            return Ok(Vec::new());
        };
        if stored != (e.model_id().to_string(), e.dims()) {
            return Ok(Vec::new());
        }
        match e.query(q) {
            Ok(v) => db(self.store.vector_candidates(&v, filter, CANDIDATES)),
            Err(err) => {
                self.warn(&err);
                Ok(Vec::new())
            }
        }
    }
}

fn pull_hint(p: &Proposal) -> String {
    format!(
        "approved {}: [{}] {} is applied by `hoard pull` on the machine that pushed it",
        p.id, p.source, p.path
    )
}

fn candidate(h: &KeywordHit) -> Candidate {
    Candidate {
        id: h.chunk_id,
        source: h.source.clone(),
        path: h.path.clone(),
        lang: h.lang.clone(),
        is_test: h.is_test,
        kind: h.kind.clone(),
        symbol: h.symbol.clone(),
        start_line: h.start_line,
        end_line: h.end_line,
        content: h.content.clone(),
        ranks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::read::DOC_READS;

    #[test]
    fn a_failing_document_is_not_re_extracted_while_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("broken.pdf"), b"%PDF-1.5 not really").unwrap();
        let src = Source {
            name: "docs".into(),
            root: root.to_str().unwrap().into(),
            kind: SourceKind::Knowledge,
            writable: false,
            auto_approve: false,
            push: false,
        };
        let mut svc = Services::open(vec![src], &dir.path().join("h.db")).unwrap();
        let reads = || DOC_READS.with(|n| n.get());
        let r = svc.index(None).unwrap().remove(0).unwrap();
        assert_eq!((r.skipped, reads()), (1, 1));
        let r = svc.index(None).unwrap().remove(0).unwrap();
        assert_eq!(
            (r.skipped, reads()),
            (1, 1),
            "re-extracted an unchanged failure"
        );
        // Changed bytes are tried again.
        std::fs::write(root.join("broken.pdf"), b"%PDF-1.5 still not").unwrap();
        svc.index(None).unwrap();
        assert_eq!(reads(), 2);
    }
}
