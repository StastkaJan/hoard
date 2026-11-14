# Spec: Hoard v1 — one knowledge base for AI agents and codebases

## Goal
Give any AI agent (Claude Code, Codex, Cursor, Cline, claude.ai) everything it needs to understand and work on a set of codebases and the knowledge around them:
- **Find** — hybrid (keyword + semantic) search over code *and* notes.
- **Understand** — symbols, definitions, references/callers, file outlines, repo map, git history.
- **Know** — curated knowledge: notes, decisions (ADRs), how-tos, gotchas, skills.
- **Learn** — agents write back what they learned (propose notes/fixes); a human approves; git keeps the history.

User: one developer with many local projects and markdown KBs (e.g. `projects/*-kb`, `research_notes/`, `~/.claude/skills`).

## Deployment modes
One Rust codebase, two host adapters, three ways to run it (ADR 0001, 0004, 0006; `portability.md`):

| | **Local** (`hoard`) — v1 | **Server** (`hoard serve --public`, any host) — v1 | **Cloudflare Worker** — v1.1 |
|---|---|---|---|
| Who uses it | Coding agents on this machine | Agents anywhere; VPS, home server, container | Agents anywhere, no server to run |
| MCP transport | stdio + HTTP on `127.0.0.1` | HTTP on a public address behind a TLS proxy | HTTPS `https://<worker>/mcp` |
| Storage | SQLite file (FTS5 + sqlite-vec) | same | D1 (FTS5) + Vectorize |
| Embeddings | local ONNX, Ollama, OpenAI-compatible, or none | same | Workers AI |
| Indexing | own disk | own disk and/or `hoard push` from other machines | `hoard push` only |
| Proposals | git branches in the KB repo | own sources: git; pushed sources: rows, replayed by `hoard pull` | rows (D1), replayed by `hoard pull` |
| `history` tool | yes | for sources on its own disk | no |
| Web UI | `http://127.0.0.1:7777` | `https://<host>/` | `https://<worker>/` |

Local works on its own. Server and Worker are both **remotes**: optional, fed by `hoard push`, same API. Server and Local are the same binary; the Worker is the only Cloudflare-specific code. **v1 ships Local + Server; the Worker follows in v1.1.** v1 keeps the host-neutral rules (CF1, CF2, `cf-adapt` check) so v1.1 stays cheap.

## Concepts
- **Source** — a registered folder. Kind `code` (a repo) or `knowledge` (markdown folder); a repo with `docs/` is both. Flag `push: true` sends it to the configured remote (default off: nothing leaves the machine unless asked).
- **Chunk** — indexed unit. Code: tree-sitter definition (function/class/method) or line-window fallback, plus one file-header chunk (imports, top comments). Markdown: heading section. Carries path, line range, symbol, language, `ord` (neighbours are `ord ± 1`), `is_test`.
- **Symbol** — definition (name, kind, file, range, signature, parent) and references (file, line) from tree-sitter tag queries.
- **Note** — markdown with frontmatter (`title`, `tags`, `type: note|decision|howto|gotcha|skill|tone`, `sources`, `links`). Lives in the KB repo (git, default `~/.hoard/kb`) or a registered knowledge folder.
- **Proposal** — an agent-written note or note edit, held aside until a human approves or rejects it: a git branch on the host that owns the source, or a row on a remote for pushed sources (replayed into git by `hoard pull`).

