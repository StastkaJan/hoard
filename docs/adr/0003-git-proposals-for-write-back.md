# ADR 0003: Agent write-back as proposals, git as the record

Date: 2026-11-10 · Status: accepted

## Context
Knowledge should flow both ways: an agent that finds a wrong or missing note should be able to fix it. Letting agents write straight into the KB risks prompt-injected or wrong notes silently becoming "truth" for every later agent.

## Options considered
1. **Proposals held aside; git on the owning machine is the only record** — branches where the source lives, rows on remotes, `hoard pull` replays. Chosen.
2. Agents write directly, git history as the undo — simplest, but wrong or injected notes become "truth" until someone notices.
3. Remotes commit straight to a hosted git repo (GitHub API) — no pull step, but the remote needs repo credentials and outbound network.

## Decision
Hoard owns a git repo `~/.hoard/kb`. `propose` writes to branch `proposal/<ulid>` (built with git plumbing on a temporary index — no checkout, so repo hooks and filters never run on agent content) and records a `proposal` row. Approve merges to `main` and reindexes; reject deletes the branch. Per-source `auto_approve: true` allows direct commits for low-risk areas. Registered external KB folders are read-only unless `writable: true`; when writable and a git repo, the same branch flow is used there.

The branch flow runs only on the host that owns the source (its root is on that host's disk). A pushed source belongs to the machine that pushed it, so on any remote (Server or Worker) a proposal for it is a row (full content + `base_hash`). Approval in the web UI only marks it; `hoard pull` on the owning machine replays approved proposals through the same branch → merge path, so git there stays the single record. Each replayed merge carries a `Hoard-Proposal: <id>` trailer; `pull` skips ids already on main, so a crash between merge and ack cannot merge twice.

## Consequences
- + Full history, diff review, revert; no extra store for edits; one approve path for every host.
- + No remote holds git credentials or writes to a repo it does not own.
- − Needs `git` on PATH (also needed for `history`).
- − Remote-approved proposals land only after `hoard pull`; conflicts (file changed since `base_hash`) keep the branch and are reported for a human to resolve.

## Confirmation
Round-trip tests: reject leaves main untouched; approve on a remote → `hoard pull` → on main; re-running `hoard pull` after a simulated crash between merge and ack merges nothing new.
