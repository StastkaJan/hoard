-- Step 3.3: agent proposals. Owner host: content lives on git branch `proposal/<id>`, so
-- `content` and `base_hash` stay NULL; a remote (step 4.5) keeps both in the row.
CREATE TABLE proposal(
    id TEXT PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES source ON DELETE CASCADE,
    path TEXT NOT NULL,
    base_hash TEXT,
    content TEXT,
    reason TEXT NOT NULL,
    author TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'approved', 'rejected', 'applied', 'conflict')),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    decided_at INTEGER
) STRICT;
CREATE INDEX proposal_status ON proposal(status);
