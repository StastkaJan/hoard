//! One indexer per machine: the holder of `$HOARD_HOME/index.lock` indexes and watches.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::PathBuf;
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

/// Watches the roots of `names` (empty = all sources) and re-indexes changed paths after a
/// 1 s debounce. Returns only if the watcher cannot start.
pub fn watch(svc: &mut Services, names: &[String]) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx).map_err(|e| format!("watch: {e}"))?;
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
    eprintln!("watch: {} source(s)", roots.len());
    while let Ok(first) = rx.recv() {
        let deadline = Instant::now() + DEBOUNCE;
        let mut events = vec![first];
        while let Ok(e) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            events.push(e);
        }
        let mut changed: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for ev in events {
            let ev = match ev {
                Ok(ev) => ev,
                Err(e) => {
                    eprintln!("watch: {e}");
                    continue;
                }
            };
            // Events were dropped (e.g. buffer overflow): re-check every root.
            if ev.need_rescan() {
                for (name, _) in &roots {
                    changed.entry(name).or_default().insert(String::new());
                }
            }
            // Our own reads show up as access events on some platforms.
            if ev.kind.is_access() {
                continue;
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
            let rels: Vec<String> = rels.into_iter().collect();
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
