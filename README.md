# Hoard

> One knowledge base that gives your AI agents everything about your code and what you know about it.

Status: **design** — docs only, no code yet.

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

## Planned quick start
```sh
hoard add ~/projects/my-app
hoard add ~/projects/my-notes --kind knowledge
hoard index
claude mcp add -s user hoard -- hoard mcp

# optional remote, either:
hoard serve --public            # on any server, behind a TLS proxy
cd crates/hoard-worker && npx wrangler deploy   # or on Cloudflare (v1.1)

hoard add ~/projects/my-notes --kind knowledge --push
hoard push                      # to [remote].url
claude mcp add -s user --transport http hoard-remote https://<remote>/mcp \
  --header "Authorization: Bearer $HOARD_MCP_TOKEN"
```
