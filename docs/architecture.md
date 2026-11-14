# Architecture

Rust workspace, modular monolith per host. One wasm-safe core holds everything hosts share (ranking, MCP, web UI, sync handlers); two thin host adapters add I/O: `hoard-local` (any OS, any server; v1) and `hoard-worker` (Cloudflare; v1.1). Cloudflare-driven choices outside `hoard-worker` are marked `cf-adapt(CFn)` and listed in `portability.md`. See ADR 0001 (Rust), 0002 (storage), 0003 (proposals), 0004 (Cloudflare), 0005 (web UI), 0006 (host-neutral core).

## Context (C4 level 1)
```
 Claude Code / Codex / Cursor ──MCP stdio / HTTP──┐
 Browser ─────────── http://127.0.0.1:7777 ───────┤
 Terminal ───────────────── CLI ──────────────────┤
                                                  ▼
                                          ┌──────────────┐  reads   code repos (git), markdown folders
                                          │ hoard (local)│ ───────► 
                                          │  SQLite file │ ─writes─► ~/.hoard/kb (git, proposals)
                                          └──────┬───────┘ ─opt───► Ollama / OpenAI-compatible embeddings
                                     hoard push  │  ▲ hoard pull
                                   (chunks, HTTPS)│  │ (approved proposals, any remote)
                                                  ▼  │
 claude.ai / phone ───MCP HTTPS───┐       ┌──────────────────────────────┐  one of:
 Browser ──────── https://… ──────┴──────►│ remote                       │  hoard serve --public (any host, SQLite, git)
                                          │                              │  hoard-worker (D1 · Vectorize · Workers AI)
                                          └──────────────────────────────┘
```

## Crates (C4 level 2–3)
```
crates/
  hoard-core/            lib, no I/O, builds for native + wasm32-unknown-unknown
    model.rs             Source, File, Chunk, Symbol, Ref, Note, Proposal
    ports.rs             traits: Backend (what a host provides to the surfaces: search, read, symbols, notes, history, proposals), Embedder; Caps { git, fs }
    query.rs             query analyzer: identifiers (camelCase, snake_case, a.b), quoted phrases, words
    rank.rs              RRF fusion, boosts, grouping, expansion, token-budget trim (same ranking on every host)
    mcp.rs               JSON-RPC 2.0, tool/prompt defs, dispatch → ports
    notes.rs             frontmatter, links, skills/tones as prompts, proposal path rules
    eval.rs              eval set parsing, Recall@k / MRR
    api.rs               web/JSON API handlers (search, file, note, proposals) → ports
    sync.rs              push/pull wire types + handlers over ports (manifest diff, file batch apply, proposals) — served by every remote
    secrets.rs           secret-file and secret-line patterns
    web.rs, web/         index.html, app.js, style.css (include_str!, no build step) + response headers
  hoard-local/           bin `hoard`
    main.rs              CLI (clap)
    compose.rs           composition root: builds every service once from config; `Services` implements `Backend` (search pipeline, indexing); compose/sync.rs: `SyncStore`, push/pull replay
    config.rs            ~/.hoard/config.toml, sources registry
    sources.rs           walker (ignore crate): ignore rules, size caps, binaries, secret paths
    indexer.rs           indexer lock (`index.lock`) + watcher (notify)
    ingest/              read/ (PDF, DOCX, HTML → text), language + test-path detection
      chunk/             treesitter.rs, markdown.rs, document.rs, lines.rs (plain functions, dispatch by language in chunk_text)
      symbols.rs         tree-sitter tag queries → defs/refs; repo map ranking
    embed/               local ONNX (local.rs), Ollama + OpenAI-compatible (http.rs), none  (impl core::Embedder)
    store/               rusqlite (bundled, FTS5) + sqlite-vec; schema, migrations
    git.rs               log/blame; KB proposals (plumbing commit on a temp index, branch, merge) — shells out to `git`
    guard.rs             realpath + prefix check against source roots
    remote.rs            push/pull client (HTTPS, admin token); works against any remote
    surfaces/            mcp_stdio.rs, http.rs (own blocking HTTP/1.1 on std::net + httparse: per-request deadline, Content-Length only, caps checked before reading; worker pool, one `Services` per worker: /mcp, /api, /; `--public` adds /sync/* + public_host check)
  hoard-worker/          cdylib, workers-rs — the only Cloudflare-specific crate; delete it to drop Cloudflare
    lib.rs               router: /mcp, /api/*, /sync/*, / (static UI from core)
    d1.rs                impl core::ports::Backend + sync::SyncStore over D1 (FTS5) + Vectorize
    vectorize.rs         wasm-bindgen extern for the Vectorize binding (workers-rs has none)
    ai.rs                impl core::Embedder over Workers AI binding
    auth.rs              bearer tokens (constant-time compare)
    migrations/          D1 SQL (wrangler d1 migrations)
    wrangler.toml
eval/                    queries.yaml + runner (`hoard eval`)
```
**Dependency rule:** `hoard-local`, `hoard-worker` → `hoard-core`; never the other way; the two shells never depend on each other. Inside `hoard-local`: `surfaces → compose::Services → (ingest | git | store | embed)`; surfaces never name `store::` (checked by `check.sh` grep — fitness function).

