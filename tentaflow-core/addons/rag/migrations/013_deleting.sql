-- =============================================================================
-- File: addons/rag/migrations/013_deleting.sql
-- Purpose: Durable deletion intent. A collection or document being deleted by
--          a background job carries the time the deletion started; lists and
--          ingest skip it, and the ingest drain finishes a deletion whose job
--          was lost (node restart) once the mark is older than a job can run.
-- =============================================================================

ALTER TABLE collections ADD COLUMN deleting_at INTEGER;
ALTER TABLE documents ADD COLUMN deleting_at INTEGER;

CREATE INDEX IF NOT EXISTS ix_collections_deleting ON collections(deleting_at);
CREATE INDEX IF NOT EXISTS ix_documents_deleting ON documents(deleting_at);
