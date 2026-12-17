-- =============================================================================
-- File: addons/notes/migrations/006_workspace.sql
-- Purpose: N3 workspace data layer. Additive only (no table rebuild), so an
--          older binary keeps writing notes after a rollback: the triggers
--          use built-in SQL functions and the tables below only.
--          * notes: folder, pin, explicit tags (props_json), last-writer-wins
--            stamps (<field>_ms + <field>_by node id) of title, content,
--            props, pin, folder and trash state, purge tombstone (purged_at)
--            and the node-local change clock value (feed_seq, written by
--            triggers only).
--          * note_shares: revoked tombstone and last-writer-wins stamps.
--          * note_purges: replicated purge requests; a trigger turns the
--            note into a tombstone, whatever arrived before.
--          * folders: per-owner tree with fractional positions.
--          * note_title_aliases: former titles still named by wiki-links.
--          * node-local (manifest [[local_table]], never replicated):
--            note_tags (index of explicit + `#tag` tags), note_wikilinks,
--            note_title_norms, note_fts + note_fts_keys (word search),
--            note_feed_clock, note_feed_removals, note_feed_marks,
--            note_feed_members, note_drafts, note_node.
--          Backfill is deterministic: constants live in this file, order is
--          by note id, no clock and no randomness - every node migrating the
--          same rows ends with the same bytes.
-- =============================================================================

-- ---------------------------------------------------------------------------
-- notes: new columns
-- ---------------------------------------------------------------------------

-- NULL = root. Only the owner's notes sit in folders.
ALTER TABLE notes ADD COLUMN folder_id TEXT;
ALTER TABLE notes ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
-- {"tags": [...]}: explicit tags; further properties come with later stages.
ALTER TABLE notes ADD COLUMN props_json TEXT NOT NULL DEFAULT '{}';
-- Write stamps of the last accepted value per field: (ms, writer node id).
-- A write replaces a field only when its stamp is greater, compared as the
-- pair, so replicas applying the same writes in any order converge, also
-- when two nodes picked the same millisecond. trash_* covers deleted_at.
ALTER TABLE notes ADD COLUMN title_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN title_by TEXT NOT NULL DEFAULT '';
ALTER TABLE notes ADD COLUMN content_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN content_by TEXT NOT NULL DEFAULT '';
ALTER TABLE notes ADD COLUMN props_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN props_by TEXT NOT NULL DEFAULT '';
ALTER TABLE notes ADD COLUMN pinned_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN pinned_by TEXT NOT NULL DEFAULT '';
ALTER TABLE notes ADD COLUMN folder_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN folder_by TEXT NOT NULL DEFAULT '';
ALTER TABLE notes ADD COLUMN trash_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN trash_by TEXT NOT NULL DEFAULT '';
-- Purge tombstone: the row stays (a late replicated UPDATE still finds it),
-- its text is gone. A purged note is always trashed too (deleted_at set).
ALTER TABLE notes ADD COLUMN purged_at INTEGER;
-- Node-local change counter value of the row's last visible change.
ALTER TABLE notes ADD COLUMN feed_seq INTEGER NOT NULL DEFAULT 0;

-- note_shares: a share's state (access, revoked) is one last-writer-wins
-- unit stamped (share_ms, share_by), written only by an upsert on the full
-- key; created_by/created_at name the winning write. A revoke is a stamped
-- tombstone (revoked = 1), never a DELETE, and no share write is an UPDATE
-- that may match no row on a replica. ACL reads skip revoked rows.
ALTER TABLE note_shares ADD COLUMN revoked INTEGER NOT NULL DEFAULT 0;
ALTER TABLE note_shares ADD COLUMN share_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE note_shares ADD COLUMN share_by TEXT NOT NULL DEFAULT '';

-- ---------------------------------------------------------------------------
-- New tables
-- ---------------------------------------------------------------------------