**Why the core is I/O-free:** it must compile to `wasm32-unknown-unknown`, and it keeps ranking identical on every host so one eval covers all. tree-sitter, git, file walking and SQLite stay native-only in `hoard-local`; the Worker never parses code.

## Data model
Same logical tables in SQLite and D1. All tables `STRICT`, `PRAGMA foreign_keys = ON` (D1, local, spike 5.0: both enforced; D1 has foreign keys always on and ignores `PRAGMA foreign_keys = OFF`). Deleting a source or file cascades, so per-file replace and `hoard remove` cannot leave orphans.
```sql
source(id INTEGER PK, name TEXT UNIQUE, root, kind CHECK (kind IN ('code','knowledge','both')),
       writable, auto_approve, push, created_at)
file(id PK, source_id → source ON DELETE CASCADE, path, lang, hash, is_test, indexed_at,
     content NULL)                       -- UNIQUE(source_id, path); content only for pushed sources on a remote
chunk(id PK, file_id → file ON DELETE CASCADE, ord, kind, symbol, start_line, end_line, content)
                                         -- UNIQUE(file_id, ord); neighbours are ord ± 1
chunk_fts                                -- FTS5 contentless-delete (content='', contentless_delete=1) over content, symbol, path; triggers on chunk insert/update (path copied from file) and delete by rowid. Not external content: cascaded deletes cannot reliably supply the old path. Needs SQLite ≥ 3.43; D1 (local, spike 5.0) accepts it with `porter unicode61` and all three triggers, including the cascade-fired delete
chunk_vec                                -- SQLite hosts only, sqlite-vec vec0(rowid = chunk id, embedding float[N]), created when the model's dim is known; AFTER DELETE trigger on chunk removes the row
symbol(id PK, file_id → file ON DELETE CASCADE, name, kind, parent, signature, start_line, end_line, doc)
ref(id PK, file_id → file ON DELETE CASCADE, name, line, ctx)          -- name-match references
note(file_id PK → file ON DELETE CASCADE, title, type, tags_json, meta_json)   -- meta_json = whole frontmatter
link(from_file → file ON DELETE CASCADE, target_path)  -- PK(from_file, target_path), index on target_path; a path in the same source, or [[key]] (lowercased title/stem) for wiki links, matched when backlinks are read
proposal(id TEXT PK /* ulid */, source_id → source ON DELETE CASCADE, path, base_hash, content, reason, author,
         status CHECK (status IN ('open','approved','rejected','applied','conflict')), created_at, decided_at)
                                         -- owner host: content lives on the git branch; remote: content + base_hash in the row
meta(key PK, value)                      -- schema version, embed model id + dim
```
Re-indexing a file = one transaction: delete the `file` row's children (cascade + triggers), insert new. Embedding model id in `meta`; mismatch → rebuild vectors only. On SQLite hosts that means rebuilding `chunk_vec`; on the Worker a Vectorize index's dimension is fixed at creation, so a model change means a new index and a binding switch.
Vectorize ids: first 32 hex chars of `blake3(source/path#ord)` (ids are length-limited). Metadata `source`, `kind`, `lang`, `is_test` with metadata indexes created at deploy so filters work.

