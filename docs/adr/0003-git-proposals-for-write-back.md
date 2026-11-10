# ADR 0003: Agent write-back as proposals, git as the record

Date: 2026-11-10 · Status: accepted

## Context
Knowledge should flow both ways: an agent that finds a wrong or missing note should be able to fix it. Letting agents write straight into the KB risks prompt-injected or wrong notes silently becoming "truth" for every later agent.

## Decision
Hoard owns a git repo `~/.hoard/kb`. `propose` writes to branch `proposal/<ulid>` (via a worktree) and records a `proposal` row. Approve merges to `main` and reindexes; reject deletes the branch. Per-source `auto_approve: true` allows direct commits for low-risk areas. Registered external KB folders are read-only unless `writable: true`; when writable and a git repo, the same branch flow is used there.

On a gitless host (the Worker, `cf-adapt(CF3)`) a proposal is a D1 row (full content + `base_hash`). Approval in the web UI only marks it; `hoard pull` replays approved proposals through the local branch → merge path, so git stays the single record. A `hoard serve --public` host has git and uses the branch flow directly.

## Consequences
- + Full history, diff review, revert; no extra store for edits; one approve path for both modes.
- + The Worker never holds git credentials and never writes to a repo.
- − Needs `git` on PATH (also needed for `history`).
- − Worker-approved proposals land only after `hoard pull`; conflicts (file changed since `base_hash`) keep the branch and are reported for a human to resolve.
