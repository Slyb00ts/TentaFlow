-- =============================================================================
-- File: addons/notes/migrations/007_collab.sql
-- Purpose: N4 collaborative editing data layer. Additive (no table rebuild):
--          notes.title / notes.content and their write stamps stay until a
--          later migration drops them, once every node holds the initial
--          updates.
--          * note_updates: Yjs v1 updates of a note's document, the source of
--            truth for its text. Written only by Core, insert-only
--            (INSERT OR IGNORE), replicated.
--          * note_versions: the document's version history - snapshots
--            of its state that note_updates rebuild. Written only by Core,
--            replicated.
--          * attachments: metadata of a note's files in the shape Core's
--            addon file store requires ([[file_store]], plan N4 P4d.3); the
--            bytes live in that store. Written only by Core, replicated.
--          * note_view (manifest [[local_table]], never replicated): the
--            document materialized on this node - title, canonical
--            markdown, state vector, digest. The addon writes it from the
--            on_collab_materialize export; the word-search index and the
--            change clock follow it through triggers.
--          Backfill is deterministic: constants live in this file, order is
--          by note id, no clock and no randomness.
-- =============================================================================

-- ---------------------------------------------------------------------------
-- Replicated tables (written by Core only)
-- ---------------------------------------------------------------------------

-- One update of a note's document. id = hex digest named by the writer (the
-- initial update: of the note id and its text, so two nodes building it from
-- the same text hit the same key; any other update: of the note id and its
-- bytes, so identical bytes in two notes are two rows). The
-- foreign key is immediate on purpose: a replicated update that arrives
-- before its note row fails with a foreign-key error, which the replicated
-- apply path keeps as a retryable ordering gap.
CREATE TABLE IF NOT EXISTS note_updates (
  id             TEXT PRIMARY KEY,
  note_id        TEXT NOT NULL REFERENCES notes(id),
  -- 0 initial (built from notes.content), 1 editor, 2 write without a client
  -- (tool, block, job).
  kind           INTEGER NOT NULL CHECK (kind IN (0, 1, 2)),
  -- Yjs v1 update bytes ("update" is an SQL keyword).
  data           BLOB NOT NULL,
  author_user_id TEXT NOT NULL,
  -- '' for the initial update: every node writes the same row.
  node_id        TEXT NOT NULL,
  -- Unix ms; the initial update takes notes.created_at (seconds) * 1000.
  created_at     INTEGER NOT NULL
);

-- One version of a note's document: a Yjs snapshot (delete set and state
-- vector, lib0 v1) that the note's update rows rebuild, so the updates are
-- compacted only by merging without garbage collection and by an explicit
-- list of row ids. id = hex digest of the note id and the snapshot: the same
-- state recorded on two nodes is one row. Core writes every row by one
-- upsert: the row recorded first (created_at, then node_id) keeps the
-- version's facts, the newest naming (name_ms, then name_by) its name, so
-- nodes that see the writes in any order hold the same row.
CREATE TABLE IF NOT EXISTS note_versions (
  id             TEXT PRIMARY KEY,
  note_id        TEXT NOT NULL REFERENCES notes(id),
  -- 0 session (the room closed or idled after edits), 1 restore, 2 write
  -- without a client while no room was open.
  kind           INTEGER NOT NULL CHECK (kind IN (0, 1, 2)),
  snapshot       BLOB NOT NULL,
  -- CBOR array of the user ids whose updates the version adds, sorted.
  authors        BLOB NOT NULL,
  -- Units (UTF-16 characters, one per block and formatting change) the
  -- version made visible and removed against the version before it.
  ins_chars      INTEGER NOT NULL,
  del_chars      INTEGER NOT NULL,
  -- id of the version a restore wrote back.
  restored_from  TEXT,
  name           TEXT,
  name_ms        INTEGER NOT NULL DEFAULT 0,
  name_by        TEXT NOT NULL DEFAULT '',
  node_id        TEXT NOT NULL,
  -- Unix ms.
  created_at     INTEGER NOT NULL
);

