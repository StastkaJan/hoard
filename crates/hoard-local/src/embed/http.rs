//! Ollama (`POST {url}/api/embed`) and OpenAI-compatible (`POST {url}/v1/embeddings`) embedders.
//! The API key is read from the env var named in config at request time, never stored or logged.

use std::time::Duration;

use hoard_core::ports::Embedder;
use serde_json::{Value, json};

/// A search waits at most this long for its query vector (and a load for its probe).
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// A batch of documents may take a while on a slow server.
const DOCUMENTS_TIMEOUT: Duration = Duration::from_secs(120);

/// Whether a key may be sent to `url`: https, or a loopback host (a local proxy).
pub(crate) fn key_safe(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    if url.starts_with("https://") {
        return true;
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Userinfo (`user@host`) would let `http://localhost@evil` pass a prefix check.
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Ollama,
    OpenAi,
}

pub struct Http {
    api: Api,
    url: String,
    model: String,
    key_env: Option<String>,
    id: String,
    dim: usize,
    prefix: (&'static str, &'static str),
    agent: ureq::Agent,
}

impl Http {
    fn new(api: Api, url: &str, model: &str, key_env: Option<String>) -> Self {
        let name = match api {
            Api::Ollama => "ollama",
            Api::OpenAi => "openai",
        };
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(3)))
            .build()
            .into();
        Self {
            api,
            url: url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            key_env,
            id: format!("{name}/{model}"),
            dim: 0,
            prefix: super::prefixes(model),
            agent,
        }
    }

    /// Learns the dimension from one probe request, so a down server fails here, once.
    pub fn connect(
        api: Api,
        url: &str,
        model: &str,
        key_env: Option<String>,
    ) -> Result<Self, String> {
        if key_env.is_some() && !key_safe(url) {
            return Err(format!(
                "[embed] api_key_env needs an https url (or a loopback host), got {url}"
            ));
        }
        let mut h = Self::new(api, url, model, key_env);
        h.dim = h
            .post(&["dimension probe".into()], QUERY_TIMEOUT)?
            .pop()
            .map_or(0, |v| v.len());
        if h.dim == 0 {
            return Err(format!("{}: empty probe vector", h.id));
        }
        Ok(h)
    }

    fn request(&self, inputs: &[String]) -> (String, Value) {
        let path = match self.api {
            Api::Ollama => "/api/embed",
            Api::OpenAi => "/v1/embeddings",
        };
        (
            format!("{}{path}", self.url),
            json!({ "model": self.model, "input": inputs }),
        )
    }

    fn parse(&self, body: &Value) -> Result<Vec<Vec<f32>>, String> {
        let bad = || format!("{}: unexpected response shape", self.id);
        let floats = |v: &Value| -> Option<Vec<f32>> {
            v.as_array()?
                .iter()
                .map(|x| x.as_f64().map(|f| f as f32))
                .collect()
        };
        match self.api {
            Api::Ollama => body["embeddings"]
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .map(|v| floats(v).ok_or_else(bad))
                .collect(),
            Api::OpenAi => {
                let mut rows: Vec<(u64, Vec<f32>)> = body["data"]
                    .as_array()
                    .ok_or_else(bad)?
                    .iter()
                    .map(|d| Some((d["index"].as_u64()?, floats(&d["embedding"])?)))
                    .collect::<Option<_>>()
                    .ok_or_else(bad)?;
                rows.sort_by_key(|r| r.0);
                Ok(rows.into_iter().map(|r| r.1).collect())
            }
        }
    }

    fn post(&self, inputs: &[String], timeout: Duration) -> Result<Vec<Vec<f32>>, String> {
        let (url, body) = self.request(inputs);
        let mut req = self
            .agent
            .post(&url)
            .config()
            .timeout_global(Some(timeout))
            .build();
        if let Some(var) = &self.key_env {
            let key =
                std::env::var(var).map_err(|_| format!("{}: env var {var} is not set", self.id))?;
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        // ureq errors carry the URL and status, never request headers, so the key stays out.
        let resp: Value = req
            .send_json(&body)
            .and_then(|mut r| r.body_mut().read_json())
            .map_err(|e| format!("{}: {e}", self.id))?;
        self.parse(&resp)
    }
}

