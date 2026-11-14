//! MCP over JSON-RPC 2.0, transport-free: one message in, at most one message out.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{SourceKind, Symbol};
use crate::notes::{self, Prompt};
use crate::ports::{Backend, Caps, History, ProposeParams, SearchParams};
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
const INTERNAL_ERROR: i64 = -32603;

pub(crate) const DEFAULT_LIMIT: u64 = 10;
pub(crate) const MAX_LIMIT: u64 = 20;
/// Longer queries are refused before analysis; no real question needs more.
pub(crate) const MAX_QUERY_BYTES: usize = 1024;
/// An un-ranged `read` returns at most this many lines, so one call cannot flood the context.
const READ_LINES: usize = 400;
const DEFAULT_REFS: u64 = 50;
const MAX_REFS: u64 = 200;
/// Repo map size when `outline` gets no path (~6 KB of text).
const MAP_TOKENS: usize = 1500;
/// Most a file outline returns (~16 KB of text), besides [`READ_LINES`].
const OUTLINE_TOKENS: usize = 4000;
/// Most of a note body `prompts/get` returns (~8k tokens).
const PROMPT_CHARS: usize = 32_000;
const MAX_HISTORY: u64 = 50;
const MAX_REASON_BYTES: usize = 4096;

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
        "initialize" => initialize(b, &params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools(b.caps()) })),
        "tools/call" => call(b, params).await,
        "prompts/list" => prompt_list(b).await,
        "prompts/get" => prompt_get(b, &params).await,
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

fn initialize(b: &impl Backend, params: &Value) -> RpcResult {
    if let Some(name) = params.pointer("/clientInfo/name").and_then(Value::as_str) {
        b.set_client(name);
    }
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
        "capabilities": { "tools": {}, "prompts": {} },
        "serverInfo": { "name": "hoard", "version": env!("CARGO_PKG_VERSION") },
    }))
}

/// Tool definitions this host can serve: `history` and `propose` need `caps.git`.
fn tools(caps: Caps) -> Value {
    let mut tools = json!([
        {
            "name": "search",
            "description": "Search code and notes of all registered sources (keyword, identifier and, when embeddings are on, meaning). Use it first to find where something is defined, handled or explained; then `read` for more lines. Each hit is `[source] path:start-end symbol` followed by a snippet. Constants and config values match by name; to find a limit or default, search where it is used or call `references` on the function that takes it. Example: {\"query\": \"where is parse_args handled\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words, identifiers (getUserById, parse_args) or a question" },
                    "sources": { "type": "array", "items": { "type": "string" }, "description": "Only these source names (see `sources`); default all" },
                    "kind": { "type": "string", "enum": ["code", "knowledge", "all"], "description": "Kind of source to search: code = registered code repos (including their docs), knowledge = note/document sources, all = both (default)" },
                    "include_tests": { "type": "boolean", "description": "Rank test files like other files; default false (tests down-ranked)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": "Max hits, default 10" },
                    "expand": { "type": "boolean", "description": "Also return each hit's neighbouring chunks and its file header, within the same size budget; default false" }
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
            "name": "symbol",
            "description": "Find where a name is defined (functions, methods, classes, structs, traits, interfaces, types, modules). Use it when you know an identifier and want its definition; more exact than `search`. Exact matches first; if none, similar names (case-insensitive prefix/contains), marked fuzzy. Each hit is `[source] path:start-end kind name`, then the signature line and doc comment. Example: {\"name\": \"parse_args\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "One identifier, e.g. parse_args or UserService (not Type.method)" },
                    "source": { "type": "string", "description": "Only this source; default all" }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "references",
            "description": "Find the lines that use a name, grouped by file, each with its enclosing function; tests omitted unless include_tests. Name-match only. Use it before changing a function, to see its callers; same-named symbols are not told apart. Example: {\"name\": \"parse_args\", \"source\": \"my-app\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "One identifier, e.g. parse_args" },
                    "source": { "type": "string", "description": "Only this source; default all" },
                    "include_tests": { "type": "boolean", "description": "Also list uses in test files and Rust `mod tests` (marked [test]); default false (only counted)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_REFS, "description": "Max references, default 50" }
                },
                "required": ["name"],
                "additionalProperties": false
            }
        },
        {
            "name": "outline",
            "description": "With `path`: the definitions of one file in line order, nested, as `start-end kind signature`. Without `path`: a repo map of the source, its most-referenced definitions grouped by file (about 1500 tokens). Use the repo map first in an unfamiliar codebase, and a file outline before reading a big file. Example: {\"source\": \"my-app\", \"path\": \"src/main.rs\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Source name, as shown by `sources`" },
                    "path": { "type": "string", "description": "Relative to the source root; omit for the repo map" }
                },
                "required": ["source"],
                "additionalProperties": false
            }
        },
        {
            "name": "note",
            "description": "Read a knowledge note (any indexed markdown file) by path or title: its frontmatter (title, type, tags, ...), links, backlinks (files linking to it) and body. Use it after `search` finds a note, or to follow links between notes. Example: {\"title\": \"Deploy steps\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Source name; default all" },
                    "path": { "type": "string", "description": "Relative to the source root, e.g. docs/deploy.md" },
                    "title": { "type": "string", "description": "Note title (case-insensitive); used when no path is given" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "sources",
            "description": "List registered sources with kind, root and index counts, and the tone guides (MCP prompts `tone/<name>`) for writing texts. Use it to learn source names for `search` and `read`, to check whether anything is indexed, or to pick a tone. Example: {}",
            "inputSchema": { "type": "object", "additionalProperties": false }
        }
    ]);
    if caps.git {
        let list = tools.as_array_mut().expect("array");
        let [history, propose] = git_tools();
        // Spec order: ... outline, history, note, propose, sources.
        list.insert(5, history);
        list.insert(7, propose);
    }
    tools
}

