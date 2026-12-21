-- ============ File: 020_document_embeds.sql - Reindex previously skipped document embeds ============

-- Old parsers deliberately omitted ![[...]]. Queue only already-indexed
-- candidates and leave their title, content, timestamps and CRDT untouched.
-- Distinct cursors let a bounded batch end between any two candidates.
WITH candidates AS MATERIALIZED (
  SELECT v.note_id,
         (SELECT seq FROM note_feed_clock WHERE id=1) + row_number() OVER (ORDER BY v.note_id) AS cursor
  FROM note_view v JOIN notes n ON n.id=v.note_id
  WHERE instr(v.content,'![[')>0 AND instr(v.content,']]')>0
    AND n.deleted_at IS NULL AND n.purged_at IS NULL
    AND max(n.feed_seq,v.feed_seq)<=(SELECT seq FROM note_feed_marks WHERE name='indexed')
)
UPDATE note_view SET feed_seq=c.cursor FROM candidates c WHERE note_view.note_id=c.note_id;

UPDATE note_feed_clock SET seq=(SELECT max(feed_seq) FROM note_view)
WHERE id=1 AND seq<(SELECT max(feed_seq) FROM note_view);
