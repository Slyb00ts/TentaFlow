-- Derived knowledge lives in Core. Keep every explicit link between notes.
DELETE FROM note_links WHERE kind <> 'manual';
DROP TABLE analysis_publish;
DROP TABLE analysis_queue;
DROP TABLE note_chunks;
DROP TABLE merge_suggestions;
DROP TABLE entity_merge_log;
DROP TABLE note_entities;
DROP TABLE entities;
DROP TABLE vector_outbox;
