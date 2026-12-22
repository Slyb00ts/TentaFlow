-- ============ File: 015_folder_shares.sql - Derive inherited readers atomically on every replica ============

CREATE TABLE folder_shares (
  folder_id    TEXT NOT NULL,
  subject_type TEXT NOT NULL CHECK(subject_type IN ('user','group','project','org')),
  subject_id   TEXT NOT NULL,
  access       TEXT NOT NULL CHECK(access IN ('read','write') AND (subject_type <> 'org' OR access = 'read')),
  created_by   TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  revoked      INTEGER NOT NULL CHECK(revoked IN (0,1)),
  share_ms     INTEGER NOT NULL,
  share_by     TEXT NOT NULL,
  "grant"      BLOB CHECK((revoked = 1) = ("grant" IS NULL)),
  PRIMARY KEY(folder_id,subject_type,subject_id)
);
CREATE INDEX folder_shares_subject ON folder_shares(subject_type,subject_id);
CREATE INDEX folder_children ON folders(owner_user_id,parent_id);
ALTER TABLE note_feed_members ADD COLUMN projects TEXT NOT NULL DEFAULT '[]';

-- Direct and inherited permissions keep separate identities. Removing one
-- grant never removes a second path to the same note.
CREATE TABLE note_inherited_shares (
  note_id      TEXT NOT NULL,
  folder_id    TEXT NOT NULL,
  subject_type TEXT NOT NULL,
  subject_id   TEXT NOT NULL,
  access       TEXT NOT NULL,
  created_by   TEXT NOT NULL,
  share_ms     INTEGER NOT NULL,
  "grant"      BLOB NOT NULL,
  PRIMARY KEY(note_id,folder_id,subject_type,subject_id)
) WITHOUT ROWID;
CREATE INDEX inherited_subject ON note_inherited_shares(subject_type,subject_id);
-- Align affinities across both branches so SQLite can push note filters into each index.
CREATE VIEW effective_note_shares AS
  SELECT note_id,subject_type,subject_id,access,created_by,revoked,share_ms,"grant",CAST(NULL AS TEXT) AS folder_id
  FROM note_shares
  UNION ALL
  SELECT note_id,subject_type,subject_id,access,created_by,CAST(0 AS INTEGER),share_ms,"grant",folder_id
  FROM note_inherited_shares;

CREATE TRIGGER note_inherited_added AFTER INSERT ON note_inherited_shares BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  UPDATE notes SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1) WHERE id=new.note_id;
END;
CREATE TRIGGER note_inherited_changed AFTER UPDATE ON note_inherited_shares BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  UPDATE notes SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1) WHERE id=new.note_id;
END;
CREATE TRIGGER note_inherited_removed AFTER DELETE ON note_inherited_shares BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  INSERT OR IGNORE INTO note_feed_removals(seq,note_id,subject_type,subject_id)
    SELECT seq,old.note_id,old.subject_type,old.subject_id FROM note_feed_clock WHERE id=1;
  UPDATE notes SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1) WHERE id=old.note_id;
END;