-- A file of a note. id = hex digest of (store, note, content), so the same
-- image in two notes is two rows and access follows the note. A removed
-- file is a tombstone (deleted_at), never a DELETE: a late replicated
-- UPDATE of the row still finds it. width / height are the addon's own
-- columns, which Core does not write.
CREATE TABLE IF NOT EXISTS attachments (
  id             TEXT PRIMARY KEY,
  note_id        TEXT NOT NULL REFERENCES notes(id),
  -- Hex, 64 characters.
  sha256         TEXT NOT NULL,
  size           INTEGER NOT NULL,
  mime           TEXT NOT NULL,
  name           TEXT NOT NULL DEFAULT '',
  -- 0 replicated bytes, 1 fetched from a holder on demand.
  mode           INTEGER NOT NULL CHECK (mode IN (0, 1)),
  origin_node_id TEXT NOT NULL,
  author_user_id TEXT NOT NULL,
  created_at     INTEGER NOT NULL,
  deleted_at     INTEGER,
  width          INTEGER,
  height         INTEGER
);

-- ---------------------------------------------------------------------------
-- Node-local materialization
-- ---------------------------------------------------------------------------

-- A note's document as this node last materialized it. Until Core
-- materializes the document (content_state IS NULL) the row mirrors
-- notes.title / notes.content (notes_view_legacy below).
CREATE TABLE IF NOT EXISTS note_view (
  note_id         TEXT PRIMARY KEY,
  title           TEXT NOT NULL DEFAULT '',
  -- Canonical markdown.
  content         TEXT NOT NULL DEFAULT '',
  -- State vector of the materialized document; NULL = text from notes.
  content_state   BLOB,
  -- SHA-256 of the canonical markdown, 32 bytes; NULL until materialized.
  content_sha256  BLOB,
  word_count      INTEGER NOT NULL DEFAULT 0,
  -- Document schema of the materialization; 0 = text from notes.
  schema_version  INTEGER NOT NULL DEFAULT 0,
  materialized_ms INTEGER NOT NULL DEFAULT 0,
  -- created_at of the newest document update the materialization covered,
  -- in ms: when the note was last edited (an edit in a room never moves
  -- notes.updated_at). 0 = text from notes.
  edited_ms       INTEGER NOT NULL DEFAULT 0,
  -- Change clock value of the last title / content change, written by
  -- triggers only.
  feed_seq        INTEGER NOT NULL DEFAULT 0
);

-- ---------------------------------------------------------------------------
-- Analysis ownership
-- ---------------------------------------------------------------------------

-- A queued analysis of a live note runs on one node: owner_node is the addon
-- node id that queued it ('' = a cleanup every node computes alike, due
-- anywhere only for a deleted note). job identifies the run, so a worker
-- finishes or fails only the run it read; a materialization names it by the
-- merged content, so the same content is queued once.
ALTER TABLE analysis_queue ADD COLUMN owner_node TEXT NOT NULL DEFAULT '';
ALTER TABLE analysis_queue ADD COLUMN job TEXT NOT NULL DEFAULT '';

-- Rows queued before this migration go to the node that last wrote the note
-- (its write stamps replicate, so every node picks the same one). A note no
-- stamped write ever reached keeps no owner: its analysis waits for its next
-- edit, and its cleanup stays anyone's.
UPDATE analysis_queue SET owner_node = COALESCE((
  SELECT COALESCE(NULLIF(NULLIF(n.content_by, '~'), ''), NULLIF(NULLIF(n.title_by, '~'), ''),
                  NULLIF(NULLIF(n.props_by, '~'), ''), NULLIF(NULLIF(n.folder_by, '~'), ''), '')
  FROM notes n WHERE n.id = analysis_queue.note_id AND n.deleted_at IS NULL), '');

-- Node-local guard of publishing analysis results: the first statement of a
-- publishing transaction records its run here, and the trigger below aborts
-- the whole transaction once the run is no longer current - another job in
-- the queue, another text (`note_view.feed_seq`) or, for the cleanup of a
-- deleted note (feed_seq NULL), a note that is live again. The statement
-- writes only this local table; the trigger reads the replicated ones, so
-- the host never sees one statement touching both.
CREATE TABLE IF NOT EXISTS analysis_publish (
  note_id  TEXT PRIMARY KEY,
  job      TEXT NOT NULL,
  feed_seq INTEGER
);

