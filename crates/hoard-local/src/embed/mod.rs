//! Embedding providers for `[embed]`: local ONNX, Ollama, OpenAI-compatible; `none` = keyword only.

mod http;
mod local;

use std::path::Path;

use hoard_core::ports::Embedder;

use crate::config;

/// `provider = "local"` without `model`: best hybrid eval in plan 2.2 (vs bge-small-en-v1.5),
/// at ~4x the indexing cost; set `model = "BGESmallENV15"` for speed.
pub const DEFAULT_LOCAL_MODEL: &str = "jinaai/jina-embeddings-v2-base-code";
/// Chunks per request when `batch` is not set.
pub const DEFAULT_BATCH: usize = 32;

/// Object-safe, blocking view of a `core::Embedder`, so `Services` can hold any provider.
pub trait Embed {
    fn model_id(&self) -> &str;
    fn dims(&self) -> usize;
    fn documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String>;
    fn query(&self, text: &str) -> Result<Vec<f32>, String>;
}

impl<T: Embedder> Embed for T {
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
