# ADR 0004: Cloudflare Worker — index locally, serve remotely

Date: 2026-11-10 · Status: accepted

## Context
Agents that are not on this machine (claude.ai, phone, other laptops) should reach the same knowledge. A Worker cannot read the local disk or run git, and parsing many languages in wasm would bloat it and slow every cold start.

## Decision
- The local `hoard` binary is the only indexer. `hoard push` sends changed files of `push: true` sources (content, chunks, symbols, refs, notes) to the Worker via a hash manifest; the Worker embeds chunks with Workers AI and stores them in D1 + Vectorize.
- The Worker serves MCP (Streamable HTTP, stateless JSON responses), the JSON API and the web UI from `hoard-core`. Tools it cannot serve (`history`) are not listed.
- Local and cloud vectors are independent: each side embeds its own chunks and queries with its own model.
- Auth v1: bearer tokens (`HOARD_MCP_TOKEN` for agents, `HOARD_ADMIN_TOKEN` for sync/approve); the web UI uses the admin token; Cloudflare Access optional in front. claude.ai uses the MCP token as a request header where the account has that (beta); otherwise OAuth later (spec open question 1).
- Deploy with `wrangler deploy`; D1 schema via `wrangler d1 migrations`.

## Consequences
- + No servers to run; one Workers Paid account covers one user (Free's 10 ms CPU and 50 D1 queries per request are tight for sync).
- + The Worker stays small: no tree-sitter, no SQLite, no ONNX.
- + Opt-in per source: private code leaves the machine only when asked.
- − Cloud is as fresh as the last `hoard push` (can run from the watcher or a git hook later).
- − Ranking parity depends on two embedding models; the eval runs against both modes and must stay within 0.05.
- − Code lives on Cloudflare for pushed sources; secret filter runs before push and is tested.
- − Vectorize has no workers-rs binding; a small hand-written `wasm-bindgen` extern fills the gap.
