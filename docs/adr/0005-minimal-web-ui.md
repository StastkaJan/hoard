# ADR 0005: Minimal web UI — static files in the core, no build step

Date: 2026-11-10 · Status: accepted

## Context
The UI exists for three jobs: search, browse a file or note, review proposals. It must be served identically by the local binary and the Worker.

## Decision
Three files in `hoard-core/web/` (`index.html`, `app.js`, `style.css`), embedded with `include_str!`, served at `/`. Vanilla JS calling `/api/*`; no framework, no bundler, no npm. Hash routes (`#/search?q=`, `#/file/<source>/<path>`, `#/proposals`). Diffs come from the server as unified diff text, rendered as `<pre>` lines with add/remove classes.

Rules: all untrusted text through `textContent`; semantic HTML (form + label, buttons, headings, lists); works by keyboard; respects system dark mode via `prefers-color-scheme`; under ~30 KB total.

## Consequences
- + Nothing to build or update; same bytes in both runtimes.
- + Small XSS surface by construction.
- − No syntax highlighting or rich editor in v1; add only if review needs it.
