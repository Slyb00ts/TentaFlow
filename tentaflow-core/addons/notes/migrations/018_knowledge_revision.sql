-- ============ File: 018_knowledge_revision.sql - Track metadata independently of the visible collection and folder counters ============

-- Existing manifests included folders.feed_seq. Move every stored view past
-- that high-water mark once, without changing any UI cursor or note body.
ALTER TABLE note_view ADD COLUMN knowledge_seq INTEGER NOT NULL DEFAULT 0;
INSERT INTO note_feed_marks(name,seq)
  SELECT 'knowledge_base',seq+1 FROM note_feed_clock WHERE id=1;

-- Derived tags and wiki targets are replaced as a batch. Only its final
-- digest can distinguish metadata changes from replay of the same index.
ALTER TABLE note_title_norms ADD COLUMN knowledge_digest BLOB;
CREATE TRIGGER note_metadata_created AFTER INSERT ON note_title_norms
WHEN new.knowledge_digest IS NOT NULL BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.note_id;
END;
CREATE TRIGGER note_metadata_changed AFTER UPDATE OF knowledge_digest ON note_title_norms
WHEN old.knowledge_digest IS NOT new.knowledge_digest BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.note_id;
END;

-- The membership of a folder may change its badge while the names and
-- documents of its other members stay exactly the same.
CREATE TRIGGER note_folder_name_change AFTER UPDATE OF name,owner_user_id,deleted_at ON folders
WHEN old.name IS NOT new.name OR old.owner_user_id IS NOT new.owner_user_id OR old.deleted_at IS NOT new.deleted_at BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id IN (
    SELECT id FROM notes WHERE folder_id=new.id AND owner_user_id IN (old.owner_user_id,new.owner_user_id)
  );
END;
CREATE TRIGGER note_folder_arrived AFTER INSERT ON folders BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id IN (
    SELECT id FROM notes WHERE folder_id=new.id AND owner_user_id=new.owner_user_id
  );
END;
CREATE TRIGGER note_folder_gone AFTER DELETE ON folders BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id IN (
    SELECT id FROM notes WHERE folder_id=old.id AND owner_user_id=old.owner_user_id
  );
END;

CREATE TRIGGER note_knowledge_edit_time AFTER UPDATE OF edited_ms ON note_view
WHEN old.edited_ms IS NOT new.edited_ms AND old.title IS new.title AND old.content IS new.content BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.note_id;
END;
CREATE TRIGGER note_knowledge_alias_add AFTER INSERT ON note_title_aliases BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.note_id;
END;
CREATE TRIGGER note_knowledge_alias_remove AFTER DELETE ON note_title_aliases BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=old.note_id;
END;
CREATE TRIGGER note_knowledge_link_add AFTER INSERT ON note_links WHEN new.kind='manual' BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.src_note_id;
END;
CREATE TRIGGER note_knowledge_link_remove AFTER DELETE ON note_links WHEN old.kind='manual' BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=old.src_note_id;
END;

-- Active grants already advance notes.feed_seq. A replicated, newer
-- withdrawal may arrive for a grant that was already absent on this node.
CREATE TRIGGER note_knowledge_withdrawn AFTER INSERT ON note_shares WHEN new.revoked=1 BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.note_id;
END;
CREATE TRIGGER note_knowledge_withdrawal_time AFTER UPDATE OF share_ms ON note_shares
WHEN new.revoked=1 AND old.revoked=1 AND old.share_ms IS NOT new.share_ms BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.note_id;
END;
CREATE TRIGGER note_knowledge_project_time AFTER UPDATE OF project_ms ON notes
WHEN old.project_ms IS NOT new.project_ms AND old.project_grant IS new.project_grant AND new.project_id IS NOT NULL BEGIN
  UPDATE note_view SET knowledge_seq=knowledge_seq+1 WHERE note_id=new.id;
END;

-- One pending row per owner and document. A later update must survive an
-- acknowledgement of the previous revision, including a delivery in flight.
CREATE TRIGGER note_knowledge_wake AFTER UPDATE OF knowledge_seq ON note_view
WHEN old.knowledge_seq IS NOT new.knowledge_seq BEGIN
  INSERT INTO note_knowledge_dirty(owner_id,note_id,feed_seq)
    SELECT n.owner_user_id,new.note_id,max(n.feed_seq,new.feed_seq)+new.knowledge_seq
    FROM notes n WHERE n.id=new.note_id AND n.deleted_at IS NULL AND n.purged_at IS NULL
  ON CONFLICT(owner_id,note_id) DO UPDATE SET
    feed_seq=max(note_knowledge_dirty.feed_seq+1,excluded.feed_seq),retry_after=0;
END;
