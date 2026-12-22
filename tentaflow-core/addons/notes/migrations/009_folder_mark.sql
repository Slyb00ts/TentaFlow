-- =============================================================================
-- File: addons/notes/migrations/009_folder_mark.sql
-- Purpose: progress mark of the folder trees the feed fan-out sends. A tree
--          goes out whole, so a backlog of many batches sends it once, at its
--          end; the mark says whose folders changed since the last send.
-- =============================================================================

INSERT OR IGNORE INTO note_feed_marks (name, seq)
  SELECT 'folders', seq FROM note_feed_marks WHERE name = 'fanout';
