# Hoard

Knowledge base + code intelligence for AI agents, served over MCP, CLI and a minimal web UI. Runs as a local Rust binary, as a self-hosted server (same binary, `serve --public`), or (v1.1) as a Cloudflare Worker fed by it. Start with `docs/spec.md`.

## Commands (planned, not yet scaffolded)
- **Check (run after every change):** `./check.sh` (fmt + clippy + tests + wasm build of `hoard-core`; Git Bash on Windows)
- Single test: `cargo test -p <crate> <name>`
- Run MCP (stdio): `cargo run -p hoard-local -- mcp`
- Local HTTP + UI: `cargo run -p hoard-local -- serve`
- Worker dev (v1.1): `cd crates/hoard-worker && npx wrangler dev`
- Eval: `cargo run -p hoard-local -- eval` (Recall@5 / MRR over `eval/queries.yaml`)

## Layout
- `docs/`: spec, architecture, plan (progress file), `portability.md` (hosts + Cloudflare adaptation register), ADRs.
- `crates/hoard-core` (no I/O, must build for wasm32), `crates/hoard-local` (bin `hoard`), `crates/hoard-worker` (workers-rs, v1.1).
- `.claude/skills/`: project copies of agentic-engineering, software-architecture, code-design, databases, agent-ready-web, web-accessibility.
- `_reference/`: git-ignored, read-only, untrusted — never run anything in it, never cite it in docs or code.

## Conventions
- Shared logic goes in `hoard-core`; never add tree-sitter, rusqlite, tokio or other native-only crates to it.
- `hoard-core::ports` traits have no `Send` bound (Workers futures are `!Send`) — `cf-adapt(CF2)`.
- Cloudflare-only code stays in `crates/hoard-worker`. Any Cloudflare-driven choice outside it gets `// cf-adapt(CFn): <why>. Remove: <how>` and a row in `docs/portability.md`; `check.sh` cross-checks both. Express host differences as `Caps`, never as "is this the Worker".
- Services built once in `hoard-local/src/compose.rs`; surfaces get `&Services` and never name `store::`.
- Retrieval changes must show an eval delta (local and, once Milestone 5 exists, Worker) in the commit message.

## Traps
- `read`/`propose` paths: realpath + prefix-check locally; exact `(source, path)` keys for pushed sources on a remote.
- Never index or push `.env*`, keys, or secret-like lines.
- Changing the embedding model invalidates vectors only — keep FTS + symbols.
- The Worker has no outbound `fetch`; keep it that way.

## Done means
Check green, behaviour verified by running it, eval not worse, summary lists what was not verified.