-- The views act as set operations for triggers. UNION bounds traversal even
-- when two independent moves temporarily form a cycle in the replicated tree.
CREATE VIEW note_acl_refresh AS SELECT id FROM notes;
CREATE TRIGGER note_acl_rebuild INSTEAD OF INSERT ON note_acl_refresh BEGIN
  -- Keep common ancestors intact. A move between siblings must not publish
  -- a spurious withdrawal or advance the cursors of their existing readers.
  DELETE FROM note_inherited_shares WHERE note_id=new.id
    AND (folder_id,subject_type,subject_id) NOT IN (
      WITH RECURSIVE lineage(id,owner) AS (
        SELECT folder_id,owner_user_id FROM notes
         WHERE id=new.id AND folder_id IS NOT NULL AND purged_at IS NULL AND deleted_at IS NULL
        UNION
        SELECT f.parent_id,a.owner FROM folders f JOIN lineage a ON f.id=a.id
         WHERE f.owner_user_id=a.owner AND f.deleted_at IS NULL AND f.parent_id IS NOT NULL
      )
      SELECT f.id,s.subject_type,s.subject_id
        FROM lineage a JOIN folders f ON a.id=f.id AND f.owner_user_id=a.owner
        JOIN folder_shares s ON s.folder_id=f.id AND s.created_by=a.owner
       WHERE s.revoked=0 AND f.deleted_at IS NULL
    );
  INSERT INTO note_inherited_shares
    WITH RECURSIVE lineage(id,owner) AS (
      SELECT folder_id,owner_user_id FROM notes
       WHERE id=new.id AND folder_id IS NOT NULL AND purged_at IS NULL AND deleted_at IS NULL
      UNION
      SELECT f.parent_id,a.owner FROM folders f JOIN lineage a ON f.id=a.id
       WHERE f.owner_user_id=a.owner AND f.deleted_at IS NULL AND f.parent_id IS NOT NULL
    )
    SELECT new.id,f.id,s.subject_type,s.subject_id,s.access,s.created_by,s.share_ms,s."grant"
      FROM lineage a JOIN folders f ON a.id=f.id AND f.owner_user_id=a.owner
      JOIN folder_shares s ON s.folder_id=f.id AND s.created_by=a.owner
     WHERE s.revoked=0 AND f.deleted_at IS NULL
    ON CONFLICT(note_id,folder_id,subject_type,subject_id) DO UPDATE SET
      access=excluded.access,created_by=excluded.created_by,share_ms=excluded.share_ms,"grant"=excluded."grant"
    WHERE access<>excluded.access OR created_by<>excluded.created_by OR
          share_ms<>excluded.share_ms OR "grant"<>excluded."grant";
END;
CREATE VIEW folder_acl_refresh AS SELECT id FROM folders;
CREATE TRIGGER folder_acl_rebuild INSTEAD OF INSERT ON folder_acl_refresh BEGIN
  INSERT INTO note_acl_refresh(id)
    WITH RECURSIVE tree(id,owner) AS (
      SELECT id,owner_user_id FROM folders WHERE id=new.id
      UNION
      SELECT f.id,t.owner FROM folders f JOIN tree t ON t.id=f.parent_id AND t.owner=f.owner_user_id
    )
    SELECT n.id FROM tree t JOIN notes n ON n.owner_user_id=t.owner AND n.folder_id=t.id;
END;

CREATE TRIGGER note_folder_added AFTER INSERT ON notes WHEN new.folder_id IS NOT NULL BEGIN
  INSERT INTO note_acl_refresh VALUES(new.id);
END;
CREATE TRIGGER note_folder_moved AFTER UPDATE OF folder_id,owner_user_id,deleted_at,purged_at ON notes
WHEN (old.folder_id IS NOT NULL OR new.folder_id IS NOT NULL) AND
  (old.folder_id IS NOT new.folder_id OR old.owner_user_id IS NOT new.owner_user_id OR
   old.deleted_at IS NOT new.deleted_at OR old.purged_at IS NOT new.purged_at) BEGIN
  INSERT INTO note_acl_refresh VALUES(new.id);
END;
CREATE TRIGGER note_folder_removed AFTER DELETE ON notes BEGIN
  DELETE FROM note_inherited_shares WHERE note_id=old.id;
END;
CREATE TRIGGER folder_added_acl AFTER INSERT ON folders BEGIN
  INSERT INTO folder_acl_refresh VALUES(new.id);
END;
CREATE TRIGGER folder_moved_acl AFTER UPDATE OF parent_id,deleted_at,owner_user_id ON folders
WHEN old.parent_id IS NOT new.parent_id OR old.deleted_at IS NOT new.deleted_at
  OR old.owner_user_id IS NOT new.owner_user_id BEGIN
  INSERT INTO folder_acl_refresh VALUES(new.id);
