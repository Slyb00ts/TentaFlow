-- ============ File: speech_changes.sql - Who changed a speech sample, when, and what it held ============
-- One row for every revision. A deleted sample keeps its rows without the text.
CREATE TABLE speech_changes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    sample_id INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('pending','approved','rejected','deleted')),
    transcript TEXT,
    actor_id TEXT NOT NULL,
    -- Unknown for a review from before this table: its time was not kept.
    at TEXT,
    -- The content version of the recording with its texts. Empty until it is measured.
    digest TEXT,
    UNIQUE(sample_id,revision)
);
CREATE INDEX speech_changes_project ON speech_changes(project_id,sample_id);
INSERT INTO speech_changes(project_id,sample_id,revision,state,transcript,actor_id,at)
SELECT project_id,id,revision,state,transcript,coalesce(reviewed_by,captured_by),
    CASE WHEN revision=0 THEN captured_at END FROM speech_samples;