-- Folder tree of one owner. position = fractional key compared as text, so a
-- move never renumbers the siblings. deleted_at = trashed with its notes.
CREATE TABLE IF NOT EXISTS folders (
  id            TEXT PRIMARY KEY,
  org_id        TEXT NOT NULL,
  owner_user_id TEXT NOT NULL,
  parent_id     TEXT,
  name          TEXT NOT NULL,
  position      TEXT NOT NULL,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL,
  deleted_at    INTEGER,
  feed_seq      INTEGER NOT NULL DEFAULT 0,
  -- Last-writer-wins stamps (ms, writer node id), as on notes: name, place
  -- (parent_id with position) and trash state (deleted_at).
  name_ms       INTEGER NOT NULL DEFAULT 0,
  name_by       TEXT NOT NULL DEFAULT '',
  place_ms      INTEGER NOT NULL DEFAULT 0,
  place_by      TEXT NOT NULL DEFAULT '',
  trash_ms      INTEGER NOT NULL DEFAULT 0,
  trash_by      TEXT NOT NULL DEFAULT ''
);

-- Former titles of a note that wiki-links of other notes still name.
-- Replicated: every node resolves an old link the same way.
CREATE TABLE IF NOT EXISTS note_title_aliases (
  note_id    TEXT NOT NULL,
  title_norm TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (note_id, title_norm)
);

-- A purge request for one trash event of a note (its deleted_at). Inserted,
-- never updated, so it never waits as an ordering gap. Any request purges
-- the note on every node, a concurrent restore of the same event included:
-- the tombstone depends only on the set of requests, never on what else
-- arrived first.
CREATE TABLE IF NOT EXISTS note_purges (
  note_id    TEXT NOT NULL,
  deleted_at INTEGER NOT NULL,
  purged_at  INTEGER NOT NULL,
  PRIMARY KEY (note_id, deleted_at)
);

-- This node's identity for write stamps and for the trash retention, which
-- runs only on the node that trashed a note. Random by design and node-local.
CREATE TABLE IF NOT EXISTS note_node (
  id      INTEGER PRIMARY KEY CHECK (id = 1),
  node_id TEXT NOT NULL
);

-- Draft note ids issued to a user by this node; a note is created under a
-- draft id only by the user it was issued to.
CREATE TABLE IF NOT EXISTS note_drafts (
  id        TEXT PRIMARY KEY,
  user_id   TEXT NOT NULL,
  issued_at INTEGER NOT NULL
);

-- Directory snapshot of the fan-out: a user who lost a group (or the
-- account) gets their open tabs reset, since shares they no longer match
-- changed no note row.
CREATE TABLE IF NOT EXISTS note_feed_members (
  user_id TEXT PRIMARY KEY,
  groups  TEXT NOT NULL,
  active  INTEGER NOT NULL
);

-- [[...]] links of a note, unresolved: the target is resolved per reader.
CREATE TABLE IF NOT EXISTS note_wikilinks (
  src_note_id  TEXT NOT NULL,
  ord          INTEGER NOT NULL,
  target_norm  TEXT NOT NULL,
  target_title TEXT NOT NULL,
  anchor       TEXT,
  label        TEXT,
  PRIMARY KEY (src_note_id, ord)
);