## Retrieval pipeline (`hoard-core::query` + `rank`; candidates gathered by the host, locally `compose.rs`)
1. **Analyze query** — identifiers, quoted phrases, significant words.
2. **Candidates** — keyword top 50 (FTS5 BM25) + vector top 50 + exact `symbol.name` hits. Filters (`sources`, `kind`, `lang`) applied inside each candidate query; tests stay candidates and are down-ranked unless `include_tests`.
3. **Fuse** — Reciprocal Rank Fusion (k = 60). Boosts: exact identifier in chunk/symbol, definition over reference, src over tests. List weights: keyword 1, symbol 1, vector 2.
4. **Rerank** — evaluated and dropped (plan 3.4): cross-encoders over the top 20 fused candidates did not beat fused order (best: jina-reranker-v1-turbo-en ties at Recall@5 1.00 / MRR 0.86 for +0.8 s/query; bge-reranker-base 1.00 / 0.77 for +2.3 s). Revisit only with an eval gain.
5. **Shape** — group by file, add neighbour chunks (`ord ± 1`) or the header chunk when `expand`, trim to token budget, return `path:start-end`, symbol, score, snippet.

## Key flows
- **Index (local)** — walk with ignore rules (`.gitignore`, `.ignore`, git excludes, repo or not) → skip secret paths, binaries, files > 1 MB → redact secret lines → hash compare → chunk + symbols → batch embed → one transaction per file.
- **Watch** — `notify` per source, 1 s debounce, same per-file path.
- **One indexer per machine** — every client session spawns its own `hoard mcp`, so several processes share one DB. The process holding an OS-level file lock (std `File::try_lock`, not a PID file, so a crashed holder releases it on every OS) on `~/.hoard/index.lock` is the indexer: it runs the watcher, background indexing and all index writes. Others open the DB read-write but write only proposal rows (short `BEGIN IMMEDIATE` transaction, `busy_timeout`); index writes, including reindex after an approve, happen only in the holder, which picks up approved merges through its watcher. Non-holders try the lock lazily on each request, so if the indexer exits the next active process takes over. While the holder's first index of a searched source is still empty, `search` adds a `partial: <source> (0 files yet)` line; with nothing indexed and no indexer it answers with a hint to run `hoard index`.
- **Propose (owner host)** — for sources whose root is on this host's disk (Local, or a Server's own sources): guard path inside the KB → branch `proposal/<ulid>` from main built with plumbing on a temporary index (no checkout, no hooks or filters) → commit (author = MCP client name, `Hoard-Proposal: <id>` trailer) → `proposal` row. Approve = merge to main + reindex. Reject = delete branch.
- **Push** — per source: `POST /sync/manifest {source, [(path, hash)]}` → remote answers `{need: [path], delete: [path]}` → client sends `POST /sync/files` in batches (`batch_files`, default 50 — CF5) `{file, content, chunks, symbols, refs, note}` → `core::sync` applies it through `SyncStore` + the remote's embedder. Idempotent on `(source, path, hash)`; safe to re-run after a failure.
  - Server adapter: one SQLite transaction per batch, local embedder.
  - Worker adapter: one D1 `batch()` per request (counts as one query against the per-invocation limit; one row per statement because of the 100-bound-parameter cap), Workers AI in a few calls, one Vectorize upsert (≤ 1000), then delete stale vector ids.
- **Propose (pushed source, any remote)** — a pushed source belongs to the machine that pushed it, so no remote (Server or Worker) commits to git for it. Guard path against the source's known files/KB prefix → `proposal` row with full content + `base_hash`. Review in the web UI marks `approved|rejected`.
- **Pull** — `GET /sync/proposals?status=approved` → for each: if main already has a commit with trailer `Hoard-Proposal: <id>`, skip to the ack; else local proposal branch + commit + merge carrying that trailer (same code as local approve; if `base_hash` ≠ current file hash, keep the branch and mark `conflict`) → `POST /sync/proposals/<id>/applied` (idempotent) → reindex → push. A crash between merge and ack cannot replay the merge.
  The remote is not trusted with main: by default the branch only becomes a local `open` proposal for `hoard review`, and the ack (`applied`/`rejected`) waits for the owner's decision on a later pull (`--apply` merges at once, printing each diff); an existing `proposal/<id>` branch whose file differs from the remote's content is refused.

