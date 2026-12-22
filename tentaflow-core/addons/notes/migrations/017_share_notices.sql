-- ============ File: 017_share_notices.sql - Pending grants for authenticated recipients on this node ============
-- IDs survive a drained queue. A concurrent delivery may acknowledge only
-- the rows it observed, even if a document is revoked and shared again.
CREATE TABLE note_share_notices (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  org_id    TEXT NOT NULL,
  user_id   TEXT NOT NULL,
  note_id   TEXT NOT NULL,
  pushed    INTEGER NOT NULL DEFAULT 0,
  UNIQUE (org_id, user_id, note_id)
);
CREATE INDEX note_share_wake ON note_share_notices(org_id, user_id, id) WHERE pushed = 0;
CREATE INDEX note_share_discard ON note_share_notices(note_id);
CREATE TRIGGER note_share_discard_trash AFTER UPDATE OF deleted_at,purged_at ON notes
WHEN NEW.deleted_at IS NOT NULL OR NEW.purged_at IS NOT NULL
BEGIN
  DELETE FROM note_share_notices WHERE note_id = NEW.id;
END;
CREATE TRIGGER note_share_discard_delete AFTER DELETE ON notes
BEGIN
  DELETE FROM note_share_notices WHERE note_id = OLD.id;
END;