-- Folded current title (the fold is the addon's, SQL cannot compute it).
CREATE TABLE IF NOT EXISTS note_title_norms (
  note_id    TEXT PRIMARY KEY,
  title_norm TEXT NOT NULL
);

-- The node's change clock: seq moves on every visible change of a note,
-- share or folder.
CREATE TABLE IF NOT EXISTS note_feed_clock (
  id  INTEGER PRIMARY KEY CHECK (id = 1),
  seq INTEGER NOT NULL
);

-- Who may have lost a note at which seq: every share subject of a trashed
-- note, the subject of a share removed, the owner of a purged note and the
-- previous owner of a note given away ('owner'); note_id '*' with a 'user'
-- subject = that user lost directory membership (any note). A reader's
-- catch-up resolves the rows matching it, so a removal costs a full list
-- only to whoever really lost something. Kept beyond the fan-out mark up to
-- a row budget; 'removals_floor' in note_feed_marks is the highest seq
-- pruned, and a cursor below it is reset.
CREATE TABLE IF NOT EXISTS note_feed_removals (
  seq          INTEGER NOT NULL,
  note_id      TEXT NOT NULL,
  subject_type TEXT NOT NULL,
  subject_id   TEXT NOT NULL,
  PRIMARY KEY (seq, note_id, subject_type, subject_id)
);

-- Progress marks of the service tick: 'indexed' (tags, wiki-links and title
-- norms derived up to this seq), 'fanout' (changes sent to readers) and
-- 'removals_floor' (removal rows pruned up to this seq).
CREATE TABLE IF NOT EXISTS note_feed_marks (
  name TEXT PRIMARY KEY,
  seq  INTEGER NOT NULL
);

-- Stable integer key of a note's word-search row. The FTS rowid must not be
-- the implicit rowid of notes (VACUUM may renumber it); an INTEGER PRIMARY
-- KEY never changes, and a delete by rowid avoids scanning the index.
CREATE TABLE IF NOT EXISTS note_fts_keys (
  id      INTEGER PRIMARY KEY,
  note_id TEXT NOT NULL UNIQUE
);

-- Word search over live notes. `extra` holds a transliterated copy of title
-- and content for notes with letters unicode61 cannot fold (ł, ø, ß, ...),
-- empty otherwise. bm25 weights are positional over every column:
-- bm25(note_fts, 0.0, 10.0, 1.0, 4.0, 1.0).
CREATE VIRTUAL TABLE IF NOT EXISTS note_fts USING fts5(
  note_id UNINDEXED, title, body, tags, extra,
  tokenize = 'unicode61 remove_diacritics 2'
);

-- ---------------------------------------------------------------------------
-- Backfill (before the triggers exist, so it does not move the clock)
-- ---------------------------------------------------------------------------

-- Notes deleted before N3 go to the trash, which keeps them 30 days from a
-- fixed date, 2026-12-10T00:00:00Z (1796860800), not from the moment each
-- node migrates (R5: every node writes the same value). The date is the day
-- this migration was written, so it is never in the future.
UPDATE notes SET deleted_at = MAX(deleted_at, 1796860800) WHERE deleted_at IS NOT NULL;

UPDATE note_shares SET share_ms = created_at * 1000;

UPDATE notes SET title_ms = updated_at * 1000, content_ms = updated_at * 1000,
  props_ms = updated_at * 1000, trash_ms = updated_at * 1000;

UPDATE notes SET props_json = (
  SELECT json_object('tags', json_group_array(t.tag ORDER BY t.tag))
  FROM note_tags t WHERE t.note_id = notes.id
)
WHERE EXISTS (SELECT 1 FROM note_tags t WHERE t.note_id = notes.id);

UPDATE notes SET feed_seq = r.rn
FROM (SELECT id, ROW_NUMBER() OVER (ORDER BY id) AS rn FROM notes) AS r
WHERE r.id = notes.id;

INSERT OR IGNORE INTO note_feed_clock (id, seq)
SELECT 1, COUNT(*) FROM notes;

-- Tags and wiki-links in the text of existing notes need the addon's parser:
-- the service tick derives them from seq 0 on. Nothing is owed to open
-- panels yet.
INSERT OR IGNORE INTO note_feed_marks (name, seq) VALUES ('indexed', 0);
INSERT OR IGNORE INTO note_feed_marks (name, seq)
SELECT 'fanout', seq FROM note_feed_clock WHERE id = 1;
INSERT OR IGNORE INTO note_feed_marks (name, seq) VALUES ('removals_floor', 0);

INSERT INTO note_fts_keys (note_id)
SELECT id FROM notes WHERE deleted_at IS NULL ORDER BY id;

INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
SELECT k.id, n.id, n.title, n.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = n.id), ''),
       CASE WHEN instr(n.title || ' ' || n.content, 'ł') > 0 OR instr(n.title || ' ' || n.content, 'Ł') > 0 OR instr(n.title || ' ' || n.content, 'ø') > 0 OR instr(n.title || ' ' || n.content, 'Ø') > 0 OR instr(n.title || ' ' || n.content, 'ß') > 0 OR instr(n.title || ' ' || n.content, 'ẞ') > 0 OR instr(n.title || ' ' || n.content, 'đ') > 0 OR instr(n.title || ' ' || n.content, 'Đ') > 0 OR instr(n.title || ' ' || n.content, 'æ') > 0 OR instr(n.title || ' ' || n.content, 'Æ') > 0 OR instr(n.title || ' ' || n.content, 'œ') > 0 OR instr(n.title || ' ' || n.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(n.title || ' ' || n.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
FROM note_fts_keys k JOIN notes n ON n.id = k.note_id
ORDER BY k.id;

-- ---------------------------------------------------------------------------
-- Indexes
-- ---------------------------------------------------------------------------

CREATE INDEX IF NOT EXISTS ix_notes_feed_seq ON notes(feed_seq);
CREATE INDEX IF NOT EXISTS ix_notes_owner_folder ON notes(owner_user_id, folder_id);
CREATE INDEX IF NOT EXISTS ix_folders_owner_parent ON folders(owner_user_id, parent_id);
CREATE INDEX IF NOT EXISTS ix_folders_feed_seq ON folders(feed_seq);
CREATE INDEX IF NOT EXISTS ix_note_wikilinks_target ON note_wikilinks(target_norm);
CREATE INDEX IF NOT EXISTS ix_note_title_norms_norm ON note_title_norms(title_norm);
CREATE INDEX IF NOT EXISTS ix_note_title_aliases_norm ON note_title_aliases(title_norm);
CREATE INDEX IF NOT EXISTS ix_notes_trash ON notes(deleted_at) WHERE deleted_at IS NOT NULL;

-- ---------------------------------------------------------------------------
-- Triggers. They run the same for a local write, a replicated replay and
-- accept_remote (which deletes the row by key, then inserts it). Their own
-- writes are not captured for replication. UPDATE triggers list the columns
-- they watch, never feed_seq (the clock write would re-fire them), and skip
-- an UPDATE that changed nothing (a stale last-writer-wins write).
-- ---------------------------------------------------------------------------

-- Change clock -----------------------------------------------------------------

CREATE TRIGGER IF NOT EXISTS notes_feed_ai AFTER INSERT ON notes
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS notes_feed_au
AFTER UPDATE OF title, content, owner_user_id, origin, updated_at, deleted_at,
                folder_id, pinned, props_json, purged_at ON notes
WHEN old.title IS NOT new.title OR old.content IS NOT new.content
  OR old.owner_user_id IS NOT new.owner_user_id OR old.origin IS NOT new.origin
  OR old.updated_at IS NOT new.updated_at OR old.deleted_at IS NOT new.deleted_at
  OR old.folder_id IS NOT new.folder_id OR old.pinned IS NOT new.pinned
  OR old.props_json IS NOT new.props_json OR old.purged_at IS NOT new.purged_at
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.id;
END;

-- Trash takes the note from every share subject (the owner keeps it in the
-- trash); a purge takes it from the owner; a new owner takes it from the old
-- one unless a share still reaches them, which the reader resolves. The
-- clock moves here too: the firing order against notes_feed_au is not
-- defined, and either order leaves rows and note above any older cursor.
CREATE TRIGGER IF NOT EXISTS notes_feed_removed
AFTER UPDATE OF deleted_at, purged_at, owner_user_id ON notes
WHEN (old.deleted_at IS NULL AND new.deleted_at IS NOT NULL)
  OR (old.purged_at IS NULL AND new.purged_at IS NOT NULL)
  OR old.owner_user_id IS NOT new.owner_user_id
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT c.seq, new.id, s.subject_type, s.subject_id
    FROM note_feed_clock c JOIN note_shares s ON s.note_id = new.id AND s.revoked = 0
   WHERE c.id = 1 AND old.deleted_at IS NULL AND new.deleted_at IS NOT NULL;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT seq, new.id, 'owner', new.owner_user_id FROM note_feed_clock
   WHERE id = 1 AND old.purged_at IS NULL AND new.purged_at IS NOT NULL;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT seq, new.id, 'owner', old.owner_user_id FROM note_feed_clock
   WHERE id = 1 AND old.owner_user_id IS NOT new.owner_user_id;
END;

-- A share in force appears, changes access or comes back after a revoke:
-- the note changed for its readers.
CREATE TRIGGER IF NOT EXISTS note_shares_feed_ai AFTER INSERT ON note_shares
WHEN new.revoked = 0
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS note_shares_feed_au AFTER UPDATE OF access, revoked ON note_shares
WHEN new.revoked = 0 AND (old.access IS NOT new.access OR old.revoked != 0)
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

-- A share in force revoked, or dropped with a purged note: its subject lost
-- the note.
CREATE TRIGGER IF NOT EXISTS note_shares_feed_revoked AFTER UPDATE OF revoked ON note_shares
WHEN old.revoked = 0 AND new.revoked != 0
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT seq, new.note_id, new.subject_type, new.subject_id FROM note_feed_clock WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS note_shares_feed_ad AFTER DELETE ON note_shares
WHEN old.revoked = 0
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT seq, old.note_id, old.subject_type, old.subject_id FROM note_feed_clock WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = old.note_id;
END;

CREATE TRIGGER IF NOT EXISTS folders_feed_ai AFTER INSERT ON folders
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE folders SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS folders_feed_au
AFTER UPDATE OF parent_id, name, position, deleted_at ON folders
WHEN old.parent_id IS NOT new.parent_id OR old.name IS NOT new.name
  OR old.position IS NOT new.position OR old.deleted_at IS NOT new.deleted_at
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE folders SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.id;
END;

-- Word search ------------------------------------------------------------------

CREATE TRIGGER IF NOT EXISTS notes_fts_ai AFTER INSERT ON notes
WHEN new.deleted_at IS NULL AND new.purged_at IS NULL
BEGIN
  INSERT OR IGNORE INTO note_fts_keys (note_id) VALUES (new.id);
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.id);
  INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
  SELECT k.id, new.id, new.title, new.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = new.id), ''),
         CASE WHEN instr(new.title || ' ' || new.content, 'ł') > 0 OR instr(new.title || ' ' || new.content, 'Ł') > 0 OR instr(new.title || ' ' || new.content, 'ø') > 0 OR instr(new.title || ' ' || new.content, 'Ø') > 0 OR instr(new.title || ' ' || new.content, 'ß') > 0 OR instr(new.title || ' ' || new.content, 'ẞ') > 0 OR instr(new.title || ' ' || new.content, 'đ') > 0 OR instr(new.title || ' ' || new.content, 'Đ') > 0 OR instr(new.title || ' ' || new.content, 'æ') > 0 OR instr(new.title || ' ' || new.content, 'Æ') > 0 OR instr(new.title || ' ' || new.content, 'œ') > 0 OR instr(new.title || ' ' || new.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(new.title || ' ' || new.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
  FROM note_fts_keys k WHERE k.note_id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS notes_fts_au
AFTER UPDATE OF title, content, deleted_at, purged_at ON notes
WHEN old.title IS NOT new.title OR old.content IS NOT new.content
  OR old.deleted_at IS NOT new.deleted_at OR old.purged_at IS NOT new.purged_at
BEGIN
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.id);
  INSERT OR IGNORE INTO note_fts_keys (note_id) SELECT new.id WHERE new.deleted_at IS NULL AND new.purged_at IS NULL;
  INSERT INTO note_fts (rowid, note_id, title, body, tags, extra)
  SELECT k.id, new.id, new.title, new.content, COALESCE((SELECT group_concat(t.tag, ' ' ORDER BY t.tag) FROM note_tags t WHERE t.note_id = new.id), ''),
         CASE WHEN instr(new.title || ' ' || new.content, 'ł') > 0 OR instr(new.title || ' ' || new.content, 'Ł') > 0 OR instr(new.title || ' ' || new.content, 'ø') > 0 OR instr(new.title || ' ' || new.content, 'Ø') > 0 OR instr(new.title || ' ' || new.content, 'ß') > 0 OR instr(new.title || ' ' || new.content, 'ẞ') > 0 OR instr(new.title || ' ' || new.content, 'đ') > 0 OR instr(new.title || ' ' || new.content, 'Đ') > 0 OR instr(new.title || ' ' || new.content, 'æ') > 0 OR instr(new.title || ' ' || new.content, 'Æ') > 0 OR instr(new.title || ' ' || new.content, 'œ') > 0 OR instr(new.title || ' ' || new.content, 'Œ') > 0
         THEN replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(replace(new.title || ' ' || new.content, 'ł', 'l'), 'Ł', 'l'), 'ø', 'o'), 'Ø', 'o'), 'ß', 'ss'), 'ẞ', 'ss'), 'đ', 'd'), 'Đ', 'd'), 'æ', 'ae'), 'Æ', 'ae'), 'œ', 'oe'), 'Œ', 'oe')
         ELSE '' END
  FROM note_fts_keys k WHERE k.note_id = new.id AND new.deleted_at IS NULL AND new.purged_at IS NULL;
