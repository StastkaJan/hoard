//! MCP over JSON-RPC 2.0, transport-free: one message in, at most one message out.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::SourceKind;
use crate::ports::{Backend, Caps, SearchParams};
use crate::rank::FileHits;

/// Handshake-based revisions this server speaks, newest first.
/// shortcut: the stateless 2026-07-28 revision (`server/discover`, per-request `_meta`) is not
/// implemented; dual-era clients get -32601 on `server/discover` and fall back to `initialize`.
/// Add it when a client that only speaks 2026-07-28 needs Hoard.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

const DEFAULT_LIMIT: u64 = 10;
const MAX_LIMIT: u64 = 20;
/// Longer queries are refused before analysis; no real question needs more.
const MAX_QUERY_BYTES: usize = 1024;
/// An un-ranged `read` returns at most this many lines, so one call cannot flood the context.
const READ_LINES: usize = 400;

type RpcResult = Result<Value, (i64, String)>;

/// Answers one JSON-RPC message; `None` for notifications and responses.
pub async fn handle(b: &impl Backend, msg: &str) -> Option<String> {
    let v: Value = match serde_json::from_str(msg) {
        Ok(v) => v,
        Err(e) => {
            return Some(error(
                Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
            ));
        }
    };
    let Some(obj) = v.as_object() else {
        let m = "expected one JSON-RPC object (batches are not supported)";
        return Some(error(Value::Null, INVALID_REQUEST, m));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // We send no requests, so a result/error is stray: drop it.
        let is_response = obj.contains_key("result") || obj.contains_key("error");
        return (!is_response)
            .then(|| error(id.unwrap_or(Value::Null), INVALID_REQUEST, "missing method"));
    };
    let id = id?; // notifications (`notifications/initialized`, `…/cancelled`) need no answer
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    let out = match method {
        "initialize" => initialize(&params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(b.caps()) })),
        "tools/call" => call(b, params).await,
        _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
    };
    Some(match out {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        Err((code, m)) => error(id, code, &m),
    })
}

fn error(id: Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn initialize(params: &Value) -> RpcResult {
    let asked = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or((INVALID_PARAMS, "initialize: missing protocolVersion".into()))?;
    let version = PROTOCOL_VERSIONS
        .iter()
        .find(|v| **v == asked)
        .unwrap_or(&PROTOCOL_VERSIONS[0]);
    Ok(json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "hoard", "version": env!("CARGO_PKG_VERSION") },
    }))
}

/// Tool definitions this host can serve. Nothing is gated yet; `history` will need `caps.git`.
fn tools(_caps: Caps) -> Value {
    json!([
        {
            "name": "search",
            "description": "Search code and notes of all registered sources (keyword + identifier match). Use it first to find where something is defined, handled or explained; then `read` for more lines. Each hit is `[source] path:start-end symbol` followed by a snippet. Example: {\"query\": \"where is parse_args handled\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words, identifiers (getUserById, parse_args) or a question" },
                    "sources": { "type": "array", "items": { "type": "string" }, "description": "Only these source names (see `sources`); default all" },
                    "kind": { "type": "string", "enum": ["code", "knowledge", "all"], "description": "Default all" },
                    "include_tests": { "type": "boolean", "description": "Rank test files like other files; default false (tests down-ranked)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": "Max hits, default 10" }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "read",
            "description": "Read a file, or a line range, from a registered source. Use it after `search` to see more than the snippet. Paths are relative to the source root; only indexed files are served (not gitignored files, `.git/`, secrets or files over 1 MB). Example: {\"source\": \"my-app\", \"path\": \"src/main.rs\", \"start\": 10, \"end\": 60}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Source name, as shown by `search` or `sources`" },
                    "path": { "type": "string", "description": "Relative to the source root, e.g. src/main.rs" },
                    "start": { "type": "integer", "minimum": 1, "description": "First line (1-based), default 1" },
                    "end": { "type": "integer", "minimum": 1, "description": "Last line (inclusive), default end of file. Without start and end, at most 400 lines are returned" }
                },
                "required": ["source", "path"],
                "additionalProperties": false
            }
        },
        {
            "name": "sources",
            "description": "List registered sources with kind, root and index counts. Use it to learn source names for `search` and `read`, or to check whether anything is indexed. Example: {}",
            "inputSchema": { "type": "object", "additionalProperties": false }
        }
    ])
}

