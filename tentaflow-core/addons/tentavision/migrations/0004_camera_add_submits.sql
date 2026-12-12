-- =============================================================================
-- 0004_camera_add_submits.sql
-- One row per "Add camera" submit whose job has not completed, keyed by the
-- user and the panel epoch of the tab that submitted it. Pooled workers share
-- the addon database, so the completion clears the row whichever worker runs
-- it, and a second click on the same panel cannot register the camera twice.
-- =============================================================================

CREATE TABLE IF NOT EXISTS camera_add_submits (
    user_id TEXT NOT NULL,
    panel_epoch INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, panel_epoch)
);
