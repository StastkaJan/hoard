# Hoard

Knowledge base + code intelligence for AI agents, served over MCP, CLI and a minimal web UI. Runs as a local Rust binary, as a self-hosted server (same binary, `serve --public`), or (v1.1) as a Cloudflare Worker fed by it. Start with `docs/spec.md`.

## Commands
- **Check (run after every change):** `./check.sh` (fmt + clippy + tests + wasm builds of `hoard-core` and `hoard-worker` + fitness greps; Git Bash on Windows)
- Single test: `cargo test -p <crate> <name>`
- CLI: `cargo run -p hoard-local -- <add|remove|sources|index|search|mcp|serve|push|pull|review|eval> …` (`--help` on each). State lives in `$HOARD_HOME` (default `~/.hoard`); point it at a temp dir when trying things.
- Index + search: `hoard add <path> [--kind code|knowledge|both]`, `hoard index [<name>] [--watch]`, `hoard search <query>`
- Run MCP (stdio): `cargo run -p hoard-local -- mcp`
- Local HTTP + UI: `cargo run -p hoard-local -- serve` (remote: `serve --public`, then `hoard push` / `hoard pull` from the owning machine)
- Proposals: `hoard review [list|show <id>|approve <id>|reject <id>]`
- Worker dev (v1.1): `cd crates/hoard-worker && npx wrangler dev`
- Eval: `cargo run --release -p hoard-local -- eval [--mode bm25|vector|hybrid]` (Recall@5 / MRR over `eval/queries.yaml`; index in `$HOARD_HOME/eval.db`; no `[embed]` = keyword only)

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