impl Embedder for Http {
    fn id(&self) -> &str {
        &self.id
    }
    fn dim(&self) -> usize {
        self.dim
    }
    async fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let texts: Vec<String> = texts
            .iter()
            .map(|t| format!("{}{t}", self.prefix.1))
            .collect();
        self.post(&texts, DOCUMENTS_TIMEOUT)
    }
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, String> {
        self.post(&[format!("{}{text}", self.prefix.0)], QUERY_TIMEOUT)?
            .pop()
            .ok_or_else(|| format!("{}: no vector", self.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_request_and_response() {
        let h = Http::new(
            Api::Ollama,
            "http://localhost:11434/",
            "nomic-embed-text",
            None,
        );
        assert_eq!(h.id, "ollama/nomic-embed-text");
        let (url, body) = h.request(&["a".into(), "b".into()]);
        assert_eq!(url, "http://localhost:11434/api/embed");
        assert_eq!(
            body,
            json!({ "model": "nomic-embed-text", "input": ["a", "b"] })
        );
        let v = h
            .parse(&json!({ "embeddings": [[0.5, 1], [2, -1]] }))
            .unwrap();
        assert_eq!(v, vec![vec![0.5, 1.0], vec![2.0, -1.0]]);
        assert!(h.parse(&json!({ "error": "no model" })).is_err());
        assert!(h.parse(&json!({ "embeddings": [["x"]] })).is_err());
    }

    #[test]
    fn openai_request_and_response_in_index_order() {
        let h = Http::new(
            Api::OpenAi,
            "https://api.example.com",
            "text-embedding-3-small",
            Some("K".into()),
        );
        let (url, body) = h.request(&["q".into()]);
        assert_eq!(url, "https://api.example.com/v1/embeddings");
        assert_eq!(body["input"], json!(["q"]));
        let resp = json!({ "data": [
            { "index": 1, "embedding": [2.0] },
            { "index": 0, "embedding": [1.0] }
        ] });
        assert_eq!(h.parse(&resp).unwrap(), vec![vec![1.0], vec![2.0]]);
        assert!(
            h.parse(&json!({ "data": [{ "embedding": [1.0] }] }))
                .is_err()
        );
    }

    #[test]
    fn missing_key_env_is_reported_by_name() {
        let h = Http::new(
            Api::OpenAi,
            "http://127.0.0.1:1",
            "m",
            Some("HOARD_TEST_UNSET_KEY_VAR".into()),
        );
        let e = h.post(&["x".into()], QUERY_TIMEOUT).unwrap_err();
        assert!(e.contains("HOARD_TEST_UNSET_KEY_VAR is not set"), "{e}");
    }

    #[test]
    fn api_key_only_over_https_or_loopback() {
        for ok in [
            "https://api.openai.com",
            "HTTPS://h/v1",
            "http://localhost:8080",
            "http://127.0.0.1",
            "http://[::1]:9000/x",
        ] {
            assert!(key_safe(ok), "{ok}");
        }
        for bad in [
            "http://api.example.com",
            "http://localhost.evil.com",
            "http://localhost@evil.com",
            "http://127.0.0.1.nip.io",
            "ftp://localhost",
        ] {
            assert!(!key_safe(bad), "{bad}");
        }
        let e = Http::connect(Api::OpenAi, "http://api.example.com", "m", Some("K".into()))
            .err()
            .unwrap();
        assert!(e.contains("api_key_env needs an https url"), "{e}");
    }

    #[test]
    fn unreachable_server_fails_connect() {
        assert!(Http::connect(Api::Ollama, "http://127.0.0.1:1", "m", None).is_err());
    }
}