END;

-- The tags column follows note_tags through the index writer (index.rs),
-- once per note: a trigger per tag row would rewrite the whole FTS row,
-- body included, for every tag.

-- Purge -------------------------------------------------------------------------
-- A purge request wins over every other write to the note, on every node and
-- in any arrival order: a restore of the same trash event that arrived first
-- is overridden, one arriving later loses to the tombstone's stamps (the
-- maximum ms, and '~' sorts after every hex node id). The tombstone's
-- deleted_at and purged_at are the smallest over the note's requests, so
-- nodes that saw the requests in another order still write the same bytes.
-- Shares and aliases of a tombstone are dropped, also when they arrive late.

CREATE TRIGGER IF NOT EXISTS note_purges_ai AFTER INSERT ON note_purges
BEGIN
  DELETE FROM note_shares WHERE note_id = new.note_id;
  DELETE FROM note_title_aliases WHERE note_id = new.note_id;
  UPDATE notes SET title = '', content = '', props_json = '{}', folder_id = NULL, pinned = 0,
    deleted_at = (SELECT MIN(p.deleted_at) FROM note_purges p WHERE p.note_id = new.note_id),
    purged_at = (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.note_id),
    title_ms = 9223372036854775807, title_by = '~', content_ms = 9223372036854775807, content_by = '~',
    props_ms = 9223372036854775807, props_by = '~', pinned_ms = 9223372036854775807, pinned_by = '~',
    folder_ms = 9223372036854775807, folder_by = '~', trash_ms = 9223372036854775807, trash_by = '~'
   WHERE id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS notes_purge_pending AFTER INSERT ON notes
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.id)
BEGIN
  UPDATE notes SET title = '', content = '', props_json = '{}', folder_id = NULL, pinned = 0,
    deleted_at = (SELECT MIN(p.deleted_at) FROM note_purges p WHERE p.note_id = new.id),
    purged_at = (SELECT MIN(p.purged_at) FROM note_purges p WHERE p.note_id = new.id),
    title_ms = 9223372036854775807, title_by = '~', content_ms = 9223372036854775807, content_by = '~',
    props_ms = 9223372036854775807, props_by = '~', pinned_ms = 9223372036854775807, pinned_by = '~',
    folder_ms = 9223372036854775807, folder_by = '~', trash_ms = 9223372036854775807, trash_by = '~'
   WHERE id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS note_shares_purged AFTER INSERT ON note_shares
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
BEGIN
  DELETE FROM note_shares WHERE note_id = new.note_id;
