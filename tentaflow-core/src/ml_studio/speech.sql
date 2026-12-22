-- ============ File: speech.sql - Opt-in speech collection and review ============
CREATE TABLE speech_capture (
    user_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    meeting INTEGER NOT NULL,
    chat INTEGER NOT NULL,
    generation TEXT NOT NULL
);
CREATE TABLE speech_samples (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    source TEXT NOT NULL CHECK(source IN ('meeting','chat')),
    captured_by TEXT NOT NULL,
    captured_at TEXT NOT NULL DEFAULT (datetime('now')),
    model TEXT NOT NULL,
    language TEXT NOT NULL,
    original TEXT NOT NULL,
    transcript TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','approved','rejected')),
    revision INTEGER NOT NULL DEFAULT 0,
    reviewed_by TEXT,
    duration_ms INTEGER NOT NULL,
    wav BLOB NOT NULL
);
CREATE INDEX speech_samples_queue ON speech_samples(project_id,state,id);
CREATE INDEX speech_samples_project ON speech_samples(project_id,id);
CREATE TABLE speech_run_samples (
    run_id TEXT NOT NULL REFERENCES training_runs(run_id) ON DELETE CASCADE,
    sample_id INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY (run_id,sample_id)
);
