//! `~/.hoard/config.toml` and the sources registry.

use std::path::{Path, PathBuf};

use hoard_core::model::Source;
use serde::{Deserialize, Serialize};

/// `$HOARD_HOME`, else `~/.hoard`.
pub fn hoard_home() -> PathBuf {
    std::env::var_os("HOARD_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".hoard"))
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, rename = "source")]
    pub sources: Vec<Source>,
    /// Missing means the local default model; read it via [`Config::embed_in_effect`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<Embed>,
    /// Where `hoard push` / `hoard pull` go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<Remote>,
    /// Only for `hoard serve --public`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serve: Option<Serve>,
    /// Tables this version does not read, kept on save.
    #[serde(flatten)]
    pub other: toml::Table,
}

/// `[remote]`: a `hoard serve --public` host (or, in v1.1, the Worker).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    pub url: String,
    /// File holding the remote's admin token.
    pub token_file: String,
    /// Files per `/sync/files` request (default 50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_files: Option<usize>,
    /// PEM file of the CA to trust instead of the built-in web roots (a private CA).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<String>,
}

/// `[serve]`: `hoard serve --public` refuses to start without all three.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Serve {
    /// The allowed `Host` header (`name` or `name:port`); the Origin must be `https://<it>`.
    pub public_host: Option<String>,
    /// Bearer token for `/mcp` and read-only `/api`.
    pub mcp_token_file: Option<String>,
    /// Bearer token that also allows `/sync/*` and approve/reject.
    pub admin_token_file: Option<String>,
}

/// `~/x` → home + `x`; other paths unchanged.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// A secret token from `path` (trimmed); refuses a missing file or one shorter than 32 chars.
pub fn read_token(path: &str) -> Result<String, String> {
    let p = expand(path);
    let t = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    match t.trim() {
        t if t.len() >= 32 => Ok(t.to_string()),
        _ => Err(format!("{}: token shorter than 32 characters", p.display())),
    }
}

/// `[embed]`. Secrets never live here: `api_key_env` names the env var holding the key.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Embed {
    /// `local`, `ollama`, `openai` or `none`.
    pub provider: String,
    /// Provider's model name; `local` defaults to the eval-picked model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Base URL for `ollama` (default `http://localhost:11434`) and `openai`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Chunks per embedding request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<usize>,
}

impl Config {
    /// The `[embed]` in effect: a missing section is `provider = "local"` (the default model);
    /// `HOARD_EMBED=none` forces keyword only (tests, so they never download a model).
    pub fn embed_in_effect(&self) -> Embed {
        let provider = |p: &str| Embed {
            provider: p.into(),
            ..Embed::default()
        };
        if std::env::var("HOARD_EMBED").is_ok_and(|v| v == "none") {
            return provider("none");
        }
        self.embed.clone().unwrap_or_else(|| provider("local"))
    }

    /// A missing file is an empty config.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn add(&mut self, source: Source) -> Result<(), String> {
        if self.sources.iter().any(|s| s.name == source.name) {
            return Err(format!("source {} already exists", source.name));
        }
        self.sources.push(source);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        let before = self.sources.len();
        self.sources.retain(|s| s.name != name);
        if self.sources.len() == before {
            return Err(format!("no source named {name}"));
        }
        Ok(())
    }
}

/// Canonical absolute root (no `\\?\` prefix on Windows) and its folder name.
pub fn canonical_root(path: &Path) -> Result<(String, Option<String>), String> {
    let root = dunce::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !root.is_dir() {
        return Err(format!("{}: not a directory", path.display()));
    }
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned());
    let root = root
        .to_str()
        .ok_or_else(|| format!("{}: path is not valid UTF-8", root.display()))?;
    Ok((root.to_string(), name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoard_core::model::SourceKind;

    fn source(name: &str) -> Source {
        Source {
            name: name.into(),
            root: "/r".into(),
            kind: SourceKind::Both,
            writable: true,
            auto_approve: false,
            push: true,
        }
    }

    #[test]
    fn round_trip_keeps_sources_and_unknown_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "[embed]\nprovider = \"none\"\n\n[remote]\nurl = \"https://h\"\ntoken_file = \"t\"\n\n[later]\nx = 1\n\n[[source]]\nname = \"a\"\nroot = \"/a\"\nkind = \"code\"\n",
        )
        .unwrap();
        let mut cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.sources[0].kind, SourceKind::Code);
        assert!(!cfg.sources[0].push, "flags default to false");
        cfg.add(source("b")).unwrap();
        cfg.save(&path).unwrap();
        let back = Config::load(&path).unwrap();
        assert_eq!(back.sources, cfg.sources);
        assert_eq!(back.embed.unwrap().provider, "none");
        assert_eq!(back.remote.unwrap().url, "https://h");
        assert_eq!(back.other["later"]["x"].as_integer(), Some(1));
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            Config::load(&dir.path().join("config.toml"))
                .unwrap()
                .sources
                .is_empty()
        );
    }

    #[test]
    fn duplicate_and_unknown_names_are_rejected() {
        let mut cfg = Config::default();
        cfg.add(source("a")).unwrap();
        assert!(cfg.add(source("a")).unwrap_err().contains("already exists"));
        assert!(cfg.remove("b").unwrap_err().contains("no source named b"));
        cfg.remove("a").unwrap();
        assert!(cfg.sources.is_empty());
    }

    #[test]
    fn missing_embed_section_means_local_default() {
        // Unit tests run without HOARD_EMBED; the env override is covered by the CLI tests.
        if std::env::var_os("HOARD_EMBED").is_some() {
            return;
        }
        let e = Config::default().embed_in_effect();
        assert_eq!((e.provider.as_str(), e.model), ("local", None));
        // ...and saving never writes the default into the user's file.
        assert!(
            !toml::to_string(&Config::default())
                .unwrap()
                .contains("embed")
        );
    }
}
