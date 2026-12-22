-- ============ File: 012_projects.sql - Signed project associations and project readers ============

-- Rebuilding the table widens the subject check without altering earlier
-- migrations or firing a second round of share notifications.
CREATE TABLE note_shares_copy AS SELECT * FROM note_shares;
DROP TABLE note_shares;
CREATE TABLE note_shares (
  note_id      TEXT NOT NULL,
  subject_type TEXT NOT NULL CHECK (subject_type IN ('user', 'group', 'org', 'project')),
  subject_id   TEXT NOT NULL DEFAULT '',
  access       TEXT NOT NULL DEFAULT 'read' CHECK (access IN ('read', 'write')),
  created_by   TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  revoked      INTEGER NOT NULL DEFAULT 0,
  share_ms     INTEGER NOT NULL DEFAULT 0,
  share_by     TEXT NOT NULL DEFAULT '',
  "grant"      BLOB CHECK (revoked = 0 OR "grant" IS NULL),
  PRIMARY KEY (note_id, subject_type, subject_id)
);
INSERT INTO note_shares SELECT * FROM note_shares_copy;
DROP TABLE note_shares_copy;

CREATE INDEX ix_note_shares_subject ON note_shares(subject_type, subject_id);

CREATE TRIGGER note_shares_feed_ai AFTER INSERT ON note_shares
WHEN new.revoked = 0
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

CREATE TRIGGER note_shares_feed_au AFTER UPDATE OF access, revoked ON note_shares
WHEN new.revoked = 0 AND (old.access IS NOT new.access OR old.revoked != 0)
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

CREATE TRIGGER note_shares_feed_revoked AFTER UPDATE OF revoked ON note_shares
WHEN old.revoked = 0 AND new.revoked != 0
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT seq, new.note_id, new.subject_type, new.subject_id FROM note_feed_clock WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

CREATE TRIGGER note_shares_feed_ad AFTER DELETE ON note_shares
WHEN old.revoked = 0
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  INSERT OR IGNORE INTO note_feed_removals (seq, note_id, subject_type, subject_id)
  SELECT seq, old.note_id, old.subject_type, old.subject_id FROM note_feed_clock WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = old.note_id;
END;

CREATE TRIGGER note_shares_purged AFTER INSERT ON note_shares
WHEN EXISTS (SELECT 1 FROM note_purges p WHERE p.note_id = new.note_id)
BEGIN
  DELETE FROM note_shares WHERE note_id = new.note_id;
END;

CREATE TRIGGER note_shares_feed_grant AFTER UPDATE OF "grant", share_ms, created_by ON note_shares
WHEN old.revoked = 0 AND new.revoked = 0 AND old.access IS new.access
 AND (old."grant" IS NOT new."grant" OR old.share_ms IS NOT new.share_ms
      OR old.created_by IS NOT new.created_by)
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE notes SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.note_id;
END;

ALTER TABLE notes ADD COLUMN project_id TEXT;
ALTER TABLE notes ADD COLUMN project_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN project_by TEXT NOT NULL DEFAULT '';
ALTER TABLE notes ADD COLUMN project_grant BLOB;
CREATE INDEX ix_notes_project ON notes(project_id) WHERE project_id IS NOT NULL;

CREATE TRIGGER notes_project_feed AFTER UPDATE OF project_id,project_grant ON notes
WHEN old.project_id IS NOT new.project_id OR old.project_grant IS NOT new.project_grant
BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  UPDATE notes SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1) WHERE id=new.id;
END;

CREATE TRIGGER notes_project_purge AFTER UPDATE OF purged_at ON notes
WHEN new.purged_at IS NOT NULL
BEGIN
  UPDATE notes SET project_id=NULL,project_grant=NULL,project_ms=9223372036854775807,project_by='~'
    WHERE id=new.id;
END;
UPDATE notes SET project_ms=9223372036854775807,project_by='~' WHERE purged_at IS NOT NULL;
