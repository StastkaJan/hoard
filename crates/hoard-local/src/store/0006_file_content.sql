-- Step 4.3: a remote serves `read` for pushed sources (no root on its disk) from the file row.
-- NULL for files on this host's disk. Pushed sources are the `source` rows with root ''.
ALTER TABLE file ADD COLUMN content TEXT;