END;

CREATE TRIGGER IF NOT EXISTS note_title_aliases_purged AFTER INSERT ON note_title_aliases
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
BEGIN
  DELETE FROM note_title_aliases WHERE note_id = new.note_id;
END;

-- Derived rows of a purged or deleted note -----------------------------------

CREATE TRIGGER IF NOT EXISTS notes_local_purged AFTER UPDATE OF purged_at ON notes
WHEN old.purged_at IS NULL AND new.purged_at IS NOT NULL
BEGIN
  DELETE FROM note_tags WHERE note_id = new.id;
  DELETE FROM note_wikilinks WHERE src_note_id = new.id;
  DELETE FROM note_title_norms WHERE note_id = new.id;
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = new.id);
  DELETE FROM note_fts_keys WHERE note_id = new.id;
END;

CREATE TRIGGER IF NOT EXISTS notes_local_ad AFTER DELETE ON notes
BEGIN
  DELETE FROM note_tags WHERE note_id = old.id;
  DELETE FROM note_wikilinks WHERE src_note_id = old.id;
  DELETE FROM note_title_norms WHERE note_id = old.id;
  DELETE FROM note_fts WHERE rowid = (SELECT id FROM note_fts_keys WHERE note_id = old.id);
  DELETE FROM note_fts_keys WHERE note_id = old.id;
END;
