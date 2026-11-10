# Portability: hosts and Cloudflare adaptations

Hoard must run on any host. Cloudflare Workers is one host with unusual limits (wasm, `!Send` futures, no disk, no git, D1/Vectorize quotas). This file keeps those limits from spreading.

## Hosts
| Host | Crate | Storage | Git | Notes |
|---|---|---|---|---|
| Local / any server | `hoard-local` (bin `hoard`) | SQLite file | yes | `hoard serve` on loopback, or `hoard serve --public` on a VPS, home server or container |
| Cloudflare Worker | `hoard-worker` | D1 + Vectorize | no | optional; fed by `hoard push` |

Both are thin adapters over `hoard-core`. Anything a host can or cannot do is reported as **capabilities** (`Caps { git, fs, … }`), never by checking "am I on Cloudflare". Example: `history` is listed when `caps.git` is true and the source has a repo.

## Rules
1. Cloudflare-only code lives in `crates/hoard-worker`. Deleting that crate (and its workspace entry) must leave everything else building and passing.
2. A Cloudflare-driven choice that has to live outside that crate gets a marker on the line or item, plus a row in the register below:
   ```rust
   // cf-adapt(CF2): no Send bound because Workers futures are !Send. Remove: add `+ Send`, drop LocalSet.
   ```
   One id per adaptation; the same id may mark several places.
3. `check.sh` fails if a `cf-adapt(CFn)` id in code has no row here, or a row with status `active` has no marker in code (fitness function, so the register stays true).
4. A new adaptation needs a reason it cannot stay inside `hoard-worker`. If it can, put it there.

## Removing Cloudflare support
1. Delete `crates/hoard-worker` and its line in the workspace `Cargo.toml`.
2. `rg 'cf-adapt\('` and work through the register below, top to bottom; each row says what to do.
3. Run `./check.sh`; set removed rows to `removed`.

## Register: adaptations outside `hoard-worker`
| Id | Where | What and why | How to remove | Status |
|---|---|---|---|---|
| CF1 | `hoard-core` (whole crate), `check.sh` wasm build step | Core has no I/O and builds for `wasm32-unknown-unknown` so the Worker can reuse it. | Drop the wasm build step from `check.sh`. Optional: keep the no-I/O rule anyway; it keeps ranking testable. | active |
| CF2 | `hoard-core::ports` traits; `hoard-local` runtime setup | Async traits carry no `Send` bound (Workers futures are `!Send`); a current-thread `LocalSet` fallback if axum needs it. | Add `+ Send` to the trait futures; use the multi-thread runtime; delete the `LocalSet` fallback. | active |
| CF3 | `hoard-core::sync` proposal endpoints; `hoard-local` `pull` command; `proposal.content`, `base_hash` columns | Gitless proposals: rows with full content, replayed into git by `hoard pull`. Needed because the Worker has no git. A `hoard serve --public` host uses the git flow directly. | Delete `/sync/proposals*`, `hoard pull`, and the two columns; proposals always go through git. | active |
| CF4 | `hoard-core::model::File::content`; `hoard-core::sync` file batch | The remote stores file content in the index (D1, no disk) so `read` works there. | Keep if `hoard serve --public` still accepts pushes from machines whose files it cannot see; otherwise read from disk only and drop the field. | active |
| CF5 | `hoard-local::remote` push client (`batch_files` default 50) | Small sync batches because of D1 per-request query limits and Workers Free CPU. | Raise the default or make the batch size a server-announced value. | active |

## Contained in `hoard-worker` (gone with the crate, listed for context)
- Vectorize binding via a hand-written `wasm-bindgen` extern (workers-rs has none).
- Vectorize ids = 32 hex chars of blake3 (64-byte id cap); `topK` ≤ 100 ids only, hydrate from D1; metadata indexes created before inserts.
- D1: one `batch()` per sync request, one row per statement (100-parameter cap), 2 MB row cap.
- Workers AI embedder; `wrangler.toml`; D1 migrations folder.
- Auth from `wrangler secret`s instead of a config file.
