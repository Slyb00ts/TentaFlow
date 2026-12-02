-- =============================================================================
-- File: addons/notes/migrations/004_drop_graph_outbox.sql
-- Purpose: The host no longer offers graph collections, so the graph outbox
--          has nothing to materialize: the note graph is the addon's own
--          SQLite (notes, entities, note_entities, note_links). Its one
--          remaining job - durable vector deletes - moves to vector_outbox,
--          carrying over the deletes still pending.
-- =============================================================================

CREATE TABLE IF NOT EXISTS vector_outbox (
  seq          INTEGER PRIMARY KEY AUTOINCREMENT,
  dedup_key    TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  applied      INTEGER NOT NULL DEFAULT 0,
  created_at   INTEGER NOT NULL
);

INSERT INTO vector_outbox (dedup_key, payload_json, applied, created_at)
SELECT dedup_key, payload_json, 0, created_at
FROM graph_outbox
WHERE applied = 0 AND op = 'vector_delete'
ORDER BY seq;

CREATE INDEX IF NOT EXISTS ix_vector_outbox_appl ON vector_outbox(applied);
CREATE UNIQUE INDEX IF NOT EXISTS ux_vector_outbox_pending ON vector_outbox(dedup_key) WHERE applied = 0;

DROP INDEX IF EXISTS ix_graph_outbox_appl;
DROP INDEX IF EXISTS ux_graph_outbox_pending;
DROP TABLE IF EXISTS graph_outbox;
