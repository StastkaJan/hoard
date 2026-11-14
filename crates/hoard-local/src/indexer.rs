//! One indexer per machine: the holder of `$HOARD_HOME/index.lock` indexes and watches.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::compose::Services;
use crate::config;

pub const HELD: &str = "another hoard process is indexing; it will pick up changes";
const DEBOUNCE: Duration = Duration::from_secs(1);

/// Takes the exclusive OS lock on `$HOARD_HOME/index.lock` without waiting; `None` if another
/// process holds it. The OS releases it when the holder exits, crashed or not.
pub fn try_lock() -> Result<Option<File>, String> {
    let path = config::hoard_home().join("index.lock");
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    let f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(err)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(err(e)),
    }
}

/// Above this many changed paths in one source per window, rescan the source once instead.
const MAX_PATHS: usize = 100;

/// Watches the roots of `names` (empty = all sources) and re-indexes changed paths after a
/// 1 s debounce. Also watches `$HOARD_HOME/config.toml`: on change, reloads it, indexes
/// (pruning removed sources, adding new ones) and re-registers the roots. Returns only if
/// the watcher cannot start.
pub fn watch(svc: &mut Services, names: &[String]) -> Result<(), String> {
    let home = config::hoard_home();
    let home = dunce::canonicalize(&home).unwrap_or(home);
    let cfg_path = home.join("config.toml");
    let (tx, rx) = mpsc::channel();
    let (mut _watcher, mut roots) = start(&tx, svc, names, &home)?;
    // config.toml may have changed between loading `svc` and watching it (e.g. a second
    // `hoard mcp` registering kb): no event will come for that, so catch up once now.
    if config::Config::load(&cfg_path).is_ok_and(|c| svc.differs_from(&c)) {
        match reload(svc, names) {
            Ok(()) => (_watcher, roots) = start(&tx, svc, names, &home)?,
            Err(e) => eprintln!("watch: config: {e}"),
        }
    }
    while let Ok(first) = rx.recv() {
        let deadline = Instant::now() + DEBOUNCE;
        let mut events = vec![first];
        while let Ok(e) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            events.push(e);
        }
        let events: Vec<notify::Event> = events
            .into_iter()
            .filter_map(|ev| ev.map_err(|e| eprintln!("watch: {e}")).ok())
            .filter(|ev| !ev.kind.is_access()) // our own reads, on some platforms
            .collect();
        // Config first, so paths of a source removed in this window map to nothing.
        if events.iter().any(|ev| ev.paths.contains(&cfg_path)) {
            match reload(svc, names) {
                Ok(()) => (_watcher, roots) = start(&tx, svc, names, &home)?,
                Err(e) => eprintln!("watch: config: {e}"),
            }
        }
        let mut changed: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for ev in &events {
            // Events were dropped (e.g. buffer overflow): re-check every root.
            if ev.need_rescan() {
                for (name, _) in &roots {
                    changed.entry(name).or_default().insert(String::new());
                }
            }
            for p in &ev.paths {
                let Some((name, rel)) = roots.iter().find_map(|(n, r)| {
                    Some((
                        n,
                        p.strip_prefix(r).ok()?.to_string_lossy().replace('\\', "/"),
                    ))
                }) else {
                    continue;
                };
                // An ignore file decides what is indexable beside it: re-check its dir.
                let rel = match rel.rsplit_once('/').unwrap_or(("", &rel)) {
                    (dir, ".gitignore" | ".ignore") => dir.to_string(),
                    _ => rel,
                };
                changed.entry(name).or_default().insert(rel);
            }
        }
        for (name, rels) in changed {
            let rels: Vec<String> = if rels.len() > MAX_PATHS {
                vec![String::new()]
            } else {
                rels.into_iter().collect()
            };
            match svc.refresh(name, &rels) {
                Ok(r) if r.changed + r.deleted > 0 => eprintln!(
                    "watch: {name}: changed {}, deleted {}, embedded {} in {:.2}s",
                    r.changed,
                    r.deleted,
                    r.embedded,
                    r.elapsed.as_secs_f64()
                ),
                Ok(_) => {}
                Err(e) => eprintln!("watch: {e}"),
            }
        }
    }
    Ok(())
}

/// A watcher on the roots of `names` (empty = all) and on `home` (for config.toml).
fn start(
    tx: &mpsc::Sender<notify::Result<notify::Event>>,
    svc: &Services,
    names: &[String],
    home: &Path,
) -> Result<(notify::RecommendedWatcher, Vec<(String, PathBuf)>), String> {
    let mut watcher = notify::recommended_watcher(tx.clone()).map_err(|e| format!("watch: {e}"))?;
    let roots: Vec<(String, PathBuf)> = svc
        .sources()
        .iter()
        .filter(|s| names.is_empty() || names.contains(&s.name))
        .map(|s| (s.name.clone(), PathBuf::from(&s.root)))
        .collect();
    for (name, root) in &roots {
        if let Err(e) = watcher.watch(root, RecursiveMode::Recursive) {
            eprintln!("watch: {name}: {e}");
        }
    }
    if let Err(e) = watcher.watch(home, RecursiveMode::NonRecursive) {
        eprintln!("watch: {}: {e}", home.display());
    }
    eprintln!("watch: {} source(s)", roots.len());
    Ok((watcher, roots))
}

/// Rebuilds `svc` from config.toml (a changed `[embed]` gets its own embedder) and indexes.
fn reload(svc: &mut Services, names: &[String]) -> Result<(), String> {
    *svc = Services::local()?;
    eprintln!("watch: config reloaded");
    // Named sources that were removed are pruned by any `index` call; skip them.
    let picked: Vec<Option<String>> = if names.is_empty() {
        vec![None]
    } else {
        svc.sources()
            .iter()
            .filter(|s| names.contains(&s.name))
            .map(|s| Some(s.name.clone()))
            .collect()
    };
    for name in picked {
        for r in svc.index(name.as_deref())? {
            match r {
                Ok(r) => eprintln!(
                    "index: {}: changed {}, deleted {}, embedded {}",
                    r.source, r.changed, r.deleted, r.embedded
                ),
                Err(e) => eprintln!("index: {e}"),
            }
        }
    }
    Ok(())
}
