-- Step 3.1: notes (markdown frontmatter, title, type, tags) and the links between them.
CREATE TABLE note(
    file_id INTEGER PRIMARY KEY REFERENCES file ON DELETE CASCADE,
    title TEXT NOT NULL,
    type TEXT NOT NULL,
    tags_json TEXT NOT NULL,
    meta_json TEXT NOT NULL
) STRICT;
CREATE INDEX note_type ON note(type);

-- `target_path`: a path in the same source, or `[[key]]` (lowercased title or stem) for a
-- wiki link, matched when backlinks are read so the order files are indexed in does not matter.
CREATE TABLE link(
    from_file INTEGER NOT NULL REFERENCES file ON DELETE CASCADE,
    target_path TEXT NOT NULL,
    PRIMARY KEY(from_file, target_path)
) STRICT, WITHOUT ROWID;
CREATE INDEX link_target ON link(target_path);

-- Markdown indexed before this migration has no note rows: make the next `hoard index` redo it.
UPDATE file SET hash = '' WHERE lang = 'markdown';
