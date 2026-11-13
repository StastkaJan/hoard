//! Embedding providers for `[embed]`: local ONNX, Ollama, OpenAI-compatible; `none` = keyword only.

mod http;
pub(crate) use http::key_safe;
mod local;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hoard_core::ports::Embedder;

use crate::config;

/// `provider = "local"` without `model`: best hybrid eval in plan 2.2 (vs bge-small-en-v1.5),
/// at ~4x the indexing cost; set `model = "BGESmallENV15"` for speed.
pub const DEFAULT_LOCAL_MODEL: &str = "jinaai/jina-embeddings-v2-base-code";
/// Chunks per request when `batch` is not set.
pub const DEFAULT_BATCH: usize = 32;

/// Object-safe, blocking view of a `core::Embedder`, so `Services` can hold any provider;
/// `Send + Sync` so one instance serves every thread of the process ([`SHARED`]).
pub trait Embed: Send + Sync {
    fn model_id(&self) -> &str;
    fn dims(&self) -> usize;
    fn documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
    fn query(&self, text: &str) -> Result<Vec<f32>, String>;
}

impl<T: Embedder + Send + Sync> Embed for T {
    fn model_id(&self) -> &str {
        self.id()
    }
    fn dims(&self) -> usize {
        self.dim()
    }
    fn documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let v = pollster::block_on(self.embed_documents(texts))?;
        // A provider answering with the wrong shape must not reach the vector table.
        if v.len() != texts.len() || v.iter().any(|x| x.len() != self.dim()) {
            return Err(format!(
                "{}: expected {} vectors of {} dims",
                self.id(),
                texts.len(),
                self.dim()
            ));
        }
        Ok(v)
    }
    fn query(&self, text: &str) -> Result<Vec<f32>, String> {
        let v = pollster::block_on(self.embed_query(text))?;
        if v.len() != self.dim() {
            return Err(format!("{}: query vector has {} dims", self.id(), v.len()));
        }
        Ok(v)
    }
}

/// Builds the configured provider (loads or probes the model, so call it lazily);
/// `Ok(None)` for `none`.
pub fn from_config(
    cfg: &config::Embed,
    models_dir: &Path,
) -> Result<Option<Box<dyn Embed>>, String> {
    let model = || {
        cfg.model
            .clone()
            .ok_or_else(|| format!("[embed] provider {} needs `model`", cfg.provider))
    };
    let url = |default: &str| cfg.url.clone().unwrap_or_else(|| default.into());
    Ok(Some(match cfg.provider.as_str() {
        "none" => return Ok(None),
        "local" => Box::new(local::Local::load(
            cfg.model.as_deref().unwrap_or(DEFAULT_LOCAL_MODEL),
            models_dir,
        )?),
        "ollama" => Box::new(http::Http::connect(
            http::Api::Ollama,
            &url("http://localhost:11434"),
            &model()?,
            None,
        )?),
        "openai" => Box::new(http::Http::connect(
            http::Api::OpenAi,
            &url("https://api.openai.com"),
            &model()?,
            cfg.api_key_env.clone(),
        )?),
        p => {
            return Err(format!(
                "[embed] unknown provider {p} (want local, ollama, openai or none)"
            ));
        }
    }))
}

/// A loaded model nobody else holds is dropped after this long unused.
pub const IDLE: Duration = Duration::from_secs(600);
/// A provider that failed to load is not tried again for this long.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The process-wide embedder: readers and the indexer thread share one loaded model.
pub static SHARED: Slot = Slot::new();

/// One embedder per `[embed]` config (normally just one), or the error it failed to load with.
pub struct Slot(Mutex<Vec<Entry>>);

struct Entry {
    cfg: config::Embed,
    state: Result<Option<Arc<dyn Embed>>, (String, Instant)>,
    used: Instant,
}

type Loaded = Result<Option<Arc<dyn Embed>>, String>;

