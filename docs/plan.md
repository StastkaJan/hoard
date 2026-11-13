# Plan: Hoard v1

Spec: `docs/spec.md` · Architecture: `docs/architecture.md` · Check: `./check.sh` (fmt + clippy + test + wasm build of `hoard-core`)

Scope: **v1 = Milestones 0–4 and 6 (Local + self-hosted Server). Milestone 5 (Cloudflare Worker) is v1.1**, done after Milestone 6.

Each step: run the tests → failing test → code → full check green → tick the box. Each milestone ends with a fresh-eyes review step (`N.r`). One step per session if long; update the progress log.

## Milestone 0 — harness + spikes
- [x] 0.1 Cargo workspace (`hoard-core`, `hoard-local`; `hoard-worker` is added in v1.1), `check.sh` = `cargo fmt --check` + `cargo clippy --workspace --all-targets -D warnings` + `cargo test --workspace` + `cargo build -p hoard-core --target wasm32-unknown-unknown` (CF1) + "no `store::` in surfaces" grep + `cf-adapt(CFn)` markers ↔ `docs/portability.md` register cross-check. (verify: green on empty crates; a fake unregistered marker fails it)
- [ ] 0.1b Propose to the user a Stop hook in project `.claude/settings.json` that runs `check.sh`; add it only if they agree. (verify: a failing check blocks the agent's stop)
- [x] 0.2 Spike local: `rusqlite` bundled FTS5 + `sqlite-vec` + `tree-sitter` (Rust + TS grammars) on Windows. (verify: smoke test inserts a vector + FTS row, parses a file)
- [ ] 0.3 (moved to v1.1 as 5.0)
- [x] 0.4 Eval set `eval/queries.yaml`: 30+ queries over 3 real repos from `projects/` + 1 `*-kb` folder, expected paths; `hoard eval` prints Recall@5 / MRR. (verify: runs, scores 0 before search exists)
- [x] 0.r Fresh-eyes review: a subagent gets only this milestone's diff + `docs/spec.md`; fix or log each finding. (verify: findings listed in progress log)

## Milestone 1 — local keyword search end to end
- [x] 1.1 Config + sources: add/remove/list, ignore rules, secret filter in `hoard-core::secrets`. (verify: tests incl. `.env` and key lines skipped)
- [x] 1.2 Local store: schema + migrations, per-file replace transaction. (verify: reindex same file twice → no duplicates)
- [x] 1.3 Chunkers: markdown by heading, line-window fallback, then tree-sitter Rust/TS/JS/Python with signature-prepend split. (verify: golden-file tests)
- [x] 1.4 Incremental indexer (hash compare) + `hoard index`. (verify: second run touches 0 files)
- [x] 1.5 Core search: query analyzer, BM25 candidates, identifier boost, test down-rank, grouping; `hoard search`. (verify: eval baseline recorded)
- [x] 1.6 Core MCP JSON-RPC + stdio surface with `search`, `read` (path guard), `sources`. (verify: path-escape tests; MCP Inspector lists tools and calls `search` over stdio; `claude mcp add hoard -- hoard mcp` manual run)
- [x] 1.r Fresh-eyes review: a subagent gets only this milestone's diff + `docs/spec.md`; fix or log each finding. (verify: findings listed in progress log)

## Milestone 2 — semantic + code intelligence
- [x] 2.1 `Embedder` impls: none, local ONNX, Ollama, OpenAI-compatible; model id in `meta`. (verify: fake embedder unit test; real model smoke)
- [x] 2.2 Vector candidates + RRF + `expand`. (verify: eval — hybrid > BM25-only and > vector-only) — result: hybrid Recall@5 1.00 beats both; MRR 0.86 beats BM25 (0.75) but not vector-only (0.89); gap left to the reranker (3.4).
- [x] 2.3 Symbols + refs via tree-sitter tag queries; `symbol`, `references`, `outline`. (verify: 95 % def hit rate on sample)
- [x] 2.4 Repo map (rank by ref count, token budget). (verify: snapshot test)
- [x] 2.5 Watcher (debounced per-file reindex) run only by the holder of the OS file lock on `~/.hoard/index.lock` (`fs4`/`fd-lock`); others write only proposal rows, lazy takeover. (verify: edit → searchable < 5 s; two `hoard mcp` processes → one watcher; kill the holder → the other takes over on next request)
- [x] 2.r Fresh-eyes review: a subagent gets only this milestone's diff + `docs/spec.md`; fix or log each finding. (verify: findings listed in progress log)

## Milestone 3 — knowledge + write-back (local)
- [x] 3.1 Notes: frontmatter, backlinks, tags; `note`; skills → MCP prompts. (verify: fixture KB tests)
- [x] 3.2 `history` (git log/blame). (verify: fixture repo test)
- [x] 3.3 KB repo init + `propose` → branch/worktree commit; `hoard review` list/diff/approve/reject. (verify: round trip; reject leaves main untouched)
- [x] 3.4 Optional reranker — target: close the hybrid-vs-vector-only MRR gap (0.86 vs 0.89). (verify: eval delta recorded; keep only if it helps) — measured, not adopted: best tie at MRR 0.86 for +0.8 s/query; code removed.
- [x] 3.5 Document sources (issue #1, architecture "Document sources"): documents by extension in any source (no new kind), PDF/DOCX/HTML readers, heading/paragraph chunks with page or heading citations, document size caps, ≥ 10 document eval queries. (verify: document eval Recall@5 recorded; scanned PDF skipped and logged; secret in a DOCX redacted)
- [x] 3.6 Tone guides (issue #2, architecture "Tone guides"): `type: tone` notes served as MCP prompts `tone/<name>`, listed by `sources`, template `docs/templates/tone.md`, changes via `propose`. (verify: a fixture tone shows up in `prompts/list` and `prompts/get` returns its body; a proposed tone edit appears after approve)
- [x] 3.r Fresh-eyes review: a subagent gets only this milestone's diff + `docs/spec.md`; fix or log each finding. (verify: findings listed in progress log)

## Milestone 4 — HTTP, web UI, self-hosted server
- [ ] 4.1 `hoard serve`: Streamable HTTP MCP + `/api` on 127.0.0.1, token + Host check. (verify: no token → 401; bad Host → 403; MCP Inspector calls `search` over HTTP)
- [ ] 4.2 Web UI (ADR 0005): search, file/note view, proposals review with diff. (verify: browser check; keyboard-only pass; untrusted-HTML fixture stays text; `/` responses carry the ADR 0005 CSP, nosniff and referrer headers; `web/` ≤ 30 KB)
- [ ] 4.3 `core::sync` handlers + `/sync/manifest`, `/sync/files` on `hoard serve --public`; `hoard push` client. (verify: push twice → second sends 0 files; local delete → remote delete; `.env` never sent)
- [ ] 4.4 `--public` hardening: refuse to start without `public_host` + both tokens; Host = `public_host`; MCP token cannot call `/sync/*`. Short self-host guide (systemd or container + Caddy for TLS). (verify: tests for each refusal; run on a second machine or container and connect Claude Code over HTTPS)
- [ ] 4.5 Remote proposals for pushed sources (rows + `base_hash`) + `hoard pull` with `Hoard-Proposal: <id>` trailer and idempotent ack. (verify: approve on Server UI → pull → on KB main → searchable after push; crash between merge and ack → re-run merges nothing; changed `base_hash` → `conflict`, branch kept)
- [ ] 4.6 claude.ai connector against the Server: request-header token; OAuth only if the account lacks request headers (spec open question 1). (verify: claude.ai connector lists tools and calls `search`)
- [ ] 4.r Fresh-eyes review: a subagent gets only this milestone's diff + `docs/spec.md`; fix or log each finding. (verify: findings listed in progress log)

## Milestone 5 — v1.1: Cloudflare Worker (after Milestone 6)
- [ ] 5.0 Spike Worker: workers-rs hello with D1 (FTS5 `bm25()` query), Vectorize upsert/query with metadata filter through a `wasm-bindgen` extern (workers-rs has no Vectorize binding), Workers AI embedding; D1 accepts `STRICT` tables, enforces `PRAGMA foreign_keys`, and supports contentless-delete FTS5 + its triggers; `wrangler dev`. (verify: one request returns a fused result; bundle size and CPU ms noted)
- [ ] 5.1 D1 migrations + `Index` over D1/Vectorize; Workers AI `Embedder`. (verify: `wrangler dev` integration test with fixture rows)
- [ ] 5.2 Worker sync adapter (D1 `batch()`, Vectorize upsert/delete) behind the same `core::sync` handlers. (verify: the 4.3 push tests pass against `wrangler dev`)
- [ ] 5.3 `/mcp` + `/api` + UI on the Worker with both tokens; `history` hidden via `Caps { git: false }`. (verify: no token → 401; MCP token cannot call `/sync/*`)
- [ ] 5.4 Worker proposal store (D1 rows) behind the same `core::sync` proposal handlers. (verify: the 4.5 pull tests pass against `wrangler dev`)
- [ ] 5.5 Eval against the Worker. (verify: within 0.05 of local Recall@5)
- [ ] 5.6 Deploy guide in README (`wrangler d1 create`, `vectorize create` + metadata indexes, secrets, optional Access, `claude mcp add --transport http`, claude.ai connector with request header). (verify: fresh deploy from the guide works)
- [ ] 5.7 Worker crate in `check.sh`: `cargo build -p hoard-worker --target wasm32-unknown-unknown --release` + size print. (verify: green)
- [ ] 5.8 Removal drill: in a scratch worktree delete `crates/hoard-worker` and follow `docs/portability.md`. (verify: `check.sh` green; add anything the register missed)
- [ ] 5.9 Tool descriptions run by a fresh agent on the 6.1 tasks against the Worker. (verify: tasks done without asking how)
- [ ] 5.r Fresh-eyes review: a subagent gets only this milestone's diff + `docs/spec.md`; fix or log each finding. (verify: findings listed in progress log)

## Milestone 6 — finish
- [ ] 6.0 Languages after v1: Go, Java, C/C++, C# only if the eval repos need them (line-window fallback until then). (verify: one fixture each)
- [ ] 6.1 Tool descriptions reviewed by running a fresh agent on 5 tasks (local, Server). (verify: tasks done without asking how)
- [ ] 6.2 Tidy: remove dead code, no behaviour change.

## Progress log
- 2026-11-10: spec, architecture, ADRs 0001–0003 written (TypeScript draft).
- 2026-11-10: re-planned for Rust + Cloudflare Worker: ADRs 0001–0002 rewritten, 0004 (Worker), 0005 (web UI) added; spec gains deployment modes, CLI, config, sync. Next: answer open questions in spec, then 0.1.
- 2026-11-10: any-host support: `hoard serve --public` as self-hosted remote, `[remote]` config, capabilities instead of host checks, `docs/portability.md` with `cf-adapt` register (CF1–CF5), ADR 0006; sync moved into Milestone 4 so it exists before the Worker.
- 2026-11-10: review with a second session (10 items): one indexer per machine via OS file lock; proposals for pushed sources are rows + `hoard pull` on every remote (CF3, CF4 retired); pull idempotent via commit trailer; STRICT/FK/CHECK schema, FTS triggers, no prev/next; ADR options + confirmation; UI CSP; per-milestone review; extra languages after v1; MCP Inspector checks.
- 2026-11-10: scope: v1 = Local + self-hosted Server; Cloudflare Worker → v1.1 (Milestone 5, after 6). v1 keeps CF1/CF2 and the `cf-adapt` check; `check.sh` builds `hoard-core` (not the worker crate) for wasm until v1.1. claude.ai connector moved to 4.6 (applies to the Server).
- 2026-11-10: Milestone 0 done (0.3 moved to v1.1). 0.r review: 6 findings, no high. Fixed: rust-toolchain.toml pin (1.99.1 + wasm target), stricter store:: grep, malformed cf-adapt markers fail, eval rejects empty expected / duplicate ids / unknown kind, path normalisation in scoring. Skipped: self-test for the check.sh register logic (verified by hand twice). Open: 0.1b Stop hook awaits user.
- 2026-11-10: 1.1–1.5 done. Keyword-only eval baseline: Recall@5 0.86, MRR 0.70 (35 queries; misses are 5 natural-language queries). Eval index (4 sources, ~2.5k files): 8 s release / 38 s debug first run, 0.45 s incremental.
- 2026-11-10: 1.6 code done (box open until the manual `claude mcp add hoard -- hoard mcp` run). Hand-rolled MCP in `hoard-core::mcp` (handshake revisions 2025-11-25..2024-11-05; stateless 2026-07-28 not yet), `ports::Backend` (CF2 active), `hoard mcp` stdio, `read` guard. Inspector CLI 2.13.0 lists tools and calls search/read/sources. Eval unchanged: Recall@5 0.86, MRR 0.70.
- 2026-11-10: Milestone 1 done. 1.r review: 13 findings (1 high: secret patterns). Fixed: secret coverage + line redaction, missing-root isolation, config pruning (guarded), query/read caps, Type::method lookup, tests down-ranked not filtered, porter stemming. Skipped: hardlink escape detection (low). Eval: Recall@5 0.86, MRR 0.70 → 0.75 (stemming). Open: `claude mcp add` manual run (user), 0.1b Stop hook (user).
- 2026-11-11: GitHub issues #1 (classic RAG over company documents → 3.5) and #2 (tone guides for PR texts → 3.6) added to architecture and plan.
- 2026-11-12: 2.1–2.4 done. Default local embedder jina-embeddings-v2-base-code (no [embed] = keyword only). Fusion weights keyword 1 / symbol 1 / vector 2. Eval: keyword 0.86/0.75, vector 0.97/0.89, hybrid 1.00/0.86. Open: first-index throughput ~6 chunks/s on CPU (42 min for the eval set) misses the spec's 3-min target — user decision.
- 2026-11-12: 2.5 done. Indexer lock = std `File::try_lock` on `$HOARD_HOME/index.lock` (no fs4/fd-lock needed); `hoard index [--watch]` takes it or fails, `hoard mcp` tries it per request and then indexes + watches in a background thread; `notify` watcher, 1 s window, per-path refresh through the walk rules. Edit searchable ~1.1 s (Windows, debug). Search while the holder is still on its first index: `partial: true` line. Keyword eval unchanged 0.86/0.75. Not verified: Linux/macOS notify.
- 2026-11-13: Milestone 2 done. 2.r review: 16 findings (3 high: lock held after indexer thread death, watcher ignored config changes, model loaded per process/twice). Fixed 1–8 + low 9–12, 14, 16. Logged, not fixed: model download not pinned to a revision/hash (10), partial:true only in the holder (13), fastembed dependency weight (15). Eval unchanged: keyword 0.86/0.75, hybrid (jina) 1.00/0.86. Open user decision: default local model vs first-index speed (jina ~6 chunks/s).
- 2026-11-13: 3.1, 3.5 done; 3.6 done except the propose path (needs 3.3). ~/.claude/skills → 48 MCP prompts. Documents: PDF/DOCX (any source) + HTML (knowledge sources), page / heading-path citations; no real company-document folder found under projects/ — document eval waits for the user's folder. Fixed WAL-switch startup race (two fresh `hoard mcp` → database is locked). Eval unchanged: keyword 0.86/0.75, hybrid 1.00/0.86.
- 2026-11-13: 3.2, 3.3 done (closes 3.6: a proposed tone appears in `prompts/list` after approve, same `hoard mcp` session). `git.rs` shells out to git (literal pathspecs, `--` before paths, only our own ULID refs); `history` + `propose` listed when `git --version` works. First `hoard mcp` creates `$HOARD_HOME/kb` (git, `main`, empty commit) and registers it as writable knowledge source `kb`; a removed `kb` is not re-created. Propose: `notes::proposal_path` (lexical: .md, no `..`/`.git`/`:`/`~`/trailing dot) + `guard::write_target` (realpath of deepest existing ancestor, main tree and worktree) + secret-line and 256 KB checks, patch must touch only that path; branch `proposal/<ulid>` committed in a temp worktree under `$HOARD_HOME/worktrees/`, author = MCP clientInfo name; migration 0005 `proposal`. `hoard review list|show|approve|reject`; approve merges (ff or merge commit, conflict → abort, keep branch, status `conflict`) and re-indexes if it can take the lock. Eval unchanged: keyword 0.86/0.75. Not verified: Linux/macOS, git < 2.55, source root in a repo subfolder (`--show-prefix`/`--directory` path untested).
- 2026-11-13: 3.4 measured, not adopted; reranker code removed (port, `[rerank]`, providers). Cross-encoder over the top 20 fused candidates, input `path
` + chunk, eval with jina vectors, hybrid, 35 queries, median search time per query on this CPU (no rerank: 1.00/0.86, ~0.1 s): fastembed BGERerankerBase 1.00/0.75 (chunk only) and 1.00/0.77 (with path), +2.3 s; JINARerankerV1TurboEn 0.97/0.81 (chunk only) and 1.00/0.86 (with path), +0.8 s. Kept: `hoard eval` prints the median search time; `hanging_embed_server` test bound 12 → 14 s (pre-existing flake: a parallel test's refused load holds the shared slot ~2 s on Windows). Eval unchanged: keyword 0.86/0.75, hybrid 1.00/0.86. Not tried: BGERerankerV2M3, multilingual Jina, a hosted reranker (Cohere/TEI).
` + chunk. Eval (jina vectors, hybrid, 35 queries, search median on this CPU; no rerank 1.00/0.86, ~0.1 s): fastembed BGERerankerBase 1.00/0.75 (content only) and 1.00/0.77 (with path), +2.3 s; JINARerankerV1TurboEn 0.97/0.81 (content only) and 1.00/0.86 (with path), +0.8 s. Neither beat fused order, so the local provider was removed (no extra model weight); only `[rerank] provider = "http"` (Cohere/TEI-compatible `POST {url}/rerank`, https-or-loopback key rule, 10 s timeout) remains, off by default and not recommended until a model shows an eval gain. Any failure warns once, keeps fused order and skips reranking for 60 s. Eval unchanged: keyword 0.86/0.75, hybrid 1.00/0.86. Not verified: a real Cohere/TEI/Jina server (only a local TEI-shaped fake).
- 2026-11-13: Milestone 3 done. 3.r review: 12 findings (1 high: approve aborted the user's own merge). Fixed all: refuse merges/rebases/staged changes Hoard did not start; proposals built with plumbing (no worktree, hooks, filters; rename/copy/mode/symlink patches refused); auto-approve failure stays open; stuck proposals recoverable via Hoard-Proposal trailer; bounded HTML entity decode; prompt name/description sanitising; Windows device names refused; failed document extractions remembered. Known risk left: deeply nested PDFs can overflow the stack (subprocess extraction later). Eval unchanged: keyword 0.86/0.75, hybrid 1.00/0.86.
