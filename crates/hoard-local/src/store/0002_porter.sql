-- Stemmed keyword index: `parsing` matches `parse`. Same shape and triggers as 0001.
DROP TRIGGER chunk_ai;
DROP TRIGGER chunk_ad;
DROP TRIGGER chunk_au;
DROP TABLE chunk_fts;

CREATE VIRTUAL TABLE chunk_fts USING fts5(
    content, symbol, path, content = '', contentless_delete = 1,
    tokenize = 'porter unicode61'
);

INSERT INTO chunk_fts(rowid, content, symbol, path)
SELECT c.id, c.content, c.symbol, f.path FROM chunk c JOIN file f ON f.id = c.file_id;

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
