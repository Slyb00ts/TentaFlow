-- ============ File: 024_index_inputs.sql - Queue only changes that affect the local Markdown index ============

-- Before this migration an unindexed tag edit advanced only the note's clock.
-- Reuse that position, including for a view seeded from a legacy document.
UPDATE note_view SET feed_seq=n.feed_seq FROM notes n
 WHERE note_view.note_id=n.id AND n.feed_seq>note_view.feed_seq
   AND n.feed_seq>COALESCE((SELECT seq FROM note_feed_marks WHERE name='indexed'),0);

-- Title and body already advance the view. Explicit tags are the one input
-- stored outside it. Give the change its own position so that ordering of
-- the two AFTER triggers cannot hide it from a reader resuming the index.
CREATE TRIGGER notes_view_tags AFTER UPDATE OF props_json ON notes
WHEN old.props_json IS NOT new.props_json AND new.purged_at IS NULL
 AND (CASE WHEN json_valid(old.props_json) THEN json_extract(old.props_json,'$.tags') END)
  IS NOT (CASE WHEN json_valid(new.props_json) THEN json_extract(new.props_json,'$.tags') END)
BEGIN
  UPDATE note_feed_clock SET seq=seq+1 WHERE id=1;
  UPDATE note_view SET feed_seq=(SELECT seq FROM note_feed_clock WHERE id=1)
    WHERE note_id=new.id;
END;