fn git_tools() -> [Value; 2] {
    [
        json!({
            "name": "history",
            "description": "git history of an indexed file: the last commits touching the whole file (hash, date-time, author, subject); with start/end, also blame for those lines — who last changed this code. Use it to learn why code looks the way it does, or who to ask. Only for sources that are git repositories. Example: {\"source\": \"my-app\", \"path\": \"src/main.rs\", \"start\": 10, \"end\": 40}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Source name, as shown by `sources`" },
                    "path": { "type": "string", "description": "Relative to the source root, e.g. src/main.rs" },
                    "start": { "type": "integer", "minimum": 1, "description": "First line to blame (1-based); at most 400 lines per call" },
                    "end": { "type": "integer", "minimum": 1, "description": "Last line to blame (inclusive); default start" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_HISTORY, "description": "Max commits, default 10" }
                },
                "required": ["source", "path"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "propose",
            "description": "Propose a new or updated markdown note: a note, decision, gotcha, how-to or tone guide you learned while working. Proposals are reviewed by a human (`hoard review`) before they land; until then nothing on the main branch or in search changes. The kb source starts empty and fills as proposals are approved. Send the whole file as `content`, or a unified diff as `patch`. Example: {\"path\": \"gotchas/sqlite-wal.md\", \"content\": \"---\\ntype: gotcha\\n---\\n# WAL switch races\\n...\", \"reason\": \"Found while debugging startup\"}",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "A writable knowledge source; default kb (Hoard's own knowledge base)" },
                    "path": { "type": "string", "description": "Relative .md path inside the source, e.g. decisions/use-sqlite.md" },
                    "content": { "type": "string", "description": "The whole new file (max 256 KB)" },
                    "patch": { "type": "string", "description": "Unified diff against the current file, instead of content; paths relative to the source root" },
                    "reason": { "type": "string", "description": "Why: what you learned or what was wrong; shown to the reviewer and kept in git history" }
                },
                "required": ["path", "reason"],
                "additionalProperties": false
            }
        }),
    ]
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
        "symbol" => symbol(b, args).await,
        "references" => references(b, args).await,
        "outline" => outline(b, args).await,
        "note" => note(b, args).await,
        "history" if b.caps().git => history(b, args).await,
        "propose" if b.caps().git => propose(b, args).await,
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
    #[serde(default)]
    expand: bool,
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
        expand: a.expand,
    };
    let files = b.search(&p).await?;
    let srcs = b.sources().await?;
    // Only sources this search covers, still empty because the background index is on them.
    let pending: Vec<String> = srcs
        .iter()
        .filter(|s| s.indexing && s.indexed.is_none_or(|(f, _)| f == 0))
        .filter(|s| p.sources.is_empty() || p.sources.contains(&s.name))
        .filter(|s| p.kind.is_none_or(|k| k == s.kind))
        .map(|s| format!("{} (0 files yet)", s.name))
        .collect();
    let note = (!pending.is_empty()).then(|| {
        format!(
            "partial: {}; being indexed in the background, search again shortly",
            pending.join(", ")
        )
    });
    if !files.is_empty() {
        return Ok(match note {
            Some(n) => format!(
                "{n}

{}",
                format_hits(&files)
            ),
            None => format_hits(&files),
        });
    }
    if let Some(n) = note {
        return Ok(n);
    }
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
    Ok(cap_lines(text))
}

/// At most [`READ_LINES`] lines, then a note pointing at `start`/`end`.
fn cap_lines(text: String) -> String {
    match text.match_indices('\n').nth(READ_LINES - 1) {
        Some((cut, _)) if cut + 1 < text.len() => format!(
            "{}\n[truncated at line {READ_LINES} of {}; pass start/end for more]",
            &text[..cut],
            text.lines().count()
        ),
        _ => text,
    }
}