#[derive(Deserialize)]
struct CallParams {
    name: String,
    #[serde(default)]
    arguments: Option<Value>,
}

async fn call(b: &impl Backend, params: Value) -> RpcResult {
    let p: CallParams =
        serde_json::from_value(params).map_err(|e| (INVALID_PARAMS, format!("tools/call: {e}")))?;
    let args = p.arguments.unwrap_or_else(|| json!({}));
    let out = match p.name.as_str() {
        "search" => search(b, args).await,
        "read" => read(b, args).await,
        "sources" => sources(b).await,
        other => return Err((INVALID_PARAMS, format!("unknown tool: {other}"))),
    };
    // Tool failures go to the model as results so it can correct itself.
    let (text, is_error) = match out {
        Ok(t) => (t, false),
        Err(e) => (e, true),
    };
    Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
}

fn parse<T: for<'de> Deserialize<'de>>(tool: &str, args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("{tool}: invalid arguments: {e}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum KindArg {
    Code,
    Knowledge,
    All,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    sources: Vec<String>,
    kind: Option<KindArg>,
    #[serde(default)]
    include_tests: bool,
    limit: Option<u64>,
}

async fn search(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: SearchArgs = parse("search", args)?;
    if a.query.trim().is_empty() {
        return Err("search: query is empty".into());
    }
    // Not echoed: the query may be huge.
    if a.query.len() > MAX_QUERY_BYTES {
        return Err(format!(
            "search: query is over {MAX_QUERY_BYTES} bytes; use a few words or identifiers"
        ));
    }
    let p = SearchParams {
        query: a.query,
        sources: a.sources,
        kind: match a.kind {
            Some(KindArg::Code) => Some(SourceKind::Code),
            Some(KindArg::Knowledge) => Some(SourceKind::Knowledge),
            Some(KindArg::All) | None => None,
        },
        include_tests: a.include_tests,
        limit: a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize,
    };
    let files = b.search(&p).await?;
    if !files.is_empty() {
        return Ok(format_hits(&files));
    }
    let srcs = b.sources().await?;
    Ok(if srcs.is_empty() {
        "No sources registered. Run `hoard add <path>` and `hoard index` in a terminal.".into()
    } else if srcs.iter().all(|s| s.indexed.is_none_or(|(f, _)| f == 0)) {
        "Nothing is indexed yet. Run `hoard index` in a terminal, then search again.".into()
    } else {
        format!("No results for {:?}.", p.query)
    })
}

fn format_hits(files: &[FileHits]) -> String {
    let mut out = String::new();
    for f in files {
        for h in &f.hits {
            out += &format!("[{}] {}", f.source, h.loc);
            if let Some(sym) = &h.symbol {
                out += &format!(" {sym}");
            }
            out += "\n";
            out += h.snippet.trim_end();
            out += "\n\n";
        }
    }
    out.truncate(out.trim_end().len());
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    source: String,
    path: String,
    start: Option<u32>,
    end: Option<u32>,
}

async fn read(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: ReadArgs = parse("read", args)?;
    let text = b.read(&a.source, &a.path, a.start, a.end).await?;
    if a.start.is_some() || a.end.is_some() {
        return Ok(text);
    }
    match text.match_indices('\n').nth(READ_LINES - 1) {
        Some((cut, _)) if cut + 1 < text.len() => Ok(format!(
            "{}\n[truncated at line {READ_LINES} of {}; pass start/end for more]",
            &text[..cut],
            text.lines().count()
        )),
        _ => Ok(text),
    }
}

async fn sources(b: &impl Backend) -> Result<String, String> {
    let srcs = b.sources().await?;
    if srcs.is_empty() {
        return Ok("No sources registered. Run `hoard add <path>` in a terminal.".into());
    }
    Ok(srcs
        .iter()
        .map(|s| {
            let counts = match s.indexed {
                Some((files, chunks)) => format!("{files} files, {chunks} chunks"),
                None => "not indexed".into(),
            };
            format!("{} ({}) {}: {counts}", s.name, s.kind.as_str(), s.root)
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::SourceInfo;
    use crate::rank::Hit;

    struct Fake {
        indexed: bool,
    }

    impl Backend for Fake {
        async fn search(&self, p: &SearchParams) -> Result<Vec<FileHits>, String> {
            if p.query == "boom" {
                return Err("index: broken".into());
            }
            if !self.indexed {
                return Ok(vec![]);
            }
            Ok(vec![FileHits {
                source: "app".into(),
                path: "src/a.rs".into(),
                hits: vec![Hit {
                    loc: "src/a.rs:3-5".into(),
                    symbol: Some("parse_args".into()),
                    score: 1.0,
                    snippet: format!("fn parse_args() {{}} // limit={}\n", p.limit),
                }],
            }])
        }
        async fn read(
            &self,
            source: &str,
            path: &str,
            start: Option<u32>,
            _end: Option<u32>,
        ) -> Result<String, String> {
            match source {
                "app" if path.starts_with("lines") => {
                    let n: usize = path[5..].parse().unwrap();
                    Ok((1..=n).map(|i| format!("l{i}\n")).collect())
                }
                "app" => Ok(format!("{path} from {}", start.unwrap_or(1))),
                _ => Err(format!("no source named {source}")),
            }
        }
        async fn sources(&self) -> Result<Vec<SourceInfo>, String> {
            Ok(vec![SourceInfo {
                name: "app".into(),
                kind: SourceKind::Code,
                root: "/r/app".into(),
                indexed: self.indexed.then_some((1, 2)),
            }])
        }
        fn caps(&self) -> Caps {
            Caps {
                git: false,
                fs: true,
            }
        }
    }

    fn rpc_with(b: &Fake, msg: Value) -> Option<Value> {
        pollster::block_on(handle(b, &msg.to_string())).map(|s| serde_json::from_str(&s).unwrap())
    }

    fn rpc(msg: Value) -> Value {
        rpc_with(&Fake { indexed: true }, msg).unwrap()
    }

    fn req(method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    fn call_tool(b: &Fake, name: &str, args: Value) -> (String, bool) {
        let r = rpc_with(
            b,
            req("tools/call", json!({ "name": name, "arguments": args })),
        )
        .unwrap();
        let res = &r["result"];
        (
            res["content"][0]["text"].as_str().unwrap().to_string(),
            res["isError"].as_bool().unwrap(),
        )
    }

    #[test]
    fn initialize_negotiates_version() {
        let init = |v: &str| {
            rpc(req(
                "initialize",
                json!({ "protocolVersion": v, "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }),
            ))
        };
        let r = init("2025-06-18");
        assert_eq!(r["id"], 7);
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "hoard");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert_eq!(
            init("1999-01-01")["result"]["protocolVersion"],
            PROTOCOL_VERSIONS[0]
        );
        assert_eq!(
            rpc(req("initialize", json!({})))["error"]["code"],
            INVALID_PARAMS
        );
    }

    #[test]
    fn notifications_and_responses_get_no_answer() {
        let b = Fake { indexed: true };
        let n = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert!(rpc_with(&b, n).is_none());
        assert!(rpc_with(&b, json!({ "jsonrpc": "2.0", "id": 1, "result": {} })).is_none());
        assert_eq!(rpc(req("ping", Value::Null))["result"], json!({}));
    }

    #[test]
    fn tools_list_has_the_three_tools() {
        let r = rpc(req("tools/list", json!({})));
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["search", "read", "sources"]);
        for t in r["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object");
            assert!(t["description"].as_str().unwrap().contains("Example"));
        }
    }

    #[test]
    fn protocol_errors() {
        let code = |v: &Value| v["error"]["code"].as_i64().unwrap();
        assert_eq!(
            code(&rpc(req("resources/list", json!({})))),
            METHOD_NOT_FOUND
        );
        assert_eq!(
            code(&rpc(req("server/discover", json!({})))),
            METHOD_NOT_FOUND
        );
        assert_eq!(
            code(&rpc(req("tools/call", json!({ "arguments": {} })))),
            INVALID_PARAMS
        );
        let unknown = rpc(req("tools/call", json!({ "name": "history" })));
        assert_eq!(code(&unknown), INVALID_PARAMS);
        let b = Fake { indexed: true };
        let parse = pollster::block_on(handle(&b, "{not json")).unwrap();
        assert!(
            parse.contains("-32700") && parse.contains("\"id\":null"),
            "{parse}"
        );
        assert_eq!(code(&rpc(json!([1, 2]))), INVALID_REQUEST);
    }

    #[test]
    fn search_formats_hits_and_clamps_limit() {
        let b = Fake { indexed: true };
        let (text, err) = call_tool(&b, "search", json!({ "query": "parse_args", "limit": 99 }));
        assert!(!err);
        assert_eq!(
            text,
            "[app] src/a.rs:3-5 parse_args\nfn parse_args() {} // limit=20"
        );
        let (text, _) = call_tool(&b, "search", json!({ "query": "x" }));
        assert!(text.ends_with("limit=10"), "{text}");
    }

    #[test]
    fn tool_failures_are_results_with_is_error() {
        let b = Fake { indexed: true };
        let (text, err) = call_tool(&b, "search", json!({ "query": "boom" }));
        assert!(err && text.contains("broken"), "{text}");
        let (text, err) = call_tool(&b, "search", json!({}));
        assert!(err && text.contains("query"), "{text}");
        let (text, err) = call_tool(&b, "search", json!({ "query": "x", "lang": "rust" }));
        assert!(err && text.contains("lang"), "{text}");
        let (text, err) = call_tool(&b, "search", json!({ "query": "x", "kind": "docs" }));
        assert!(err && text.contains("docs"), "{text}");
        let (text, err) = call_tool(&b, "read", json!({ "source": "nope", "path": "a" }));
        assert!(err && text.contains("no source named nope"), "{text}");
        let (text, err) = call_tool(
            &b,
            "read",
            json!({ "source": "app", "path": "a", "start": 3 }),
        );
        assert!(!err);
        assert_eq!(text, "a from 3");
    }

    #[test]
    fn huge_query_is_refused_fast_without_echo() {
        let b = Fake { indexed: true };
        let q = "zebra ".repeat(200 * 1024 / 6);
        let t = std::time::Instant::now();
        let (text, err) = call_tool(&b, "search", json!({ "query": q }));
        assert!(t.elapsed().as_secs() < 1);
        assert!(err && text.contains("1024 bytes"), "{text}");
        assert!(!text.contains("zebra") && text.len() < 200, "{text}");
        let (_, err) = call_tool(&b, "search", json!({ "query": "x".repeat(1024) }));
        assert!(!err);
    }

    #[test]
    fn unranged_read_is_capped_at_400_lines() {
        let b = Fake { indexed: true };
        let read = |args: Value| call_tool(&b, "read", args).0;
        let t = read(json!({ "source": "app", "path": "lines1000" }));
        assert_eq!(t.lines().count(), 401);
        assert!(t.ends_with("\nl400\n[truncated at line 400 of 1000; pass start/end for more]"));
        assert!(!t.contains("l401"));
        // Exactly 400 lines, or an explicit range: unchanged.
        let t = read(json!({ "source": "app", "path": "lines400" }));
        assert!(t.ends_with("l400\n") && !t.contains("truncated"));
        let t = read(json!({ "source": "app", "path": "lines1000", "start": 1 }));
        assert_eq!(t.lines().count(), 1000);
    }

    #[test]
    fn empty_index_hints_hoard_index() {
        let b = Fake { indexed: false };
        let (text, err) = call_tool(&b, "search", json!({ "query": "x" }));
        assert!(!err && text.contains("hoard index"), "{text}");
        let (text, _) = call_tool(&b, "sources", Value::Null);
        assert_eq!(text, "app (code) /r/app: not indexed");
    }
}
