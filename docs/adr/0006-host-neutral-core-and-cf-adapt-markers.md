# ADR 0006: Host-neutral core; Cloudflare adaptations marked and registered

Date: 2026-11-10 · Status: accepted

## Context
Hoard should run on any server, not only on Cloudflare. Workers impose limits (wasm, `!Send` futures, no disk, no git, D1/Vectorize quotas) that would quietly shape the whole codebase if nothing contained them, and would be hard to find later if we drop or replace Cloudflare.

## Options considered
1. **Host adapters + capabilities + `cf-adapt` markers checked against a register** — removable by procedure. Chosen.
2. Cargo feature `cloudflare` gating code across crates — one switch, but `cfg` branches spread through shared code and the off path rots untested.
3. No containment; refactor when leaving Cloudflare — zero upfront cost, unknown and growing exit cost.

## Decision
- The `hoard` binary is also the self-hosted remote: `hoard serve --public` serves MCP, API, UI and `/sync/*` on any host, with SQLite and git. The Worker is a second adapter for the same core API, not the reference remote.
- Host differences are expressed as capabilities (`Caps { git, fs }`), never as host checks.
- Cloudflare-only code stays in `crates/hoard-worker`. Choices that must live elsewhere carry `// cf-adapt(CFn): <why>. Remove: <how>` and a row in `docs/portability.md`. `check.sh` cross-checks markers and register.

## Consequences
- + Dropping Cloudflare is mechanical: delete one crate, grep `cf-adapt(`, follow the register.
- + Self-hosting needs no new code path; Local and Server are the same binary.
- + The register shows in one place how much Cloudflare costs the design (3 items today: CF1, CF2, CF5).
- − Discipline: a new Workers workaround must get an id and a row, or the check fails.
- − The Server adapter needs its own hardening (public bind, Host check, two tokens, TLS via a reverse proxy).

## Confirmation
`check.sh` marker ↔ register cross-check; v1.1 plan step 5.8 removal drill (delete `hoard-worker`, check green).
