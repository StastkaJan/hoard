# ADR 0005: Minimal web UI — static files in the core, no build step

Date: 2026-11-10 · Status: accepted

## Context
The UI exists for three jobs: search, browse a file or note, review proposals. It must be served identically by the local binary and the Worker.

## Options considered
1. **Three static files embedded in the core, vanilla JS** — same bytes on every host. Chosen.
2. SPA framework (Svelte/React) with a bundler — nicer components, but a JS toolchain in a Rust repo and a bigger attack surface.
3. Server-rendered HTML from Rust templates — no JS, but two renderers (axum, Worker) or a template engine that must also build for wasm.

## Decision
Three files in `hoard-core/web/` (`index.html`, `app.js`, `style.css`), embedded with `include_str!`, served at `/`. Vanilla JS calling `/api/*`; no framework, no bundler, no npm. Hash routes (`#/search?q=`, `#/file/<source>/<path>`, `#/proposals`). Diffs come from the server as unified diff text, rendered as `<pre>` lines with add/remove classes.

Every response on `/` (all hosts) sends `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` — a second wall behind the `textContent` rule, since the admin token sits in `sessionStorage`.

Rules: all untrusted text through `textContent`; no inline scripts or styles (CSP); semantic HTML (form + label, buttons, headings, lists); works by keyboard; respects system dark mode via `prefers-color-scheme`; under ~30 KB total.

## Consequences
- + Nothing to build or update; same bytes on every host.
- + Small XSS surface by construction.
- − No syntax highlighting or rich editor in v1; add only if review needs it.

## Confirmation
Check script asserts `web/` total ≤ 30 KB; the untrusted-HTML fixture renders as text; responses on `/` carry the CSP header (test on each host).