impl Slot {
    pub const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// The embedder for `cfg`, calling `load` if none is loaded for it, or if the last load
    /// failed over [`RETRY_AFTER`] ago; `Ok(None)` for provider `none`.
    pub fn get(
        &self,
        cfg: &config::Embed,
        now: Instant,
        load: impl FnOnce() -> Result<Option<Box<dyn Embed>>, String>,
    ) -> Loaded {
        // Loads under the lock, so threads asking at once wait for one model, not load two.
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = slot.iter_mut().find(|e| e.cfg == *cfg) {
            match &e.state {
                Ok(m) => {
                    e.used = now;
                    return Ok(m.clone());
                }
                Err((msg, at)) if now.duration_since(*at) < RETRY_AFTER => {
                    return Err(msg.clone());
                }
                Err(_) => {}
            }
        }
        let state = load().map(|m| m.map(Arc::from)).map_err(|e| (e, now));
        let out = state.clone().map_err(|(e, _)| e);
        slot.retain(|e| e.cfg != *cfg);
        slot.push(Entry {
            cfg: cfg.clone(),
            state,
            used: now,
        });
        out
    }

    /// Drops models unused for [`IDLE`] that no one else holds.
    pub fn sweep(&self, now: Instant) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.retain(|e| {
            !matches!(&e.state, Ok(Some(m)) if Arc::strong_count(m) == 1
                && now.duration_since(e.used) >= IDLE)
        });
    }
}

impl Default for Slot {
    fn default() -> Self {
        Self::new()
    }
}

/// `(query, document)` prefixes the model was trained with; unknown models get none.
fn prefixes(model: &str) -> (&'static str, &'static str) {
    let m = model.to_lowercase();
    if m.contains("nomic-embed") {
        ("search_query: ", "search_document: ")
    } else if m.contains("bge-") && m.contains("-en") {
        (
            "Represent this sentence for searching relevant passages: ",
            "",
        )
    } else {
        ("", "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Dummy;
    impl Embed for Dummy {
        fn model_id(&self) -> &str {
            "dummy"
        }
        fn dims(&self) -> usize {
            1
        }
        fn documents(&self, t: &[String]) -> Result<Vec<Vec<f32>>, String> {
            Ok(vec![vec![1.0]; t.len()])
        }
        fn query(&self, _: &str) -> Result<Vec<f32>, String> {
            Ok(vec![1.0])
        }
    }

    fn cfg(provider: &str) -> config::Embed {
        config::Embed {
            provider: provider.into(),
            model: None,
            url: None,
            api_key_env: None,
            batch: None,
        }
    }

    #[test]
    fn shared_model_loads_once_and_drops_when_idle_and_unheld() {
        let (slot, loads, t0) = (Slot::new(), Cell::new(0), Instant::now());
        let load = || {
            loads.set(loads.get() + 1);
            Ok(Some(Box::new(Dummy) as Box<dyn Embed>))
        };
        let held = slot.get(&cfg("a"), t0, load).unwrap().unwrap();
        slot.get(&cfg("a"), t0, load).unwrap();
        assert_eq!(loads.get(), 1);
        // Held by an indexer: never dropped.
        slot.sweep(t0 + IDLE * 2);
        slot.get(&cfg("a"), t0 + IDLE, load).unwrap();
        assert_eq!(loads.get(), 1);
        drop(held);
        slot.sweep(t0 + IDLE + IDLE / 2);
        slot.get(&cfg("a"), t0 + IDLE * 2, load).unwrap();
        assert_eq!(loads.get(), 1, "used within IDLE: kept");
        slot.sweep(t0 + IDLE * 3);
        slot.get(&cfg("a"), t0 + IDLE * 3, load).unwrap();
        assert_eq!(loads.get(), 2, "idle and unheld: dropped, reloaded on use");
        // Another config gets its own; the first stays.
        slot.get(&cfg("b"), t0 + IDLE * 3, load).unwrap();
        slot.get(&cfg("a"), t0 + IDLE * 3, load).unwrap();
        assert_eq!(loads.get(), 3);
    }

    #[test]
    fn load_failure_is_retried_after_a_minute_not_before() {
        let (slot, loads, t0) = (Slot::new(), Cell::new(0), Instant::now());
        let fail = || {
            loads.set(loads.get() + 1);
            Err("down".to_string())
        };
        assert_eq!(slot.get(&cfg("a"), t0, fail).err().as_deref(), Some("down"));
        let soon = t0 + RETRY_AFTER - Duration::from_secs(1);
        assert_eq!(
            slot.get(&cfg("a"), soon, fail).err().as_deref(),
            Some("down")
        );
        assert_eq!(loads.get(), 1);
        assert!(slot.get(&cfg("a"), t0 + RETRY_AFTER, fail).is_err());
        assert_eq!(loads.get(), 2);
    }
}
