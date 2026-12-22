-- ============ File: 016_knowledge_feed.sql - Keep private index notifications retryable independently of UI delivery ============
CREATE TABLE note_knowledge_dirty (
  owner_id     TEXT NOT NULL,
  note_id      TEXT NOT NULL,
  feed_seq     INTEGER NOT NULL,
  retry_after  INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(owner_id,note_id)
) WITHOUT ROWID;
CREATE INDEX note_knowledge_pending ON note_knowledge_dirty(retry_after,feed_seq,owner_id,note_id);
CREATE INDEX note_feed_member_changes ON note_feed_removals(subject_id,seq,note_id)
  WHERE subject_type='member';
