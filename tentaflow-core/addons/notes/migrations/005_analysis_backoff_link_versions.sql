-- =============================================================================
-- File: addons/notes/migrations/005_analysis_backoff_link_versions.sql
-- Purpose: per-note retry backoff of the analysis queue and the link version
--          counter that tells open panels their links panel is out of date.
--          Both live in the addon's own database, so every pooled instance
--          and the service tick read the same values.
-- =============================================================================

-- Consecutive failed runs of the queued note (transient model outages
-- included, which do not spend `attempts`) and the earliest time the tick may
-- pick it again. A save re-queues the note with both reset.
ALTER TABLE analysis_queue ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE analysis_queue ADD COLUMN next_attempt_at INTEGER NOT NULL DEFAULT 0;

-- Version of what a note's links panel shows (related notes, entities, merge
-- suggestions, analysis status). Every mutation of those bumps `version` and
-- stamps `changed_at_ms` with the clock of the node that applies the write:
-- the bump is replicated, and each node's service tick announces the changes
-- in the order it applied them, from a cursor it keeps outside this database
-- (what a node already announced is not data to replicate).
CREATE TABLE IF NOT EXISTS note_link_versions (
  note_id       TEXT PRIMARY KEY,
  version       INTEGER NOT NULL DEFAULT 0,
  changed_at_ms INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_note_link_versions_changed
  ON note_link_versions (changed_at_ms, note_id);