## Document sources — classic RAG over company documents (issue #1)
Company documents (PDF, Word, HTML, plain text) need no source kind of their own: they are recognised by extension (`.pdf`, `.docx` in any source; `.html`/`.htm` in knowledge sources, since in code sources HTML is code) and indexed and searched like everything else. Hoard still does **retrieval only**: it returns cited chunks; the agent's own model writes the answer (spec: no answer generation).
- **Readers** (`hoard-local/src/ingest/read/`, native only): one function per format → plain text with structure markers. PDF: text layer per page (form feed between pages); DOCX: paragraphs + headings from `word/document.xml`; HTML: visible text, headings kept; `.txt`/`.md` as today. Scanned PDFs with no text layer are skipped and logged (OCR out of scope).
- **Chunking**: by heading, else by paragraph, ~300–500 tokens, no overlap; each chunk keeps its page (PDF) or heading path as `symbol`, so hits cite `report.pdf p. 12` or `handbook.docx › Leave › Sick days`.
- **Same pipeline after extraction**: secret redaction on the extracted text, content hash on the file bytes (re-extract only on change), FTS + vectors, RRF. `read` returns the extracted text, never the binary.
- **Limits**: documents get their own size cap (default 50 MB file, 2 MB extracted text) instead of the 1 MB code cap; bigger files are skipped and logged.
- **Eval**: add ≥ 10 queries over a real document folder before tuning anything, so document retrieval has its own Recall@5.

## Tone guides for PR texts (issue #2)
Agents that write PR texts (press releases, announcements, social posts, newsletters, pull-request descriptions) should sound like the company, not like a default model. A **tone guide** is a knowledge note any agent can fetch; adding a new tone is adding one markdown file.
- **Format**: a note with frontmatter `type: tone`, `title`, `applies_to` (e.g. `[press-release, social, email, pr-description]`), `language`, optional `default: true` (one per KB). Body sections, all short: *Voice* (3–5 adjectives with a one-line meaning each), *Audience*, *Do*, *Don't*, *Words* (prefer / avoid), *Examples* (one good, one bad, with why). Template at `docs/templates/tone.md`.
- **Serving**: each tone is an MCP **prompt** `tone/<name>` (same mechanism as `type: skill`), so the user or agent picks it in the client; it is also found by `search kind=knowledge` and `note`. The `sources` tool lists available tones so an agent can ask which one applies.
- **Adding/changing a tone**: drop the file into the KB, or an agent calls `propose` (e.g. after the user corrects a text) and a human approves — the same proposal flow as any note, so tone changes are reviewed and in git history.
- **No new engine**: Hoard stores and serves the guide; the agent's own model applies it. No style checker in v1.

## Host traps
Cloudflare items below are contained in `hoard-worker` unless tagged with a CF id (see `portability.md`).
- (CF2) Workers futures are `!Send`: `core::ports` traits carry no `Send` bound. Local code never needs a `Send` future: `hoard serve` is a small blocking `std::net` server whose few worker threads each own a `Services` (it is `!Sync`: RefCells, one SQLite connection) and drive handlers with `pollster` — no async runtime.
- Worker bundle limit is 64 MiB uncompressed (checked 2026-11-10); the check script prints the size. Spike 5.0 hello + D1/Vectorize/AI: 928 KB wasm after wasm-opt (308 KB gzip), 1.98 MB raw cargo output. Keep heavy crates (tree-sitter, rusqlite, ort) out of `hoard-core` anyway: startup time grows with size.
- workers-rs (`worker` 0.9) has D1 and Workers AI bindings but no Vectorize binding: call it through a small `wasm-bindgen` extern (`query`, `upsert`, `deleteByIds`; `hoard-worker/src/vectorize.rs`). Take the binding with `Reflect::get` on `env`, not `Env::get_binding` (that checks a constructor name), and pass values through `serde_wasm_bindgen`'s `json_compatible` serializer (the default makes JS `Map`s, which arrive as empty objects).
- D1 (local, spike 5.0): `STRICT`, `CHECK`, foreign keys (always on; `PRAGMA foreign_keys = OFF` is a silent no-op, `defer_foreign_keys` works), cascades, contentless-delete FTS5 + triggers and `bm25()` behave as in SQLite; `sqlite_version()` is refused (`not authorized`). Remote D1 not yet checked.
- Local `wrangler dev --local` runs D1 but not Vectorize or Workers AI ("needs to be run remotely"); those need `remote = true` bindings and a Cloudflare login. Local dev reports `cpu_time_ms: 0`; measure CPU on a deploy.
- Vectorize `topK` is ≤ 100 without metadata/values, ≤ 50 with them: query ids only, hydrate chunks from D1. Metadata indexes must exist before vectors are inserted, or those vectors are not filterable.
- Workers Free: 10 ms CPU and 50 D1 queries per request, 500 MB D1. Assume Workers Paid for real use; keep per-request work small either way.
- D1 has per-query and per-batch limits; sync batches stay small and every write path is idempotent.
- Workers AI and Vectorize are bindings, not `fetch` — the Worker has no outbound HTTP at all.

