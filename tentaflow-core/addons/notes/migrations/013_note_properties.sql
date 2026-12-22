-- ============ File: 013_note_properties.sql - Check the authorized note revision before writing metadata ============

-- The optimistic check belongs only to the node accepting the mutation.
-- Replicas still apply the normal last-writer-wins statement with no local
-- precondition. A share change, trash, purge or metadata edit moves feed_seq.
CREATE TABLE IF NOT EXISTS note_props_guard (
  id INTEGER PRIMARY KEY CHECK(id=1),
  note_id TEXT NOT NULL,
  feed_seq INTEGER NOT NULL
);

CREATE TRIGGER IF NOT EXISTS note_props_current BEFORE INSERT ON note_props_guard
WHEN NOT EXISTS (
  SELECT 1 FROM notes n WHERE n.id = new.note_id AND n.feed_seq = new.feed_seq
    AND n.purged_at IS NULL
)
BEGIN
  SELECT RAISE(ABORT, 'stale note properties');
END;