END;
CREATE TRIGGER folder_removed_acl BEFORE DELETE ON folders BEGIN
  DELETE FROM note_inherited_shares WHERE note_id IN (
    WITH RECURSIVE tree(id) AS (
      SELECT old.id UNION SELECT f.id FROM folders f JOIN tree t ON f.parent_id=t.id
        WHERE f.owner_user_id=old.owner_user_id
    )
    SELECT n.id FROM tree t JOIN notes n ON n.folder_id=t.id AND n.owner_user_id=old.owner_user_id
  );
END;
CREATE TRIGGER folder_share_created AFTER INSERT ON folder_shares WHEN new.revoked=0 BEGIN
  INSERT INTO folder_acl_refresh VALUES(new.folder_id);
END;
CREATE TRIGGER folder_share_changed AFTER UPDATE ON folder_shares
WHEN old.share_ms<>new.share_ms OR old.share_by<>new.share_by OR old.revoked<>new.revoked
  OR old."grant" IS NOT new."grant" OR old.access<>new.access BEGIN
  INSERT INTO folder_acl_refresh VALUES(new.folder_id);
END;
CREATE TRIGGER folder_share_removed AFTER DELETE ON folder_shares BEGIN
  INSERT INTO folder_acl_refresh VALUES(old.folder_id);
END;

-- Direct grants have their own revision. Editing the document while a
-- dialog is open must not invalidate an otherwise independent share edit.
CREATE VIEW note_share_revisions AS
  SELECT 'note' AS kind,n.id,n.owner_user_id AS owner,coalesce(v.title,'') AS title,
         (SELECT json_group_array(json_array(subject_type,subject_id,access,revoked,share_ms,share_by,"grant" IS NOT NULL))
            FROM (SELECT * FROM note_shares WHERE note_id=n.id ORDER BY subject_type,subject_id)) AS state
    FROM notes n LEFT JOIN note_view v ON v.note_id=n.id
   WHERE n.deleted_at IS NULL AND n.purged_at IS NULL
  UNION ALL
  SELECT 'folder',f.id,f.owner_user_id,f.name,
         (SELECT json_group_array(json_array(subject_type,subject_id,access,revoked,share_ms,share_by,"grant" IS NOT NULL))
            FROM (SELECT * FROM folder_shares WHERE folder_id=f.id ORDER BY subject_type,subject_id))
    FROM folders f WHERE f.deleted_at IS NULL;

-- Only the node accepting a write checks its dialog state. Other replicas
-- compare the stamps of the individual rows regardless of arrival order.
CREATE TABLE note_share_guard (
  id INTEGER PRIMARY KEY CHECK(id=1),
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  owner TEXT NOT NULL,
  state TEXT NOT NULL
);
-- Keep these reads directly in the trigger. When a trigger reads a view
-- SQLite attributes its base-table reads to the view. That would make this
-- local guard look like a statement mixing local and replicated tables.
CREATE TRIGGER note_share_current BEFORE INSERT ON note_share_guard
WHEN NOT CASE new.kind
  WHEN 'note' THEN EXISTS (
    SELECT 1 FROM notes n
     WHERE n.id=new.target AND n.owner_user_id=new.owner
       AND n.deleted_at IS NULL AND n.purged_at IS NULL
       AND new.state=(
         SELECT json_group_array(json_array(subject_type,subject_id,access,revoked,share_ms,share_by,"grant" IS NOT NULL))
           FROM (SELECT * FROM note_shares WHERE note_id=new.target ORDER BY subject_type,subject_id)
       )
  )
  WHEN 'folder' THEN EXISTS (
    SELECT 1 FROM folders f
     WHERE f.id=new.target AND f.owner_user_id=new.owner AND f.deleted_at IS NULL
       AND new.state=(
         SELECT json_group_array(json_array(subject_type,subject_id,access,revoked,share_ms,share_by,"grant" IS NOT NULL))
           FROM (SELECT * FROM folder_shares WHERE folder_id=new.target ORDER BY subject_type,subject_id)
       )
  )
  ELSE 0
END
BEGIN
  SELECT RAISE(ABORT,'stale share dialog');
END;
CREATE TRIGGER note_share_checked AFTER INSERT ON note_share_guard BEGIN
  DELETE FROM note_share_guard WHERE id=new.id;
END;