CREATE TRIGGER IF NOT EXISTS analysis_publish_guard BEFORE INSERT ON analysis_publish
WHEN NOT EXISTS (SELECT 1 FROM analysis_queue q WHERE q.note_id = new.note_id AND q.job = new.job)
  OR CASE WHEN new.feed_seq IS NULL
       THEN EXISTS (SELECT 1 FROM notes n WHERE n.id = new.note_id AND n.deleted_at IS NULL)
       ELSE NOT EXISTS (SELECT 1 FROM notes n JOIN note_view v ON v.note_id = n.id
                        WHERE n.id = new.note_id AND n.deleted_at IS NULL
                          AND v.feed_seq = new.feed_seq)
     END
BEGIN
  SELECT RAISE(ABORT, 'analysis superseded');
END;

-- ---------------------------------------------------------------------------
-- Backfill (before the triggers exist, so it moves no clock: the text is
-- the one notes and the word-search index already hold)
-- ---------------------------------------------------------------------------

INSERT INTO note_view (note_id, title, content)
SELECT id, title, content FROM notes WHERE purged_at IS NULL ORDER BY id;

-- ---------------------------------------------------------------------------
-- Indexes
-- ---------------------------------------------------------------------------

CREATE INDEX IF NOT EXISTS ix_note_updates_note ON note_updates(note_id);
CREATE INDEX IF NOT EXISTS ix_note_versions_note ON note_versions(note_id, created_at, id);
CREATE INDEX IF NOT EXISTS ix_attachments_scope ON attachments(note_id);
CREATE INDEX IF NOT EXISTS ix_attachments_sha ON attachments(sha256);
CREATE INDEX IF NOT EXISTS ix_note_view_feed_seq ON note_view(feed_seq);

-- ---------------------------------------------------------------------------
-- Triggers. A write to note_view (local) fires only writes to local tables:
-- Core refuses a local statement whose triggers write a replicated table, so
-- note_view has its own feed_seq instead of moving notes.feed_seq. Writes
-- to notes (replicated) may write note_view and the other local tables.
-- No trigger here relies on INSERT OR IGNORE: under an upsert's DO UPDATE
-- SQLite runs the fired triggers with ABORT, overriding their own clause.
-- ---------------------------------------------------------------------------

-- Text from notes until the document is materialized ------------------------
-- Covers notes written by the pre-N4 save paths and a replicated note row
-- that arrives before Core materializes its document. Reads the stored row,
-- not new.*, so a purge trigger that ran first in the same statement wins.

CREATE TRIGGER IF NOT EXISTS notes_view_legacy_ai AFTER INSERT ON notes
BEGIN
  INSERT INTO note_view (note_id, title, content)
  SELECT n.id, n.title, n.content FROM notes n WHERE n.id = new.id AND n.purged_at IS NULL
  ON CONFLICT(note_id) DO UPDATE SET title = excluded.title, content = excluded.content
  WHERE note_view.content_state IS NULL;
END;

CREATE TRIGGER IF NOT EXISTS notes_view_legacy_au AFTER UPDATE OF title, content ON notes
WHEN old.title IS NOT new.title OR old.content IS NOT new.content
BEGIN
  INSERT INTO note_view (note_id, title, content)
  SELECT n.id, n.title, n.content FROM notes n WHERE n.id = new.id AND n.purged_at IS NULL
  ON CONFLICT(note_id) DO UPDATE SET title = excluded.title, content = excluded.content
  WHERE note_view.content_state IS NULL;
END;

-- Change clock of the materialized text -----------------------------------------

CREATE TRIGGER IF NOT EXISTS note_view_feed_ai AFTER INSERT ON note_view
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE note_view SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE note_id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS note_view_feed_au AFTER UPDATE OF title, content ON note_view
WHEN old.title IS NOT new.title OR old.content IS NOT new.content
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE note_view SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE note_id = new.note_id;
END;

-- Word search moves from notes to note_view ------------------------------------
-- The row exists only for a live note (not trashed, not purged); title and
-- body come from note_view, trash state from notes.

DROP TRIGGER IF EXISTS notes_fts_ai;
DROP TRIGGER IF EXISTS notes_fts_au;

