-- =============================================================================
-- File: addons/rag/migrations/012_drop_graph_outbox.sql
-- Purpose: Drops the graph outbox. The host no longer offers graph collections,
--          so nothing materializes pending operations any more; the knowledge
--          graph is the SQLite ledger (fact_state) and the graph_artifacts
--          registry, which the explorer reads directly.
-- =============================================================================

DROP INDEX IF EXISTS ux_graph_outbox_pending;
DROP INDEX IF EXISTS ix_graph_outbox_applied;
DROP TABLE IF EXISTS graph_outbox;
