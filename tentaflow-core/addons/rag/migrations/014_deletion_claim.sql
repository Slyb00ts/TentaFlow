-- =============================================================================
-- File: addons/rag/migrations/014_deletion_claim.sql
-- Purpose: Who owns a deletion mark. `deletion_queued = 1` while the panel's
--          delete job waits in Core's queue; the job (or the drain, once the
--          mark is stale) takes the mark over by a conditional update that
--          clears it and re-stamps `deleting_at`, so two deleters never work on
--          the same item.
-- =============================================================================

ALTER TABLE collections ADD COLUMN deletion_queued INTEGER NOT NULL DEFAULT 0;
ALTER TABLE documents ADD COLUMN deletion_queued INTEGER NOT NULL DEFAULT 0;
