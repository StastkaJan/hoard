//! Composition root: config + store built once; surfaces get `&Services` and never name `store::`.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use hoard_core::model::{File, Source, SourceKind};
use hoard_core::ports::{Backend, Caps, SearchParams, SourceInfo};
use hoard_core::query;
use hoard_core::rank::{self, Candidate, DEFAULT_TOKEN_BUDGET, FileHits, List};
use hoard_core::secrets::redact;

use crate::store::{Filter, KeywordHit, Store};
use crate::{config, guard, ingest, sources};

/// Candidates fetched per list before fusion.
const CANDIDATES: usize = 50;

pub struct Services {
    sources: Vec<Source>,
    store: Store,
    /// `sources` is the whole registry, so indexed sources missing from it may be dropped.
    prune: bool,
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
    pub elapsed: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct SearchOpts {
    /// Restrict to these sources; empty searches all.
    pub sources: Vec<String>,
    /// `None` searches code and knowledge.
    pub kind: Option<SourceKind>,
    pub include_tests: bool,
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
        let mut svc = Self::open(cfg.sources, &Store::default_path())?;
        svc.prune = path.exists();
        Ok(svc)
    }

    pub fn open(sources: Vec<Source>, db_path: &Path) -> Result<Self, String> {
        Ok(Self {
            sources,
            store: db(Store::open(db_path))?,
            prune: true,
        })
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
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
        Ok(picked.iter().map(|s| self.index_source(s)).collect())
    }

    fn index_source(&mut self, src: &Source) -> Result<IndexReport, String> {
        let t0 = Instant::now();
        let root = Path::new(&src.root);
        // A missing root must not look like "every file deleted".
        if !root.is_dir() {
            return Err(format!("{}: {} is not a directory", src.name, src.root));
        }
        db(self.store.upsert_source(src))?;
        let mut known = db(self.store.file_hashes(&src.name))?;
        let paths = sources::walk(root);
        let (mut changed, mut skipped) = (0, 0);
        for path in &paths {
            let Ok(bytes) = std::fs::read(root.join(path)) else {
                skipped += 1;
                continue;
            };
            // Redacted before hashing, so what is checked is exactly what is stored.
            let (text, redacted) = redact(&normalize(&bytes));
            let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
            if known.remove(path).as_ref() == Some(&hash) {
                continue;
            }
            for line in redacted {
                eprintln!("redact (secret): {path}:{line}");
            }
            let file = File {
                source: src.name.clone(),
                path: path.clone(),
                lang: ingest::lang_of(path).unwrap_or("text").to_string(),
                hash,
                is_test: ingest::is_test_path(path),
            };
            db(self
                .store
                .replace_file(&file, &ingest::chunk_file(path, &text)))?;
            changed += 1;
        }
        // Left in `known`: gone from the walk, or walked but unreadable (keep those indexed).
        let gone: Vec<String> = known.into_keys().filter(|p| !paths.contains(p)).collect();
        for path in &gone {
            db(self.store.delete_file(&src.name, path))?;
        }
        Ok(IndexReport {
            source: src.name.clone(),
            scanned: paths.len(),
            changed,
            deleted: gone.len(),
            skipped,
            elapsed: t0.elapsed(),
        })
    }

    /// Keyword + exact-symbol candidates, fused and boosted, grouped by file within the
    /// default token budget.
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
        let keyword = db(self
            .store
            .keyword_candidates(&analyzed.fts_terms, &filter, CANDIDATES))?;
        let mut symbol = Vec::new();
        for id in &analyzed.symbols {
            symbol.extend(db(self.store.symbol_candidates(id, &filter, CANDIDATES))?);
        }
        let mut by_id: HashMap<i64, Candidate> = HashMap::new();
        for (list, hits) in [(List::Keyword, keyword), (List::Symbol, symbol)] {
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
        Ok(rank::shape(&scored, limit, DEFAULT_TOKEN_BUDGET))
    }
}

impl Backend for Services {
    async fn search(&self, p: &SearchParams) -> Result<Vec<FileHits>, String> {
        let opts = SearchOpts {
            sources: p.sources.clone(),
            kind: p.kind,
            include_tests: p.include_tests,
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
        let src = self
            .sources
            .iter()
            .find(|s| s.name == source)
            .ok_or_else(|| format!("no source named {source}"))?;
        guard::read(&src.root, path, start, end, |p| {
            db(self.store.has_file(source, p))
        })
    }

    async fn sources(&self) -> Result<Vec<SourceInfo>, String> {
        self.sources
            .iter()
            .map(|s| {
                Ok(SourceInfo {
                    name: s.name.clone(),
                    kind: s.kind,
                    root: s.root.clone(),
                    indexed: self.counts(&s.name)?,
                })
            })
            .collect()
    }

    fn caps(&self) -> Caps {
        // git flips to true with `history` (plan 3.2).
        Caps {
            git: false,
            fs: true,
        }
    }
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

/// Lossy UTF-8 with `\r\n` → `\n`, so a CRLF checkout hashes and chunks like an LF one.
fn normalize(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}
