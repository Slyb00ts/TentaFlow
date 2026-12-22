-- ============ File: 021_folder_windows.sql - Keep the current change window of each folder on this node. ============
-- A move affects the old parent's count even after the moved branch is gone.
-- Keep the last structural change separately from the last count change so a
-- note edit cannot hide an earlier rename from a tab that has not caught up.
CREATE TABLE note_folder_changes (
  owner_user_id TEXT NOT NULL,
  folder_id TEXT NOT NULL,
  seq INTEGER NOT NULL,
  branch_seq INTEGER NOT NULL DEFAULT 0,
  count_seq INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(owner_user_id, folder_id)
) WITHOUT ROWID;
CREATE INDEX note_folder_owners ON note_folder_changes(seq, owner_user_id);
CREATE INDEX note_folder_window ON note_folder_changes(owner_user_id, seq);
INSERT INTO note_folder_changes
  SELECT owner_user_id, id, feed_seq, feed_seq, feed_seq FROM folders;
INSERT INTO note_feed_marks(name, seq)
  SELECT 'folder:' || owner_user_id, MIN(MAX(feed_seq), (SELECT seq FROM note_feed_marks WHERE name='folders'))
    FROM folders GROUP BY owner_user_id;

CREATE TRIGGER folder_feed_changed AFTER UPDATE OF feed_seq ON folders
WHEN NOT EXISTS (SELECT 1 FROM note_folder_changes
  WHERE owner_user_id=new.owner_user_id AND folder_id=new.id AND seq=new.feed_seq)
BEGIN
  INSERT INTO note_folder_changes(owner_user_id,folder_id,seq,count_seq)
    VALUES(new.owner_user_id,new.id,new.feed_seq,new.feed_seq)
    ON CONFLICT(owner_user_id,folder_id) DO UPDATE SET seq=excluded.seq,count_seq=excluded.seq;
END;

DROP TRIGGER folders_feed_ai;
DROP TRIGGER folders_feed_au;
CREATE TRIGGER folders_feed_ai AFTER INSERT ON folders BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  UPDATE folders SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1) WHERE id=new.id;
  UPDATE note_folder_changes SET branch_seq=seq
    WHERE owner_user_id=new.owner_user_id AND folder_id=new.id;
END;

CREATE TRIGGER folders_feed_au
AFTER UPDATE OF parent_id, name, position, deleted_at, owner_user_id ON folders
WHEN old.parent_id IS NOT new.parent_id OR old.name IS NOT new.name
  OR old.position IS NOT new.position OR old.deleted_at IS NOT new.deleted_at
  OR old.owner_user_id IS NOT new.owner_user_id
BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  -- Renaming a folder changes paths below it, never counts above it.
  UPDATE note_folder_changes SET seq=(SELECT seq FROM note_feed_clock WHERE id=1)
    WHERE owner_user_id=new.owner_user_id AND folder_id=new.id
      AND old.parent_id IS new.parent_id AND old.deleted_at IS new.deleted_at
      AND old.owner_user_id IS new.owner_user_id AND old.position IS new.position;
  UPDATE folders SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1)
    WHERE id=new.id OR (id=old.parent_id AND owner_user_id=old.owner_user_id AND
      (old.parent_id IS NOT new.parent_id OR old.deleted_at IS NOT new.deleted_at
       OR old.owner_user_id IS NOT new.owner_user_id));
  UPDATE note_folder_changes SET branch_seq=seq
    WHERE owner_user_id=new.owner_user_id AND folder_id=new.id;
  UPDATE note_folder_changes SET seq=(SELECT seq FROM note_feed_clock WHERE id=1),
      branch_seq=(SELECT seq FROM note_feed_clock WHERE id=1)
    WHERE old.owner_user_id IS NOT new.owner_user_id AND owner_user_id=old.owner_user_id AND folder_id=old.id;
END;

CREATE TRIGGER folders_feed_ad AFTER DELETE ON folders BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  UPDATE folders SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1)
    WHERE id=old.parent_id AND owner_user_id=old.owner_user_id;
  UPDATE note_folder_changes SET seq=(SELECT seq FROM note_feed_clock WHERE id=1),
      branch_seq=(SELECT seq FROM note_feed_clock WHERE id=1)
    WHERE owner_user_id=old.owner_user_id AND folder_id=old.id;
END;
