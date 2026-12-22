-- ============ File: 019_private_import.sql - Guard the private destination of a Markdown import ============

-- Only this node resolves an archive path. Other replicas receive the
-- concrete folder id in a normal stamped note update.
CREATE TABLE note_import_paths (
  transfer TEXT NOT NULL,
  owner TEXT NOT NULL,
  parent TEXT NOT NULL,
  source TEXT NOT NULL,
  folder_id TEXT NOT NULL,
  name TEXT NOT NULL,
  expires INTEGER NOT NULL,
  PRIMARY KEY (transfer, parent, source),
  UNIQUE (transfer, folder_id)
) WITHOUT ROWID;
CREATE INDEX note_import_expiry ON note_import_paths(expires);

-- The importer writes one guard per segment from the root to the leaf
-- in the same transaction as the assignment. A reparenting, rename,
-- deletion or grant at any level invalidates the entire destination.
CREATE TRIGGER note_import_private BEFORE INSERT ON note_import_paths
WHEN NOT EXISTS (
  SELECT 1 FROM folders f WHERE f.id=new.folder_id
    AND f.parent_id IS NULLIF(new.parent,'') AND f.name=new.name
    AND f.owner_user_id=new.owner AND f.deleted_at IS NULL
    AND NOT EXISTS (
      SELECT 1 FROM folder_shares s WHERE s.folder_id=f.id
        AND s.created_by=new.owner AND s.revoked=0
    )
)
BEGIN
  SELECT RAISE(ABORT,'stale private import destination');
END;
