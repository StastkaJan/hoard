-- Milestone 1: sources, files, chunks, keyword index. See docs/architecture.md, Data model.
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

-- Contentless-delete, not external content: path lives on `file`, and a cascade-fired delete
-- trigger cannot reliably re-read the parent row to hand FTS5 the exact old values that an
-- external-content 'delete' needs. Here deleting by rowid is enough; text is read from `chunk`.
CREATE VIRTUAL TABLE chunk_fts USING fts5(
    content, symbol, path, content = '', contentless_delete = 1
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
