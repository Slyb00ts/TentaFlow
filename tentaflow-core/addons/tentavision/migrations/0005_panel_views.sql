-- =============================================================================
-- 0005_panel_views.sql
-- View state of one open panel (active tab, open forms, drafts, last results),
-- keyed by the user and the panel epoch Core assigned to the tab. Pooled
-- workers serve a panel's calls one at a time, so each call loads the row,
-- changes it and writes it back, whichever worker runs it.
-- =============================================================================

CREATE TABLE IF NOT EXISTS panel_views (
    user_id TEXT NOT NULL,
    panel_epoch INTEGER NOT NULL,
    state TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, panel_epoch)
);

CREATE INDEX IF NOT EXISTS idx_panel_views_updated_at ON panel_views (updated_at);