CREATE TRIGGER IF NOT EXISTS note_view_fts_ai AFTER INSERT ON note_view
WHEN EXISTS (SELECT 1 FROM notes n WHERE n.id = new.note_id AND n.deleted_at IS NULL AND n.purged_at IS NULL)
BEGIN
  INSERT INTO note_fts_keys (note_id) SELECT new.note_id
   WHERE NOT EXISTS (SELECT 1 FROM note_fts_keys WHERE note_id = new.note_id);
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.note_id);
  INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
  SELECT k.id, new.note_id, new.title, new.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = new.note_id), ''),
         CASE WHEN instr(new.title || ' ' || new.content, 'ł') > 0 OR instr(new.title || ' ' || new.content, 'Ł') > 0 OR instr(new.title || ' ' || new.content, 'ø') > 0 OR instr(new.title || ' ' || new.content, 'Ø') > 0 OR instr(new.title || ' ' || new.content, 'ß') > 0 OR instr(new.title || ' ' || new.content, 'ẞ') > 0 OR instr(new.title || ' ' || new.content, 'đ') > 0 OR instr(new.title || ' ' || new.content, 'Đ') > 0 OR instr(new.title || ' ' || new.content, 'æ') > 0 OR instr(new.title || ' ' || new.content, 'Æ') > 0 OR instr(new.title || ' ' || new.content, 'œ') > 0 OR instr(new.title || ' ' || new.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(new.title || ' ' || new.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
  FROM note_fts_keys k WHERE k.note_id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS note_view_fts_au AFTER UPDATE OF title, content ON note_view
WHEN (old.title IS NOT new.title OR old.content IS NOT new.content)
  AND EXISTS (SELECT 1 FROM notes n WHERE n.id = new.note_id AND n.deleted_at IS NULL AND n.purged_at IS NULL)
BEGIN
  INSERT INTO note_fts_keys (note_id) SELECT new.note_id
   WHERE NOT EXISTS (SELECT 1 FROM note_fts_keys WHERE note_id = new.note_id);
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.note_id);
  INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
  SELECT k.id, new.note_id, new.title, new.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = new.note_id), ''),
         CASE WHEN instr(new.title || ' ' || new.content, 'ł') > 0 OR instr(new.title || ' ' || new.content, 'Ł') > 0 OR instr(new.title || ' ' || new.content, 'ø') > 0 OR instr(new.title || ' ' || new.content, 'Ø') > 0 OR instr(new.title || ' ' || new.content, 'ß') > 0 OR instr(new.title || ' ' || new.content, 'ẞ') > 0 OR instr(new.title || ' ' || new.content, 'đ') > 0 OR instr(new.title || ' ' || new.content, 'Đ') > 0 OR instr(new.title || ' ' || new.content, 'æ') > 0 OR instr(new.title || ' ' || new.content, 'Æ') > 0 OR instr(new.title || ' ' || new.content, 'œ') > 0 OR instr(new.title || ' ' || new.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(new.title || ' ' || new.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
  FROM note_fts_keys k WHERE k.note_id = new.note_id;
END;

-- A note row inserted over a kept view (accept_remote deletes the row, then
-- inserts it) gets its row back even when the text did not change. Reads
-- the stored row: a purge trigger may have run first.
CREATE TRIGGER IF NOT EXISTS notes_fts_view_ai AFTER INSERT ON notes
WHEN EXISTS (SELECT 1 FROM notes n WHERE n.id = new.id AND n.deleted_at IS NULL AND n.purged_at IS NULL)
BEGIN
  INSERT INTO note_fts_keys (note_id) SELECT new.id
   WHERE EXISTS (SELECT 1 FROM note_view v WHERE v.note_id = new.id)
     AND NOT EXISTS (SELECT 1 FROM note_fts_keys WHERE note_id = new.id);
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.id);
  INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
  SELECT k.id, new.id, v.title, v.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = new.id), ''),
         CASE WHEN instr(v.title || ' ' || v.content, 'ł') > 0 OR instr(v.title || ' ' || v.content, 'Ł') > 0 OR instr(v.title || ' ' || v.content, 'ø') > 0 OR instr(v.title || ' ' || v.content, 'Ø') > 0 OR instr(v.title || ' ' || v.content, 'ß') > 0 OR instr(v.title || ' ' || v.content, 'ẞ') > 0 OR instr(v.title || ' ' || v.content, 'đ') > 0 OR instr(v.title || ' ' || v.content, 'Đ') > 0 OR instr(v.title || ' ' || v.content, 'æ') > 0 OR instr(v.title || ' ' || v.content, 'Æ') > 0 OR instr(v.title || ' ' || v.content, 'œ') > 0 OR instr(v.title || ' ' || v.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(v.title || ' ' || v.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
  FROM note_fts_keys k JOIN note_view v ON v.note_id = k.note_id
  WHERE k.note_id = new.id;
END;

-- Trash, restore and purge drop or rebuild the row from note_view.
CREATE TRIGGER IF NOT EXISTS notes_fts_trash AFTER UPDATE OF deleted_at, purged_at ON notes
WHEN old.deleted_at IS NOT new.deleted_at OR old.purged_at IS NOT new.purged_at
BEGIN
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.id);
  INSERT INTO note_fts_keys (note_id) SELECT new.id
   WHERE new.deleted_at IS NULL AND new.purged_at IS NULL
     AND NOT EXISTS (SELECT 1 FROM note_fts_keys WHERE note_id = new.id);
  INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
  SELECT k.id, new.id, v.title, v.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = new.id), ''),
         CASE WHEN instr(v.title || ' ' || v.content, 'ł') > 0 OR instr(v.title || ' ' || v.content, 'Ł') > 0 OR instr(v.title || ' ' || v.content, 'ø') > 0 OR instr(v.title || ' ' || v.content, 'Ø') > 0 OR instr(v.title || ' ' || v.content, 'ß') > 0 OR instr(v.title || ' ' || v.content, 'ẞ') > 0 OR instr(v.title || ' ' || v.content, 'đ') > 0 OR instr(v.title || ' ' || v.content, 'Đ') > 0 OR instr(v.title || ' ' || v.content, 'æ') > 0 OR instr(v.title || ' ' || v.content, 'Æ') > 0 OR instr(v.title || ' ' || v.content, 'œ') > 0 OR instr(v.title || ' ' || v.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(v.title || ' ' || v.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
  FROM note_fts_keys k JOIN note_view v ON v.note_id = k.note_id
  WHERE k.note_id = new.id AND new.deleted_at IS NULL AND new.purged_at IS NULL;
END;

-- Purge ---------------------------------------------------------------------------
-- A purged note keeps no document, no history and no view, and every file of it is a
-- tombstone, on every node and whatever arrives later. Updates are deleted
-- (insert-only, nothing ever updates them); attachment rows stay as
-- tombstones dated by the earliest purge request, so nodes that saw the
-- requests in another order write the same value, and the file store
-- reclaims the bytes. The trash touches none of it: a restore brings back
-- the whole history.

CREATE TRIGGER IF NOT EXISTS notes_collab_purged AFTER UPDATE OF purged_at ON notes
WHEN old.purged_at IS NULL AND new.purged_at IS NOT NULL
BEGIN
  DELETE FROM note_updates WHERE note_id = new.id;
  DELETE FROM note_versions WHERE note_id = new.id;
  DELETE FROM note_view WHERE note_id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS note_purges_attachments AFTER INSERT ON note_purges
BEGIN
  UPDATE attachments
     SET deleted_at = MIN(COALESCE(deleted_at, (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id)),
                          (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id))
   WHERE note_id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS note_updates_purged AFTER INSERT ON note_updates
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
BEGIN
  DELETE FROM note_updates WHERE id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS note_versions_purged AFTER INSERT ON note_versions
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
BEGIN
  DELETE FROM note_versions WHERE id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS attachments_purged AFTER INSERT ON attachments
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
BEGIN
  UPDATE attachments
     SET deleted_at = MIN(COALESCE(deleted_at, (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id)),
                          (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id))
   WHERE id = new.id;
END;

-- Core revives a deleted file row by UPDATE (a file committed again, or a
-- replicated revive that arrives after the purge): in a purged note the row
-- stays a tombstone, dated by the earliest purge request like above.
CREATE TRIGGER IF NOT EXISTS attachments_purged_revive AFTER UPDATE OF deleted_at ON attachments
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
 AND (new.deleted_at IS NULL
      OR new.deleted_at > (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id))
BEGIN
  UPDATE attachments
     SET deleted_at = (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id)
   WHERE id = new.id;
END;

-- A materialization that lands after the purge (Core read the document
-- before it) leaves nothing behind.
CREATE TRIGGER IF NOT EXISTS note_view_purged AFTER INSERT ON note_view
WHEN EXISTS (SELECT 1 FROM notes n WHERE n.id = new.note_id AND n.purged_at IS NOT NULL)
BEGIN
  DELETE FROM note_view WHERE note_id = new.note_id;
END;
