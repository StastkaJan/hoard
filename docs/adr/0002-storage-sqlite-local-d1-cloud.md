# ADR 0002: SQLite locally, D1 + Vectorize on the Worker, one logical schema

Date: 2026-11-10 · Status: accepted

## Context
Hoard stores files, chunks, symbols, refs, notes and proposals, and needs real hybrid search (BM25 + vectors), not a vector store with a keyword boost bolted on. It runs on any host with a disk and optionally on Cloudflare.

## Decision
- **SQLite hosts** (local and `hoard serve --public`): one SQLite file (`~/.hoard/hoard.db`, WAL) via `rusqlite` with bundled FTS5, plus `sqlite-vec` (brute-force KNN). Fusion with RRF in `hoard-core`.
- **Worker:** D1 for the same tables (FTS5 for BM25), Vectorize for vectors, file content in D1.
- Both implement `hoard_core::ports::Index`; schema SQL is shared where the dialects agree, split where they differ (sqlite-vec vs Vectorize).

## Consequences
- + Zero ops locally: one file to back up or delete; transactions span text, vectors and symbols, so stores cannot drift.
- + The Worker uses managed services only; nothing to run.
- − The Worker has two stores (D1 + Vectorize) without a shared transaction: every sync write is idempotent and re-runnable, and stale vector ids are deleted after D1 commits.
- − Brute-force vectors locally: fine to ~1–2M chunks. Upgrade path: sqlite-vec quantization, or another store behind `Index` if eval or latency says so.
- − D1 size/row limits cap Worker file content (CF4); R2 is the fallback (spec open question 4).
