-- A reservation lives in the panel. Only a claimed, unsaved draft needs a row.
ALTER TABLE note_drafts ADD COLUMN folder_id TEXT NULL;
DELETE FROM note_drafts WHERE id IN (SELECT id FROM notes);

CREATE TRIGGER note_drafts_spent AFTER INSERT ON notes
BEGIN
    DELETE FROM note_drafts WHERE id = NEW.id;
END;

CREATE TABLE note_draft_key (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    k TEXT NOT NULL
);
