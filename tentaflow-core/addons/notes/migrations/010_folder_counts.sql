-- ============ File: 010_folder_counts.sql - Track changes to live folder counts on the local feed clock. ============
-- SQLite does not order sibling triggers. Reserve a tick instead of relying
-- on notes_feed_ai/au having already advanced the clock for this write.
CREATE TRIGGER folder_count_insert AFTER INSERT ON notes
WHEN new.folder_id IS NOT NULL AND new.deleted_at IS NULL
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE folders SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = new.folder_id AND owner_user_id = new.owner_user_id;
END;

CREATE TRIGGER folder_count_update AFTER UPDATE OF folder_id, owner_user_id, deleted_at ON notes
WHEN (old.folder_id IS NOT new.folder_id OR old.owner_user_id IS NOT new.owner_user_id
      OR (old.deleted_at IS NULL) <> (new.deleted_at IS NULL))
 AND ((old.folder_id IS NOT NULL AND old.deleted_at IS NULL)
   OR (new.folder_id IS NOT NULL AND new.deleted_at IS NULL))
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE folders SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE (old.deleted_at IS NULL AND id = old.folder_id AND owner_user_id = old.owner_user_id)
      OR (new.deleted_at IS NULL AND id = new.folder_id AND owner_user_id = new.owner_user_id);
END;

CREATE TRIGGER folder_count_delete AFTER DELETE ON notes
WHEN old.folder_id IS NOT NULL AND old.deleted_at IS NULL
BEGIN
  UPDATE note_feed_clock SET seq = seq + 1 WHERE id = 1;
  UPDATE folders SET feed_seq = (SELECT seq FROM note_feed_clock WHERE id = 1)
   WHERE id = old.folder_id AND owner_user_id = old.owner_user_id;
END;
