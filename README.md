# Hoard

> One knowledge base that gives your AI agents everything about your code and what you know about it.

Status: **working v1** (Local + self-hosted Server, Milestones 0–4 and 6.1); not yet done: the claude.ai connector check (plan 4.6). The Cloudflare Worker is v1.1.

- **Find**: hybrid keyword + semantic search over code and notes.
- **Understand**: symbols, references, outlines, repo map, git history.
- **Know**: notes, decisions, how-tos, gotchas, skills (as MCP prompts).
- **Learn**: agents propose notes and fixes; you approve; git keeps the history.

Works with any MCP client (Claude Code, Codex, Cursor, Cline, claude.ai). Single Rust binary, one SQLite file, works offline. To reach it from other machines, run the same binary on any server (`hoard serve --public`) or (from v1.1) deploy the optional Cloudflare Worker.

## Docs
- [Spec v1](docs/spec.md) · [Architecture](docs/architecture.md) · [Plan](docs/plan.md)
- ADRs: [0001 Rust workspace](docs/adr/0001-rust-workspace.md) · [0002 storage](docs/adr/0002-storage-sqlite-local-d1-cloud.md) · [0003 proposals](docs/adr/0003-git-proposals-for-write-back.md) · [0004 Cloudflare Worker](docs/adr/0004-cloudflare-worker-index-locally-serve-remotely.md) · [0005 web UI](docs/adr/0005-minimal-web-ui.md) · [0006 host-neutral core](docs/adr/0006-host-neutral-core-and-cf-adapt-markers.md)
- [Portability: hosts and Cloudflare adaptations](docs/portability.md)
- [Self-hosting a Hoard server](docs/self-host.md) (`hoard serve --public` behind Caddy, `hoard push`/`pull`)
- `hoard serve` prints `http://127.0.0.1:7777/#token=…`: terminal logs and scrollback contain the token, so treat them like the token file.

## Quick start
```sh
cargo install --path crates/hoard-local     # → `hoard` (or: cargo build --release -p hoard-local)
hoard add ~/projects/my-app                 # kind code; --kind knowledge|both
hoard add ~/projects/my-notes --kind knowledge
hoard index                                 # first run downloads the embedding model (~640 MB) to ~/.hoard/models
hoard search "where is the config loaded"
claude mcp add -s user hoard -- hoard mcp   # agents over stdio
hoard serve                                 # HTTP MCP + web UI on 127.0.0.1:7777 (prints the URL with its token)
hoard review                                # agent proposals: show <id> / approve <id> / reject <id>

# optional remote (docs/self-host.md): `hoard serve --public` on any server behind a TLS proxy;
# the Cloudflare Worker follows in v1.1. On this machine, with [remote] in config.toml:
hoard add ~/projects/team-notes --kind knowledge --push --writable
hoard push                                  # changed files of push = true sources
hoard pull                                  # proposals approved on the remote → `hoard review`
claude mcp add -s user --transport http hoard-remote https://<remote>/mcp \
  --header "Authorization: Bearer $(cat ~/.hoard/mcp-token)"
```
State lives in `$HOARD_HOME` (default `~/.hoard`).

Semantic search uses a local model (`jinaai/jina-embeddings-v2-base-code`) by default. The first index embeds every chunk at roughly 6 chunks/s on CPU, so start with one small source. For keyword search only (nothing downloaded), put `[embed]` + `provider = "none"` in `~/.hoard/config.toml`. `hoard eval` uses the same config; `hoard eval --mode bm25` scores keyword search without loading a model.