## In scope (v1)
1. Register/unregister sources (CLI + `~/.hoard/config.toml`). Each source keeps its own rows; no cross-source collisions.
2. Indexing: `.gitignore` + default ignores, secret filter, content-hash incremental reindex, file watcher, `hoard index`.
3. Chunking: tree-sitter for Rust, TS/JS, Python (Go, Java, C/C++, C# after v1 unless the eval repos need them; line-window fallback meanwhile); markdown by heading; line-window fallback; long definitions split with the signature prepended to each part; no overlap.
4. Retrieval: BM25 + vector fused with RRF, identifier boost, test-file down-rank (opt-in include), grouped by file, adjacent-chunk expansion. Same ranking code on every host.
5. Code intelligence: definitions, references/callers, file outline, repo map (symbols ranked by reference count, token-budgeted), git log/blame (hosts with git, sources with a repo).
6. Knowledge: read/list/search notes, backlinks, tags; skills exposed as MCP prompts.
7. Write-back: `propose` → proposal; review (CLI + web UI) shows diff, approve, reject. Direct write only for sources with `auto_approve`.
8. Surfaces: MCP, CLI, minimal web UI (search, browse, review) — ADR 0005.
9. Remote: `hoard serve --public` on any host (the Worker is v1.1); `hoard push` syncs pushed sources to the remote; `hoard pull` applies approved remote proposals to git on the owning machine.
10. Works with **no network** (local, keyword-only) if no model is available.

## Out of scope (v1)
- Multi-user, roles, SSO, per-file ACL. One owner per deployment.
- Proxying third-party tools, secrets vault, code-execution sandbox.
- LSP-grade type resolution (references are name-based; marked `confidence: name-match`).
- Indexing directly from GitHub inside the Worker (the local binary is the only indexer).
- Answer generation (Hoard returns context; the agent's own model answers).

## MCP surface (small on purpose)
| Tool | Purpose |
|---|---|
| `search` | Hybrid search across code + knowledge. Params: `query`, `sources?`, `kind? (code\|knowledge\|all)` (code = registered code repos including their docs, knowledge = note/document sources, all = both, default), `lang?`, `path_glob?`, `include_tests?`, `limit≤20`, `expand?`. Returns grouped hits: `path:start-end`, symbol, score, snippet. Constants and config values match by name; the description points to searching where a limit is used, or `references` on the function that takes it. A `partial: <source> (0 files yet)` line only when a source this search covers has 0 files and is being indexed. |
| `symbol` | Definitions of a name (exact, then fuzzy): signature, path:range, parent, doc comment. |
| `references` | Lines that use a name (name-match only), grouped by file, each with its innermost enclosing definition from the symbol table (`287 in Services::index_under: …`). Hits in test files or a Rust `mod tests` are omitted and counted (`+N in tests`) unless `include_tests?`, then marked `[test]`. |
| `outline` | Symbols of a file, or repo map of a source (token-budgeted). |
| `read` | File or line range from a registered source (path-checked). |
| `history` | The last commits touching the whole file (hash, `YYYY-MM-DD HH:MM` in the author's zone, author, subject); with `start`/`end`, also blame for those lines. Listed only when the host has git. |
| `note` | A note by path/title, with backlinks. |
| `propose` | Create or edit a note → proposal. Params: `path`, `content` or `patch`, `reason`. The kb source starts empty and fills as proposals are approved. |
| `sources` | Sources, index status, last indexed/pushed, counts; `kb` marked `(Hoard's knowledge base; proposals land here)`. |

MCP **prompts**: every note with `type: skill` (description prefixed `Skill — fetch with prompts/get before working on this topic: `), and every `type: tone` note as `tone/<name>`, where `<name>` is frontmatter `name`, else the slug of its title (`tone/company-voice`), else the file stem (architecture "Tone guides"). Descriptions are one line, cut at a word boundary to ≤ 300 chars with `…`. No MCP resources in v1 (`read` serves files).
Each tool description says when to use it and gives one example query. Tools are listed from host **capabilities** (`git`, `fs`), never from "which host is this" — no tool that always errors.

## CLI
```
hoard add <path> [--kind code|knowledge|both] [--name N] [--push] [--writable] [--auto-approve]
hoard remove <name>          hoard sources
hoard index [<name>] [--watch]
hoard search <query> [--json] [-k N] [--source S] [--include-tests] [--expand]
hoard review [list|show <id>|approve <id>|reject <id>]
hoard mcp                     # stdio
hoard serve [--port 7777] [--public [--bind 0.0.0.0:7777]]   # HTTP MCP + web UI (+ /sync/* when --public)
hoard push [<name>]           # sync pushed sources to the remote
hoard pull [--apply]          # approved remote proposals → local proposals for `hoard review` (--apply: merge, showing diffs)
hoard eval [--file eval/queries.yaml] [--mode bm25|vector|hybrid]
```

## Config (`~/.hoard/config.toml`)
```toml
[embed]                       # optional: missing = provider "local" with the default model
provider = "local"            # local | ollama | openai | none (keyword only; env HOARD_EMBED=none forces it)
model = "jinaai/jina-embeddings-v2-base-code"   # local default, chosen by eval

[remote]                      # optional: a `hoard serve --public` host or the Worker
url = "https://hoard.example.com"
token_file = "~/.hoard/remote-token"   # admin token of the remote
batch_files = 50                       # files per /sync/files request (optional)
ca_file = "~/.hoard/ca.pem"            # trust only this CA (optional; private CA)

[serve]                       # only for `hoard serve --public`
public_host = "hoard.example.com"      # allowed Host header
mcp_token_file = "~/.hoard/mcp-token"
admin_token_file = "~/.hoard/admin-token"

[[source]]
name = "my-app"
root = "~/projects/my-app"
kind = "code"
push = false
```

## Behaviour
- When several `hoard mcp`/`serve` processes run on one machine, then exactly one (holder of the OS lock on `~/.hoard/index.lock`) runs the watcher and writes; the others read, and one of them takes over if the holder exits.
- When an agent calls `search` before a source is indexed, then Hoard indexes in the background and answers from keyword search now, with a `partial: <source> (0 files yet)` line naming each searched source still empty and being indexed.
- When a file changes on disk, then its chunks and symbols are replaced within 5 s and nothing else is re-embedded.
- When the embedding model changes, then vectors are rebuilt; FTS rows and symbols are kept.
- When config.toml has no `[embed]`, then the first index downloads the local default model (~640 MB, once, to `~/.hoard/models`) after one stderr line saying so and how to opt out (`[embed] provider = "none"`); if the download fails, it warns and indexes keyword only.
- When the query contains identifiers (`getUserById`, `parse_args`), then exact-match chunks and definitions rank first.
- When `read` gets a path outside registered sources (`..`, absolute, symlink escape), then it refuses.
- When an agent calls `propose`, then nothing on the KB main branch changes and review shows the diff.
- When a proposal is approved, then it lands on main, is indexed, and appears in `search`.
- `.env*`/key/credential files are never indexed or pushed; lines matching a secret pattern are replaced with `[redacted]` before indexing, so the value never reaches the index, a remote, or `read`; each skip/redaction is logged by path (and line).
- When `hoard push` runs, then only changed files of `push: true` sources are sent, and files deleted locally are deleted on the remote.
- When a remote (Server or Worker) gets a request without a valid token, then it returns 401 and reads nothing.
- When `hoard serve --public` starts without `public_host` and both tokens, then it refuses to start.

## Acceptance checks
- [ ] `hoard add ~/projects/foo` + `hoard index` indexes a 2k-file repo in < 3 min on CPU with local embeddings; second run with no changes < 10 s.
- [ ] Eval (`eval/queries.yaml`, ≥ 30 queries over 3 real repos + 1 KB) — Recall@5 ≥ 0.8 locally; hybrid beats vector-only and BM25-only.
- [ ] (v1.1) Worker eval within 0.05 of local Recall@5.
- [ ] `symbol` finds the definition for 95 % of sampled defined names; `references` returns the call sites grep finds.
- [ ] `read` path-escape tests all refused.
- [ ] `claude mcp add hoard -- hoard mcp` works; an agent answers "where is X handled and why" using `search` + `history` + `note`.
- [ ] Propose → review → approve round trip locally (CLI + web UI), on a Server (web UI), and for pushed sources on a remote (web UI → `hoard pull`, re-run after a crash does not merge twice); reject leaves main untouched.
- [ ] Works offline (keyword-only) with no model downloaded.
- [ ] `.env` and key-like files are never in the local index or on a remote (test).
- [ ] `hoard-core` builds for `wasm32-unknown-unknown` and `check.sh` passes the `cf-adapt` register check (keeps v1.1 cheap).
- [ ] claude.ai reaches the Server's `/mcp` (request header, or OAuth if the account lacks it).
- [ ] (v1.1) `wrangler deploy` of the Worker succeeds within the Workers size limit; claude.ai reaches its `/mcp`.
- [ ] (v1.1) Deleting `crates/hoard-worker` leaves `check.sh` green apart from the worker steps (portability rule 1).

## Open questions (recommended answer first)
1. Remote auth: **bearer token for v1** vs OAuth now. Claude Code, Codex and Cursor send headers. claude.ai custom connectors accept a fixed `authorization: Bearer …` request header, but that option is beta and only on some accounts (checked 2026-11-10); without it claude.ai needs OAuth. → token first; OAuth only if the account lacks request headers (plan 4.6). Applies to the Server in v1 and the Worker in v1.1.
2. MCP library: **hand-rolled JSON-RPC in `hoard-core`** (small, compiles to wasm) vs the official Rust SDK `rmcp` (no documented wasm32 support found; checked 2026-11-14, plan 5.0: rmcp 3.10.0 model types build for `wasm32-unknown-unknown` with `default-features = false` (pulls tokio, tokio-util, futures, chrono, sha2, tracing); default features do not (`uuid` needs a randomness feature)). → keep hand-rolled: it already serves Local, Server and the Worker hello; switching buys types only. Revisit if the stateless 2026-07-28 revision is needed.
3. Embedding model: pick by eval, not by name. Hosts may differ (vectors never cross between hosts; each embeds its own chunks and queries).
4. (v1.1) Worker file content: **D1 `file.content`** (one store, files ≤ 1 MB) vs R2. Move to R2 only if D1 size limits bite. Spike 5.0 (local D1) found nothing against it: the local schema, `STRICT` included, applies unchanged; the 2 MB row cap and 1 MB file cap still leave headroom. Not yet measured on remote D1.
