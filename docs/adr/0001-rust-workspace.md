# ADR 0001: Rust workspace with a wasm-safe core

Date: 2026-11-10 · Status: accepted

## Context
Hoard must run as a single local binary (MCP stdio, localhost HTTP, CLI) and as a Cloudflare Worker. It parses many languages, does heavy indexing locally, and must rank results the same way in both places.

## Options considered
1. **Rust workspace, wasm-safe core + native and Worker adapters** — one binary, same ranking everywhere. Chosen.
2. TypeScript on Node — easiest Worker story, mature MCP SDK; but needs a runtime installed, slower indexing, native SQLite/vector extensions per OS.
3. Rust native only, Worker in TypeScript — best tools per host, but ranking and MCP code written twice and drifting apart.

## Decision
Rust, one cargo workspace, three crates:
- `hoard-core` — no I/O; models, ports (traits), query analysis, ranking, MCP JSON-RPC, web API handlers, sync wire types, web UI assets. Builds for native and `wasm32-unknown-unknown`.
- `hoard-local` — bin `hoard`: config, ingest (`ignore`, `tree-sitter`, `notify`), `rusqlite` (bundled) + `sqlite-vec`, embeddings, git (shell out), clap CLI, axum.
- `hoard-worker` — `workers-rs` cdylib: D1, Vectorize, Workers AI, routing.

## Consequences
- + One static binary per OS, no runtime to install; SQLite and sqlite-vec statically linked (no extension loading).
- + The Worker reuses the exact ranking and MCP code, so one eval set covers every host.
- + Native tree-sitter grammars as crates; no WASM grammar loading locally.
- − Two targets to keep building; CI and `check.sh` build the worker for wasm on every change.
- − Async traits without `Send` (Workers) vs axum's `Send` handlers; see architecture "traps".
- − Fewer ready-made ML pieces than Python; mitigated by Ollama / OpenAI-compatible HTTP embedders.

## Confirmation
`check.sh` builds `hoard-worker` for `wasm32-unknown-unknown` on every change; the eval runs one ranking crate against every host.
