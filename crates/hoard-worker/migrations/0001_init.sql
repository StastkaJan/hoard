-- D1 schema, spike 5.0: final state of hoard-local store 0001_init.sql + 0002_porter.sql.
CREATE TABLE source(
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    root TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('code', 'knowledge', 'both')),
    writable INTEGER NOT NULL DEFAULT 0,
    auto_approve INTEGER NOT NULL DEFAULT 0,
    push INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;

CREATE TABLE file(
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES source ON DELETE CASCADE,
    path TEXT NOT NULL,
    lang TEXT NOT NULL,
    hash TEXT NOT NULL,
    is_test INTEGER NOT NULL DEFAULT 0,
    indexed_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(source_id, path)
) STRICT;

CREATE TABLE chunk(
    id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL REFERENCES file ON DELETE CASCADE,
    ord INTEGER NOT NULL,
    kind TEXT NOT NULL,
    symbol TEXT,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    content TEXT NOT NULL,
    UNIQUE(file_id, ord)
) STRICT;

-- Contentless-delete FTS5 (see hoard-local 0001_init.sql for why not external content).
CREATE VIRTUAL TABLE chunk_fts USING fts5(
    content, symbol, path, content = '', contentless_delete = 1,
    tokenize = 'porter unicode61'
);

CREATE TRIGGER chunk_ai AFTER INSERT ON chunk BEGIN
    INSERT INTO chunk_fts(rowid, content, symbol, path)
    VALUES (new.id, new.content, new.symbol, (SELECT path FROM file WHERE id = new.file_id));
END;

CREATE TRIGGER chunk_ad AFTER DELETE ON chunk BEGIN
    DELETE FROM chunk_fts WHERE rowid = old.id;
END;

CREATE TRIGGER chunk_au AFTER UPDATE ON chunk BEGIN
    DELETE FROM chunk_fts WHERE rowid = old.id;
    INSERT INTO chunk_fts(rowid, content, symbol, path)
    VALUES (new.id, new.content, new.symbol, (SELECT path FROM file WHERE id = new.file_id));
END;

CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT;