async fn sources(b: &impl Backend) -> Result<String, String> {
    let srcs = b.sources().await?;
    if srcs.is_empty() {
        return Ok("No sources registered. Run `hoard add <path>` in a terminal.".into());
    }
    let mut out = srcs
        .iter()
        .map(|s| {
            let counts = match s.indexed {
                Some((files, chunks)) => format!("{files} files, {chunks} chunks"),
                None => "not indexed".into(),
            };
            let kb = if s.name == "kb" {
                " (Hoard's knowledge base; proposals land here)"
            } else {
                ""
            };
            format!("{} ({}) {}: {counts}{kb}", s.name, s.kind.as_str(), s.root)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let tones: Vec<Prompt> = notes::prompts(&b.prompt_notes().await?)
        .into_iter()
        .filter(|p| p.kind == "tone")
        .collect();
    if !tones.is_empty() {
        out += "\n\nTone guides (MCP prompts; fetch one before writing a text):";
        for t in tones {
            out += &format!(
                "\n{} [{}] applies to: {}",
                t.name,
                t.source,
                t.applies_to.join(", ")
            );
            if t.default {
                out += " (default)";
            }
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteArgs {
    source: Option<String>,
    path: Option<String>,
    title: Option<String>,
}

async fn note(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: NoteArgs = parse("note", args)?;
    // Stored paths use `/`; accept `\` as `read` does.
    let path = a.path.map(|p| p.replace('\\', "/"));
    let title = a.title.as_deref().map(str::trim).filter(|t| !t.is_empty());
    let what = match (&path, title) {
        (Some(p), _) => format!("at {p}"),
        (None, Some(t)) => format!("titled {t:?}"),
        (None, None) => return Err("note: pass a path or a title".into()),
    };
    let title = if path.is_some() { None } else { title };
    let mut hits = b.notes(a.source.as_deref(), path.as_deref(), title).await?;
    let h = match hits.len() {
        0 => return Err(format!("note: no indexed note {what}")),
        1 => hits.remove(0),
        _ => {
            let list: Vec<String> = hits
                .iter()
                .map(|h| format!("[{}] {}", h.source, h.path))
                .collect();
            return Err(format!(
                "note: several notes {what}; pass source and path:\n{}",
                list.join("\n")
            ));
        }
    };
    let n = &h.note;
    let mut out = format!(
        "[{}] {}\ntitle: {}\ntype: {}",
        h.source, h.path, n.title, n.kind
    );
    if !n.tags.is_empty() {
        out += &format!("\ntags: {}", n.tags.join(", "));
    }
    for (k, v) in n
        .meta
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "title" | "type" | "tags"))
    {
        out += &format!(
            "\n{k}: {}",
            v.as_str().map_or_else(|| v.to_string(), str::to_string)
        );
    }
    if !n.links.is_empty() {
        out += &format!("\nlinks: {}", n.links.join(", "));
    }
    let back = b.backlinks(&h.source, &h.path).await?;
    out += &format!(
        "\nbacklinks: {}",
        if back.is_empty() {
            "none".into()
        } else {
            back.join(", ")
        }
    );
    let text = b.read(&h.source, &h.path, None, None).await?;
    out += &format!("\n\n{}", cap_lines(notes::split(&text).1.to_string()));
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    source: String,
    path: String,
    start: Option<u32>,
    end: Option<u32>,
    limit: Option<u64>,
}

async fn history(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: HistoryArgs = parse("history", args)?;
    // Stored paths use `/`; accept `\` as `read` does.
    let path = a.path.replace('\\', "/");
    let lines = match (a.start, a.end) {
        (None, None) => None,
        (s, e) => {
            let s = s.unwrap_or(1);
            let e = e.unwrap_or(s);
            if s == 0 || e < s {
                return Err(format!("history: bad range {s}-{e}"));
            }
            if (e - s) as usize >= READ_LINES {
                return Err(format!("history: blame at most {READ_LINES} lines at once"));
            }
            Some((s, e))
        }
    };
    let limit = a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_HISTORY) as usize;
    let h = b.history(&a.source, &path, lines, limit).await?;
    Ok(format_history(&a.source, &path, lines, &h))
}

fn format_history(source: &str, path: &str, lines: Option<(u32, u32)>, h: &History) -> String {
    let line = |c: &crate::ports::Commit| {
        let hash: String = c.hash.chars().take(8).collect();
        format!("{hash} {} {}: {}", c.date, c.author, c.subject)
    };
    let mut out = if h.log.is_empty() {
        format!("[{source}] {path}: no commits touch this file (untracked or new)")
    } else {
        format!(
            "[{source}] {path}: last {} commits, newest first",
            h.log.len()
        )
    };
    for c in &h.log {
        out += &format!("\n{}", line(c));
    }
    if let Some((s, e)) = lines {
        out += &format!("\n\nblame {s}-{e}:");
        for r in &h.blame {
            let span = if r.start == r.end {
                r.start.to_string()
            } else {
                format!("{}-{}", r.start, r.end)
            };
            out += &format!("\n{span} {}", line(&r.commit));
        }
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposeArgs {
    source: Option<String>,
    path: String,
    content: Option<String>,
    patch: Option<String>,
    reason: String,
}

async fn propose(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: ProposeArgs = parse("propose", args)?;
    let path = notes::proposal_path(&a.path).map_err(|e| format!("propose: {e}"))?;
    let reason = a.reason.trim();
    if reason.is_empty() || reason.len() > MAX_REASON_BYTES {
        return Err(format!(
            "propose: give a reason (1 to {MAX_REASON_BYTES} bytes)"
        ));
    }
    let body = match (&a.content, &a.patch) {
        (Some(c), None) => c,
        (None, Some(p)) => p,
        _ => return Err("propose: pass exactly one of content and patch".into()),
    };
    if body.len() > notes::MAX_PROPOSAL_BYTES {
        return Err(format!(
            "propose: larger than {} KB",
            notes::MAX_PROPOSAL_BYTES / 1024
        ));
    }
    let p = ProposeParams {
        source: a.source.unwrap_or_else(|| "kb".into()),
        path,
        content: a.content,
        patch: a.patch,
        reason: reason.into(),
    };
    let r = b.propose(&p).await?;
    Ok(if r.applied {
        format!(
            "Committed [{}] {} to the default branch (auto_approve source; proposal {}). It is searchable once re-indexed.",
            p.source, p.path, r.id
        )
    } else {
        let held = r
            .held
            .map(|why| format!(" was not auto-applied ({why}) and"))
            .unwrap_or_default();
        format!(
            "Proposal {} for [{}] {}{held} is waiting for human review (`hoard review show {}`). Nothing on the main branch or in search changes until it is approved.",
            r.id, p.source, p.path, r.id
        )
    })
}

async fn prompt_list(b: &impl Backend) -> RpcResult {
    let notes = b.prompt_notes().await.map_err(|e| (INTERNAL_ERROR, e))?;
    let list: Vec<Value> = notes::prompts(&notes)
        .into_iter()
        .map(|p| json!({ "name": p.name, "description": p.description, "arguments": [] }))
        .collect();
    Ok(json!({ "prompts": list }))
}

async fn prompt_get(b: &impl Backend, params: &Value) -> RpcResult {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((INVALID_PARAMS, "prompts/get: missing name".into()))?;
    let notes = b.prompt_notes().await.map_err(|e| (INTERNAL_ERROR, e))?;
    let p = notes::prompts(&notes)
        .into_iter()
        .find(|p| p.name == name)
        .ok_or((INVALID_PARAMS, format!("unknown prompt: {name}")))?;
    let text = b
        .read(&p.source, &p.path, None, None)
        .await
        .map_err(|e| (INTERNAL_ERROR, e))?;
    let mut body = notes::split(&text).1.trim().to_string();
    if body.len() > PROMPT_CHARS {
        body.truncate(body.floor_char_boundary(PROMPT_CHARS));
        body += &format!(
            "\n[truncated; the rest via `read` {{\"source\": \"{}\", \"path\": \"{}\"}}]",
            p.source, p.path
        );
    }
    Ok(json!({
        "description": p.description,
        "messages": [{ "role": "user", "content": { "type": "text", "text": body } }],
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SymbolArgs {
    name: String,
    source: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefsArgs {
    name: String,
    source: Option<String>,
    #[serde(default)]
    include_tests: bool,
    limit: Option<u64>,
}

fn check_name(tool: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 200 || name.contains(char::is_whitespace) {
        return Err(format!("{tool}: name must be one identifier"));
    }
    Ok(())
}

async fn symbol(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: SymbolArgs = parse("symbol", args)?;
    check_name("symbol", &a.name)?;
    let limit = DEFAULT_LIMIT as usize;
    let mut hits = b.symbol(&a.name, a.source.as_deref(), limit + 1).await?;
    let more = hits.len() > limit;
    hits.truncate(limit);
    if hits.is_empty() {
        return Ok(format!(
            "No definition named {:?}. Try `search` (it also matches text and comments).",
            a.name
        ));
    }
    let mut out = if hits[0].fuzzy {
        format!(
            "No exact definition of {:?}; similar names (fuzzy):\n\n",
            a.name
        )
    } else {
        String::new()
    };
    for h in &hits {
        let s = &h.symbol;
        out += &format!(
            "[{}] {}:{}-{} {} {}",
            h.source, h.path, s.start_line, s.end_line, s.kind, s.name
        );
        if let Some(p) = &s.parent {
            out += &format!(" (in {p})");
        }
        out += &format!("\n{}\n", s.signature);
        if let Some(d) = &s.doc {
            out += &format!("doc: {d}\n");
        }
        out += "\n";
    }
    if more {
        out += &format!(
            "[more than {limit} definitions; pass `source`, or `outline` the file you expect]"
        );
    }
    out.truncate(out.trim_end().len());
    Ok(out)
}

async fn references(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: RefsArgs = parse("references", args)?;
    check_name("references", &a.name)?;
    let limit = a.limit.unwrap_or(DEFAULT_REFS).clamp(1, MAX_REFS) as usize;
    let (mut refs, in_tests) = b
        .references(&a.name, a.source.as_deref(), a.include_tests, limit + 1)
        .await?;
    let tests_note =
        (in_tests > 0).then(|| format!("+{in_tests} in tests (pass include_tests to list them)"));
    if refs.is_empty() {
        return Ok(match tests_note {
            Some(t) => format!("No references to {:?} outside tests; {t}.", a.name),
            None => format!("No references to {:?}.", a.name),
        });
    }
    let more = refs.len() > limit;
    refs.truncate(limit);
    let mut out = format!(
        "{}{} references to {} (confidence: name-match; same-named symbols are not told apart)",
        if more { "First " } else { "" },
        refs.len(),
        a.name
    );
    if let Some(t) = &tests_note {
        out += &format!("; {t}");
    }
    let mut last: Option<(&str, &str)> = None;
    for r in &refs {
        if last != Some((&r.source, &r.path)) {
            out += &format!("\n[{}] {}", r.source, r.path);
            last = Some((&r.source, &r.path));
        }
        out += &format!("\n  {}", r.line);
        if r.test {
            out += " [test]";
        }
        if let Some(e) = &r.enclosing {
            out += &format!(" in {e}");
        }
        out += &format!(": {}", r.ctx);
    }
    if more {
        out += &format!("\n[more; pass a higher limit (max {MAX_REFS}) or a source]");
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutlineArgs {
    source: String,
    path: Option<String>,
}

async fn outline(b: &impl Backend, args: Value) -> Result<String, String> {
    let a: OutlineArgs = parse("outline", args)?;
    let Some(path) = a.path else {
        let map = b.repo_map(&a.source, MAP_TOKENS).await?;
        return Ok(if map.is_empty() {
            format!("No definitions indexed in {}.", a.source)
        } else {
            format!(
                "[{}] repo map (most-referenced definitions)\n{}",
                a.source,
                map.trim_end()
            )
        });
    };
    // Stored paths use `/`; accept `\` as `read` does.
    let path = path.replace('\\', "/");
    let syms = b.outline(&a.source, &path).await?;
    if syms.is_empty() {
        return Ok(format!("[{}] {path}: no definitions found", a.source));
    }
    Ok(format!("[{}] {path}\n{}", a.source, format_outline(&syms)))
}

/// One line per symbol, indented by how many earlier symbols' ranges enclose it; at most
/// [`READ_LINES`] lines and [`OUTLINE_TOKENS`], then a note pointing at the rest.
fn format_outline(syms: &[Symbol]) -> String {
    let mut open: Vec<u32> = Vec::new();
    let mut lines = Vec::new();
    let mut chars = 0;
    for (i, s) in syms.iter().enumerate() {
        while open.last().is_some_and(|&end| end < s.start_line) {
            open.pop();
        }
        let mut l = format!(
            "{}{}-{} {} {}",
            "  ".repeat(open.len()),
            s.start_line,
            s.end_line,
            s.kind,
            s.signature
        );
        if let (true, Some(p)) = (open.is_empty(), &s.parent) {
            l += &format!(" (in {p})");
        }
        chars += l.len() + 1;
        if lines.len() == READ_LINES || chars > OUTLINE_TOKENS * 4 {
            let rest = &syms[i..];
            let end = rest.iter().map(|s| s.end_line).max().unwrap_or(s.end_line);
            lines.push(format!(
                "[{} more definitions; read lines {}-{end}]",
                rest.len(),
                s.start_line
            ));
            break;
        }
        lines.push(l);
        open.push(s.end_line);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{NoteHit, RefHit, SourceInfo, SymbolHit};
    use crate::rank::Hit;

    fn sym(name: &str, parent: Option<&str>, start: u32, end: u32) -> Symbol {
        Symbol {
            name: name.into(),
            kind: "function".into(),
            parent: parent.map(Into::into),
            signature: format!("fn {name}() {{"),
            start_line: start,
            end_line: end,
            doc: (name == "parse_args").then(|| "Parses args.".into()),
        }
    }

    #[derive(Default)]
    struct Fake {
        indexed: bool,
        indexing: bool,
        git: bool,
        client: std::cell::RefCell<Option<String>>,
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
                    snippet: format!(
                        "fn parse_args() {{}} // limit={}{}\n",
                        p.limit,
                        if p.expand { " expand" } else { "" }
                    ),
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
                "app" if path.ends_with(".md") => {
                    Ok(format!("---\ntitle: x\n---\nbody of {path}\n"))
                }
                "app" => Ok(format!("{path} from {}", start.unwrap_or(1))),
                _ => Err(format!("no source named {source}")),
            }
        }
        async fn sources(&self) -> Result<Vec<SourceInfo>, String> {
            Ok(vec![
                SourceInfo {
                    name: "app".into(),
                    kind: SourceKind::Code,
                    root: "/r/app".into(),
                    indexed: self.indexed.then_some((1, 2)),
                    indexing: self.indexing,
                },
                // Empty, and already done by the background index.
                SourceInfo {
                    name: "kb".into(),
                    kind: SourceKind::Knowledge,
                    root: "/h/kb".into(),
                    indexed: Some((0, 0)),
                    indexing: false,
                },
            ])
        }
        async fn symbol(
            &self,
            name: &str,
            _source: Option<&str>,
            limit: usize,
        ) -> Result<Vec<SymbolHit>, String> {
            Ok(match name {
                "parse_args" | "parse" => vec![SymbolHit {
                    source: "app".into(),
                    path: "src/a.rs".into(),
                    symbol: sym("parse_args", Some("Cli"), 3, 5),
                    fuzzy: name == "parse",
                }],
                "many" => (0..limit as u32)
                    .map(|i| SymbolHit {
                        source: "app".into(),
                        path: format!("f{i}.rs"),
                        symbol: sym("many", None, 1, 2),
                        fuzzy: false,
                    })
                    .collect(),
                _ => vec![],
            })
        }
        async fn references(
            &self,
            name: &str,
            _source: Option<&str>,
            include_tests: bool,
            limit: usize,
        ) -> Result<(Vec<RefHit>, usize), String> {
            let all = [
                ("src/a.rs", 9, Some("Cli::run"), false),
                ("src/a.rs", 12, None, false),
                ("tests/b.rs", 1, Some("t"), true),
            ];
            let all = all.iter().filter(|r| name != "only_tests" || r.3);
            let omitted = if include_tests {
                0
            } else {
                all.clone().filter(|r| r.3).count()
            };
            let hits = all
                .filter(|r| include_tests || !r.3)
                .take(limit)
                .map(|&(p, line, e, test)| RefHit {
                    source: "app".into(),
                    path: p.into(),
                    line,
                    ctx: format!("call{line}()"),
                    enclosing: e.map(Into::into),
                    test,
                })
                .collect();
            Ok((hits, omitted))
        }
        async fn outline(&self, _source: &str, path: &str) -> Result<Vec<Symbol>, String> {
            match path {
                "src/a.rs" => Ok(vec![
                    sym("Cli", None, 1, 10),
                    sym("parse_args", Some("Cli"), 3, 5),
                    sym("main", None, 12, 14),
                ]),
                "big.rs" => Ok((1..=450)
                    .map(|i| sym("f", None, i * 2, i * 2 + 1))
                    .collect()),
                _ => Err(format!("app: {path} is not indexed")),
            }
        }
        async fn repo_map(&self, _source: &str, budget: usize) -> Result<String, String> {
            Ok(format!("src/a.rs\n  fn main() {budget}\n"))
        }
        async fn notes(
            &self,
            _source: Option<&str>,
            path: Option<&str>,
            title: Option<&str>,
        ) -> Result<Vec<NoteHit>, String> {
            let hit = |p: &str| NoteHit {
                source: "app".into(),
                path: p.into(),
                note: notes::parse(
                    p,
                    "---\ntitle: Deploy\ntags: [ops]\nsources: [app]\n---\nSee [[Other]].\n",
                )
                .0,
            };
            Ok(match (path, title) {
                (Some("docs/deploy.md"), _) | (None, Some("deploy")) => vec![hit("docs/deploy.md")],
                (None, Some("dup")) => vec![hit("a.md"), hit("b.md")],
                _ => vec![],
            })
        }
        async fn backlinks(&self, _source: &str, path: &str) -> Result<Vec<String>, String> {
            Ok(vec![format!("links-to-{path}")])
        }
        async fn prompt_notes(&self) -> Result<Vec<NoteHit>, String> {
            if !self.indexed {
                return Ok(vec![]);
            }
            let hit = |p: &str, text: &str| NoteHit {
                source: "app".into(),
                path: p.into(),
                note: notes::parse(p, text).0,
            };
            Ok(vec![
                hit(
                    "skills/review/SKILL.md",
                    "---\ndescription: Reviews code\n---\n",
                ),
                hit(
                    "tones/press.md",
                    "---\ntype: tone\napplies_to: [press-release]\ndefault: true\n---\n",
                ),
            ])
        }
        async fn history(
            &self,
            _source: &str,
            _path: &str,
            lines: Option<(u32, u32)>,
            limit: usize,
        ) -> Result<History, String> {
            let c = |s: &str| crate::ports::Commit {
                hash: format!("{s}0123456789abcdef"),
                author: "Ann".into(),
                date: "2026-11-13 20:31".into(),
                subject: format!("subject {s} limit {limit}"),
            };
            Ok(History {
                log: vec![c("aaaa"), c("bbbb")],
                blame: lines
                    .map(|(s, e)| {
                        vec![
                            crate::ports::BlameRun {
                                start: s,
                                end: s,
                                commit: c("aaaa"),
                            },
                            crate::ports::BlameRun {
                                start: s + 1,
                                end: e,
                                commit: c("bbbb"),
                            },
                        ]
                    })
                    .unwrap_or_default(),
            })
        }
        async fn propose(&self, p: &ProposeParams) -> Result<crate::ports::Proposed, String> {
            Ok(crate::ports::Proposed {
                id: format!(
                    "{}:{}:{}",
                    self.client.borrow().as_deref().unwrap_or("-"),
                    p.path,
                    p.content.is_some()
                ),
                applied: p.source == "auto",
                held: None,
            })
        }
        async fn proposals(&self) -> Result<Vec<crate::model::Proposal>, String> {
            Ok(Vec::new())
        }
        async fn proposal_diff(
            &self,
            id: &str,
        ) -> Result<(crate::model::Proposal, String), String> {
            Err(format!("no proposal {id}"))
        }
        async fn approve(&self, id: &str) -> Result<String, String> {
            Err(format!("no proposal {id}"))
        }
        async fn reject(&self, id: &str) -> Result<(), String> {
            Err(format!("no proposal {id}"))
        }
        fn set_client(&self, name: &str) {
            *self.client.borrow_mut() = Some(name.into());
        }
        fn caps(&self) -> Caps {
            Caps {
                git: self.git,
                fs: true,
            }
        }
    }

    fn rpc_with(b: &Fake, msg: Value) -> Option<Value> {
        pollster::block_on(handle(b, &msg.to_string())).map(|s| serde_json::from_str(&s).unwrap())
    }

    fn rpc(msg: Value) -> Value {
        rpc_with(
            &Fake {
                indexed: true,
                ..Fake::default()
            },
            msg,
        )
        .unwrap()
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
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
        let n = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert!(rpc_with(&b, n).is_none());
        assert!(rpc_with(&b, json!({ "jsonrpc": "2.0", "id": 1, "result": {} })).is_none());
        assert_eq!(rpc(req("ping", Value::Null))["result"], json!({}));
    }

    #[test]
    fn tools_list_has_every_tool() {
        let r = rpc(req("tools/list", json!({})));
        let names: Vec<&str> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "search",
                "read",
                "symbol",
                "references",
                "outline",
                "note",
                "sources"
            ]
        );
        for t in r["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object");
            assert!(t["description"].as_str().unwrap().contains("Example"));
        }
        // Not listed, so not callable either.
        let r = rpc(req(
            "tools/call",
            json!({ "name": "history", "arguments": { "source": "app", "path": "a" } }),
        ));
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
    }

    fn git_fake() -> Fake {
        Fake {
            indexed: true,
            git: true,
            ..Fake::default()
        }
    }

    #[test]
    fn git_caps_add_history_and_propose() {
        let r = rpc_with(&git_fake(), req("tools/list", json!({}))).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "search",
                "read",
                "symbol",
                "references",
                "outline",
                "history",
                "note",
                "propose",
                "sources"
            ]
        );
        let propose = tools[7]["description"].as_str().unwrap();
        assert!(propose.contains("reviewed by a human") && propose.contains("tone guide"));
        assert!(propose.contains("kb source starts empty"), "{propose}");
        let history = tools[5]["description"].as_str().unwrap();
        assert!(history.contains("date-time") && history.contains("blame"));
    }

    #[test]
    fn history_formats_log_and_blame() {
        let b = git_fake();
        let (t, err) = call_tool(
            &b,
            "history",
            json!({ "source": "app", "path": r"src\a.rs", "start": 3, "end": 6, "limit": 99 }),
        );
        assert!(!err, "{t}");
        assert_eq!(
            t,
            "[app] src/a.rs: last 2 commits, newest first\n\
             aaaa0123 2026-11-13 20:31 Ann: subject aaaa limit 50\n\
             bbbb0123 2026-11-13 20:31 Ann: subject bbbb limit 50\n\n\
             blame 3-6:\n\
             3 aaaa0123 2026-11-13 20:31 Ann: subject aaaa limit 50\n\
             4-6 bbbb0123 2026-11-13 20:31 Ann: subject bbbb limit 50"
        );
        let (t, _) = call_tool(&b, "history", json!({ "source": "app", "path": "a" }));
        assert!(!t.contains("blame") && t.contains("limit 10"), "{t}");
        for (s, e) in [(5, 4), (0, 1), (1, 401)] {
            let (t, err) = call_tool(
                &b,
                "history",
                json!({ "source": "app", "path": "a", "start": s, "end": e }),
            );
            assert!(err && t.starts_with("history:"), "{t}");
        }
    }

    #[test]
    fn propose_checks_args_and_uses_client_name() {
        let b = git_fake();
        rpc_with(
            &b,
            req(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "clientInfo": { "name": "claude-code" } }),
            ),
        );
        let (t, err) = call_tool(
            &b,
            "propose",
            json!({ "path": r"tones\press.md", "content": "x", "reason": " why " }),
        );
        assert!(!err, "{t}");
        assert!(
            t.contains("Proposal claude-code:tones/press.md:true for [kb]")
                && t.contains("human review"),
            "{t}"
        );
        let (t, _) = call_tool(
            &b,
            "propose",
            json!({ "source": "auto", "path": "a.md", "patch": "p", "reason": "r" }),
        );
        assert!(t.starts_with("Committed [auto] a.md"), "{t}");
        let big = "x".repeat(notes::MAX_PROPOSAL_BYTES + 1);
        for (args, why) in [
            (
                json!({ "path": "../a.md", "content": "x", "reason": "r" }),
                "refused path",
            ),
            (
                json!({ "path": "a.txt", "content": "x", "reason": "r" }),
                ".md",
            ),
            (json!({ "path": "a.md", "reason": "r" }), "exactly one"),
            (
                json!({ "path": "a.md", "content": "x", "patch": "p", "reason": "r" }),
                "exactly one",
            ),
            (
                json!({ "path": "a.md", "content": "x", "reason": "  " }),
                "reason",
            ),
            (
                json!({ "path": "a.md", "content": big, "reason": "r" }),
                "256 KB",
            ),
        ] {
            let (t, err) = call_tool(&b, "propose", args);
            assert!(err && t.contains(why), "{why}: {t}");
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
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
        let parse = pollster::block_on(handle(&b, "{not json")).unwrap();
        assert!(
            parse.contains("-32700") && parse.contains("\"id\":null"),
            "{parse}"
        );
        assert_eq!(code(&rpc(json!([1, 2]))), INVALID_REQUEST);
    }

    #[test]
    fn search_formats_hits_and_clamps_limit() {
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
        let (text, err) = call_tool(&b, "search", json!({ "query": "parse_args", "limit": 99 }));
        assert!(!err);
        assert_eq!(
            text,
            "[app] src/a.rs:3-5 parse_args\nfn parse_args() {} // limit=20"
        );
        let (text, _) = call_tool(&b, "search", json!({ "query": "x" }));
        assert!(text.ends_with("limit=10"), "{text}");
        let (text, _) = call_tool(&b, "search", json!({ "query": "x", "expand": true }));
        assert!(text.ends_with("limit=10 expand"), "{text}");
    }

    #[test]
    fn tool_failures_are_results_with_is_error() {
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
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
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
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
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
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
        let b = Fake::default();
        let (text, err) = call_tool(&b, "search", json!({ "query": "x" }));
        assert!(!err && text.contains("hoard index"), "{text}");
        // This process holds the lock and is indexing: partial, not the hint.
        let b = Fake {
            indexing: true,
            ..Fake::default()
        };
        let (text, err) = call_tool(&b, "search", json!({ "query": "x" }));
        assert_eq!(
            text,
            "partial: app (0 files yet); being indexed in the background, search again shortly"
        );
        assert!(!err);
        // Sources and kind filters leave app out: no partial line.
        for args in [
            json!({ "query": "x", "sources": ["other"] }),
            json!({ "query": "x", "kind": "knowledge" }),
        ] {
            let (text, _) = call_tool(&b, "search", args);
            assert!(text.contains("hoard index"), "{text}");
        }
        let (text, _) = call_tool(&b, "sources", Value::Null);
        assert_eq!(
            text,
            "app (code) /r/app: not indexed\nkb (knowledge) /h/kb: 0 files, 0 chunks (Hoard's knowledge base; proposals land here)"
        );
        // An empty kb that is not being indexed never makes a search partial.
        let b = Fake {
            indexed: true,
            indexing: true,
            ..Fake::default()
        };
        let (text, _) = call_tool(&b, "search", json!({ "query": "x" }));
        assert!(!text.contains("partial"), "{text}");
    }

    #[test]
    fn symbol_references_outline_format() {
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
        let (t, err) = call_tool(&b, "symbol", json!({ "name": "parse_args" }));
        assert!(!err);
        assert_eq!(
            t,
            "[app] src/a.rs:3-5 function parse_args (in Cli)\nfn parse_args() {\ndoc: Parses args."
        );
        let (t, _) = call_tool(&b, "symbol", json!({ "name": "parse" }));
        assert!(t.starts_with("No exact definition of \"parse\"; similar names (fuzzy):\n\n[app]"));
        let (t, _) = call_tool(&b, "symbol", json!({ "name": "nope" }));
        assert!(t.starts_with("No definition named \"nope\""), "{t}");
        let (t, err) = call_tool(&b, "symbol", json!({ "name": "a b" }));
        assert!(err && t.contains("one identifier"), "{t}");
        let (t, _) = call_tool(&b, "symbol", json!({ "name": "many" }));
        assert!(
            t.ends_with("the file you expect]") && t.contains("f9.rs") && !t.contains("f10.rs"),
            "{t}"
        );

        let (t, _) = call_tool(&b, "references", json!({ "name": "x" }));
        assert_eq!(
            t,
            "2 references to x (confidence: name-match; same-named symbols are not told apart); +1 in tests (pass include_tests to list them)\n[app] src/a.rs\n  9 in Cli::run: call9()\n  12: call12()"
        );
        let (t, _) = call_tool(
            &b,
            "references",
            json!({ "name": "x", "include_tests": true }),
        );
        assert_eq!(
            t,
            "3 references to x (confidence: name-match; same-named symbols are not told apart)\n[app] src/a.rs\n  9 in Cli::run: call9()\n  12: call12()\n[app] tests/b.rs\n  1 [test] in t: call1()"
        );
        let (t, _) = call_tool(&b, "references", json!({ "name": "x", "limit": 1 }));
        assert!(
            t.starts_with("First 1 references") && t.ends_with("or a source]"),
            "{t}"
        );
        assert!(!t.contains("12:"), "{t}");
        let (t, _) = call_tool(&b, "references", json!({ "name": "only_tests" }));
        assert_eq!(
            t,
            "No references to \"only_tests\" outside tests; +1 in tests (pass include_tests to list them)."
        );

        let (t, _) = call_tool(
            &b,
            "outline",
            json!({ "source": "app", "path": "src/a.rs" }),
        );
        assert_eq!(
            t,
            "[app] src/a.rs\n1-10 function fn Cli() {\n  3-5 function fn parse_args() {\n12-14 function fn main() {"
        );
        let (t, _) = call_tool(
            &b,
            "outline",
            json!({ "source": "app", "path": "src\\a.rs" }),
        );
        assert!(t.starts_with("[app] src/a.rs\n1-10"), "{t}");
        let (t, _) = call_tool(&b, "outline", json!({ "source": "app", "path": "big.rs" }));
        assert_eq!(t.lines().count(), 1 + READ_LINES + 1);
        assert!(
            t.ends_with("\n[50 more definitions; read lines 802-901]"),
            "{t}"
        );
        let (t, err) = call_tool(&b, "outline", json!({ "source": "app", "path": "x" }));
        assert!(err && t.contains("not indexed"), "{t}");
        let (t, _) = call_tool(&b, "outline", json!({ "source": "app" }));
        assert_eq!(
            t,
            "[app] repo map (most-referenced definitions)\nsrc/a.rs\n  fn main() 1500"
        );
    }

    #[test]
    fn note_tool_shows_frontmatter_backlinks_and_body() {
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
        let (t, err) = call_tool(&b, "note", json!({ "title": " deploy " }));
        assert!(!err, "{t}");
        assert_eq!(
            t,
            "[app] docs/deploy.md\ntitle: Deploy\ntype: note\ntags: ops\nsources: [\"app\"]\nlinks: [[other]]\nbacklinks: links-to-docs/deploy.md\n\nbody of docs/deploy.md\n"
        );
        let (t, err) = call_tool(
            &b,
            "note",
            json!({ "source": "app", "path": "docs\\deploy.md" }),
        );
        assert!(!err && t.starts_with("[app] docs/deploy.md\n"), "{t}");
        let (t, err) = call_tool(&b, "note", json!({ "path": "nope.md" }));
        assert!(err && t == "note: no indexed note at nope.md", "{t}");
        let (t, err) = call_tool(&b, "note", json!({ "title": "dup" }));
        assert!(
            err && t.contains("several notes") && t.ends_with("[app] a.md\n[app] b.md"),
            "{t}"
        );
        let (t, err) = call_tool(&b, "note", json!({}));
        assert!(err && t.contains("path or a title"), "{t}");
    }

    #[test]
    fn prompts_list_get_and_tones_in_sources() {
        let r = rpc(req(
            "initialize",
            json!({ "protocolVersion": "2025-11-25" }),
        ));
        assert!(r["result"]["capabilities"]["prompts"].is_object());
        let r = rpc(req("prompts/list", json!({})));
        assert_eq!(
            r["result"]["prompts"],
            json!([
                { "name": "review", "description": "Skill — fetch with prompts/get before working on this topic: Reviews code", "arguments": [] },
                { "name": "tone/press", "description": "Tone guide: press", "arguments": [] }
            ])
        );
        let r = rpc(req("prompts/get", json!({ "name": "tone/press" })));
        assert_eq!(r["result"]["messages"][0]["role"], "user");
        assert_eq!(
            r["result"]["messages"][0]["content"]["text"],
            "body of tones/press.md"
        );
        let r = rpc(req("prompts/get", json!({ "name": "nope" })));
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
        let b = Fake {
            indexed: true,
            ..Fake::default()
        };
        let (t, _) = call_tool(&b, "sources", json!({}));
        assert!(
            t.ends_with("\ntone/press [app] applies to: press-release (default)"),
            "{t}"
        );
    }
}
