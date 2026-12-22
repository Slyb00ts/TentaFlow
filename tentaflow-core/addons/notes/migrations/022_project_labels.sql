-- ============ File: 022_project_labels.sql - Track membership changes affecting project labels independently of note grants. ============
ALTER TABLE note_feed_members ADD COLUMN linked_projects TEXT NOT NULL DEFAULT '[]';
