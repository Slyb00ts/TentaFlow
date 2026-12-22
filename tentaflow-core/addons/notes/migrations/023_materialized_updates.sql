-- ============ File: 023_materialized_updates.sql - Track the append-only log covered by each local document view. ============

ALTER TABLE note_view ADD COLUMN update_count INTEGER NOT NULL DEFAULT 0;

-- Updates newer than a stored view still need materialization after an upgrade.
UPDATE note_view SET update_count = (
  SELECT COUNT(*) FROM note_updates u
  WHERE u.note_id = note_view.note_id AND u.created_at <= note_view.edited_ms
) WHERE content_state IS NOT NULL;
