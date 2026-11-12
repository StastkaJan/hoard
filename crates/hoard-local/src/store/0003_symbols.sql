-- Step 2.3: definitions and name-match references from tree-sitter tag queries.
CREATE TABLE symbol(
    id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL REFERENCES file ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    parent TEXT,
    signature TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    doc TEXT
) STRICT;
CREATE INDEX symbol_name ON symbol(name);
CREATE INDEX symbol_file ON symbol(file_id);

CREATE TABLE ref(
    id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL REFERENCES file ON DELETE CASCADE,
    name TEXT NOT NULL,
    line INTEGER NOT NULL,
    ctx TEXT NOT NULL
) STRICT;
CREATE INDEX ref_name ON ref(name);
CREATE INDEX ref_file ON ref(file_id);

-- Files indexed before this migration have no symbols: make the next `hoard index` redo them.
UPDATE file SET hash = '';
