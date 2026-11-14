//! Cloudflare Worker host for `hoard-core` (v1.1). The only Cloudflare-specific crate:
//! deleting it must leave the rest of the workspace building (docs/portability.md).
//!
//! Spike state (plan 5.0): `/` proves core runs on Workers; `/spike/*` exercises D1,
//! Vectorize and Workers AI and is replaced by the real adapter in 5.1–5.3.

use hoard_core::model::Proposal;
use hoard_core::ports::{
    Backend, Caps, History, NoteHit, ProposeParams, Proposed, RefHit, SearchParams, SourceInfo,
    SymbolHit,
};
use hoard_core::rank::FileHits;
use worker::{Context, Env, Request, Response, Result, event};

mod spike;
pub mod vectorize;

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let q = |k: &str| {
        req.url().ok().and_then(|u| {
            u.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
        })
    };
    match req.path().as_str() {
        "/" => hello().await,
        "/spike/d1" => Response::from_json(&spike::d1(&env).await?),
        "/spike/seed" => Response::from_json(&spike::seed(&env).await?),
        "/spike/search" => {
            let query = q("q").unwrap_or_default();
            Response::from_json(&spike::search(&env, &query).await?)
        }
        _ => Response::error("not found", 404),
    }
}

/// One `hoard_core` call on Workers: MCP `tools/list` against a backend with no data.
async fn hello() -> Result<Response> {
    let msg = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let out = hoard_core::mcp::handle(&Empty, msg)
        .await
        .unwrap_or_default();
    let mut r = Response::ok(out)?;
    r.headers_mut().set("content-type", "application/json")?;
    Ok(r)
}

/// Backend with no data; replaced by the D1/Vectorize backend in 5.1.
struct Empty;

const NONE: &str = "not available on this Worker yet";

impl Backend for Empty {
    async fn search(&self, _: &SearchParams) -> std::result::Result<Vec<FileHits>, String> {
        Ok(Vec::new())
    }
    async fn read(
        &self,
        _: &str,
        _: &str,
        _: Option<u32>,
        _: Option<u32>,
    ) -> std::result::Result<String, String> {
        Err(NONE.into())
    }
    async fn sources(&self) -> std::result::Result<Vec<SourceInfo>, String> {
        Ok(Vec::new())
    }
    async fn symbol(
        &self,
        _: &str,
        _: Option<&str>,
        _: usize,
    ) -> std::result::Result<Vec<SymbolHit>, String> {
        Ok(Vec::new())
    }
    async fn references(
        &self,
        _: &str,
        _: Option<&str>,
        _: bool,
        _: usize,
    ) -> std::result::Result<(Vec<RefHit>, usize), String> {
        Ok((Vec::new(), 0))
    }
    async fn outline(
        &self,
        _: &str,
        _: &str,
    ) -> std::result::Result<Vec<hoard_core::model::Symbol>, String> {
        Err(NONE.into())
    }
    async fn repo_map(&self, _: &str, _: usize) -> std::result::Result<String, String> {
        Err(NONE.into())
    }
    async fn notes(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
    ) -> std::result::Result<Vec<NoteHit>, String> {
        Ok(Vec::new())
    }
    async fn backlinks(&self, _: &str, _: &str) -> std::result::Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn prompt_notes(&self) -> std::result::Result<Vec<NoteHit>, String> {
        Ok(Vec::new())
    }
    async fn history(
        &self,
        _: &str,
        _: &str,
        _: Option<(u32, u32)>,
        _: usize,
    ) -> std::result::Result<History, String> {
        Err(NONE.into())
    }
    async fn propose(&self, _: &ProposeParams) -> std::result::Result<Proposed, String> {
        Err(NONE.into())
    }
    async fn proposals(&self) -> std::result::Result<Vec<Proposal>, String> {
        Ok(Vec::new())
    }
    async fn proposal_diff(&self, _: &str) -> std::result::Result<(Proposal, String), String> {
        Err(NONE.into())
    }
    async fn approve(&self, _: &str) -> std::result::Result<String, String> {
        Err(NONE.into())
    }
    async fn reject(&self, _: &str) -> std::result::Result<(), String> {
        Err(NONE.into())
    }
    fn set_client(&self, _: &str) {}
    fn caps(&self) -> Caps {
        Caps {
            git: false,
            fs: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_lists_tools_without_history() {
        let msg = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let out = pollster::block_on(hoard_core::mcp::handle(&Empty, msg)).unwrap();
        assert!(out.contains("\"search\""), "{out}");
        assert!(!out.contains("\"history\""), "{out}");
    }
}