## Quality attributes (top)
| Attribute | Scenario | Tactic |
|---|---|---|
| Relevance | 30-query eval Recall@5 ≥ 0.8; Worker within 0.05 of local | one ranking core, hybrid + RRF + boosts, eval per host |
| Freshness | local edit → searchable < 5 s; remote after `hoard push` | watcher, per-file transactions, hash manifest |
| Safety | agent cannot read outside sources, write to main, or push to the index | path guard, proposal flow, secret filter, separate admin token |
| Zero-ops | install + first local search < 5 min | single binary, bundled SQLite, keyword fallback |
| Portability | runs on Windows/macOS/Linux, any server, and Workers; dropping Cloudflare = delete one crate + work the register | host adapters, capabilities not host checks, `cf-adapt` markers checked against `portability.md` |
| Token economy | default result ≤ ~2k tokens | grouped, trimmed snippets, `read` for more |

## Security (STRIDE-lite)
- **Local HTTP** bound to `127.0.0.1`; random token in `~/.hoard/token` required for HTTP MCP + API (`hoard serve` prints `http://127.0.0.1:7777/#token=…`; the UI keeps it in `sessionStorage` and sends it as a bearer token); `Host` header must be `127.0.0.1`/`localhost` (blocks DNS rebinding).
- **Approve/reject over HTTP** (`POST /api/proposals/<id>/approve|reject`, for the web UI) are never MCP tools; locally the one token allows them (local agents could run `hoard review` anyway), but `--public` requires the admin token for them.
- **Server** (`hoard serve --public`): refuses to start without `public_host` and both tokens; same two-token split as the Worker; `Host` must equal `public_host`; plain HTTP is meant to sit behind a TLS reverse proxy (Caddy, nginx) — document, do not reimplement TLS.
- **Worker** two secrets (`wrangler secret put`): `HOARD_MCP_TOKEN` (search, read, propose) and `HOARD_ADMIN_TOKEN` (sync, approve, reject). The web UI asks for the admin token once, keeps it in `sessionStorage`, sends it as a bearer token (no cookies, so no CSRF). Cloudflare Access in front is an optional extra layer, not the auth the Worker relies on (verifying Access JWTs would need an outbound JWKS fetch). No request reads anything before auth passes.
- **Path traversal** local: realpath + prefix of a source root. Pushed sources on any remote: paths are keys, only exact known `(source, path)` rows are readable.
- **Secrets**: `.env*`/key/credential files are never indexed or pushed; lines matching a secret pattern are replaced with `[redacted]` before indexing, so the value never reaches the index, a remote, or `read`; each skip/redaction is logged by path (and line).
- **Data leaving the machine** only for `push: true` sources, only to the configured remote URL.
- **Proposal `author`** is advisory: the MCP client's self-declared name (`clientInfo.name`), not an identity.
- **Lethal trifecta**: private data + agent-supplied input, but no outbound send (Local/Server: only the configured embedding endpoint; Worker: none). Keep it that way. Proposal content is untrusted: UI renders it with `textContent`, never `innerHTML`, never executes it.
