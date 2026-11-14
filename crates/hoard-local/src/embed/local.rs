//! In-process ONNX models via fastembed; files download once to `$HOARD_HOME/models`.

use std::path::Path;
use std::sync::Mutex;

use fastembed::{TextEmbedding, TextInitOptions};
use hoard_core::ports::Embedder;

pub struct Local {
    id: String,
    dim: usize,
    prefix: (&'static str, &'static str),
    model: Mutex<TextEmbedding>,
}

impl Local {
    /// `name` is a fastembed model code (`Xenova/bge-small-en-v1.5`) or enum name (`BGESmallENV15`).
    pub fn load(name: &str, dir: &Path) -> Result<Self, String> {
        let info = TextEmbedding::list_supported_models()
            .into_iter()
            .find(|m| {
                m.model_code.eq_ignore_ascii_case(name)
                    || format!("{:?}", m.model).eq_ignore_ascii_case(name)
            })
            .ok_or_else(|| format!("local: unknown model {name}"))?;
        // fastembed's hf-hub cache layout: `models--<org>--<name>`.
        if !dir
            .join(format!("models--{}", info.model_code.replace('/', "--")))
            .exists()
        {
            let size = match info.model_code.as_str() {
                super::DEFAULT_LOCAL_MODEL => " (~640 MB)",
                _ => "",
            };
            eprintln!(
                "embed: downloading {}{size} once to {}; for keyword search only, set `[embed] provider = \"none\"` in config.toml",
                info.model_code,
                dir.display()
            );
        }
        let model = TextEmbedding::try_new(
            TextInitOptions::new(info.model.clone())
                .with_cache_dir(dir.to_path_buf())
                .with_show_download_progress(false),
        )
        .map_err(|e| format!("local: {name}: {e}"))?;
        Ok(Self {
            id: format!("local/{}", info.model_code),
            dim: info.dim,
            prefix: super::prefixes(&info.model_code),
            model: Mutex::new(model),
        })
    }

    fn run(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        self.model
            .lock()
            .map_err(|_| "local: model lock poisoned".to_string())?
            .embed(texts, None)
            .map_err(|e| format!("{}: {e}", self.id))
    }
}

impl Embedder for Local {
    fn id(&self) -> &str {
        &self.id
    }
    fn dim(&self) -> usize {
        self.dim
    }
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.run(
            texts
                .iter()
                .map(|t| format!("{}{t}", self.prefix.1))
                .collect(),
        )
    }
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, String> {
        self.run(vec![format!("{}{text}", self.prefix.0)])?
            .pop()
            .ok_or_else(|| format!("{}: no vector", self.id))
    }
}
