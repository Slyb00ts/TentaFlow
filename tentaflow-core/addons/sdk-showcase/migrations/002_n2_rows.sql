-- =============================================================================
-- File: addons/sdk-showcase/migrations/002_n2_rows.sql
-- Purpose: durable state of the N2 demo collection. The 10 000 rows are
--          generated from their index; only rows an action changed are
--          stored here, each with the collection version that changed it,
--          and n2_meta holds the current version. Versions must be durable
--          and shared by every pooled instance: a browser's collection
--          cursor is only meaningful against one sequence of them.
-- =============================================================================

CREATE TABLE n2_rows (
    id TEXT PRIMARY KEY,
    edits INTEGER NOT NULL DEFAULT 0,
    removed INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL
);

CREATE TABLE n2_meta (
    name TEXT PRIMARY KEY,
    version INTEGER NOT NULL
);

INSERT INTO n2_meta (name, version) VALUES ('rows', 1);
