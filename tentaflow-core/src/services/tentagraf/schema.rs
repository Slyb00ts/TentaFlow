// ===== File: services/tentagraf/schema.rs - TentaGraf tables inside a knowledge source database =====
//
// The tables live in the ONE core SQLite file of a knowledge source (for a
// project: `project.db`, migration V8), never in a file of their own. Removing
// a source file and its graph contribution is then a single transaction, the
// coverage status is a single JOIN and the archive snapshot already carries
// the graph. The host migration chain executes `SCHEMA_V1` verbatim.
//
// Edges are not materialized: an entity pair weighs max(number of
// fact-passage rows of its facts, synonym score), a passage-entity link weighs
// 1.0, and both are derived from these tables, so no second copy of the state
// can drift away from the facts.

/// `tg_meta` keys read or written by Rust. Every value is TEXT; the keys only
/// seeded by `SCHEMA_V1` (`synonym_algorithm`, `embedding_normalized`,
/// `document_instruction`, `query_instruction_mode`) describe the procedure for
/// readers of the file and are never rewritten.
pub mod meta_key {
    pub const SCHEMA_VERSION: &str = "schema_version";
    pub const NORMALIZATION: &str = "normalization";
    pub const FACT_TEXT_FORMAT: &str = "fact_text_format";
    pub const SYNONYM_THRESHOLD: &str = "synonym_threshold";
    pub const SYNONYM_MAX: &str = "synonym_max";
    pub const SYNONYM_MIN_ALNUM: &str = "synonym_min_alnum";
    pub const EMBEDDING_ALIAS: &str = "embedding_alias";
    pub const EMBEDDING_TARGET_MODEL: &str = "embedding_target_model";
    pub const EMBEDDING_DIM: &str = "embedding_dim";
    pub const GRAPH_VERSION: &str = "graph_version";
    pub const STATE: &str = "state";
    pub const STORE_ID: &str = "store_id";
}

/// `tg_meta.state` of a graph whose vectors match the recorded model.
pub const STATE_READY: &str = "ready";

/// `tg_meta.state` after vectors were invalidated (archive imported under a
/// different embedding model): the graph is unusable until re-embedded.
pub const STATE_STALE_EMBEDDINGS: &str = "stale_embeddings";

macro_rules! openie_cache {
    () => {
        "CREATE TABLE tg_openie_cache (
    text_sha256   TEXT NOT NULL,
    extractor_id  TEXT NOT NULL,
    state         TEXT NOT NULL CHECK(state IN ('ok','unreadable','no_entities')),
    ner_json      TEXT NOT NULL,
    triples_json  TEXT NOT NULL,
    created_at    TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (text_sha256, extractor_id)
) WITHOUT ROWID;
"
    };
}

pub(crate) const OPENIE_CACHE: &str = openie_cache!();

/// Schema version 1. `tg_documents.doc_id` references `source_files(file_id)`
/// with ON DELETE CASCADE, so deleting a source file row removes its graph
/// document, passages and their links in the same transaction (the host pool
/// runs with `PRAGMA foreign_keys=ON`). Orphaned facts, entities and OpenIE
/// cache rows are swept by `delete_document`.
pub const SCHEMA_V1: &str = concat!("
CREATE TABLE tg_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
INSERT INTO tg_meta(key, value) VALUES
    ('schema_version', '1'),
    ('normalization', 'nfkc_lower_alnum_v1'),
    ('fact_text_format', 'spo_space_v1'),
    ('synonym_algorithm', 'cosine_knn_v1'),
    ('embedding_normalized', 'true'),
    ('document_instruction', 'none'),
    ('query_instruction_mode', 'none'),
    ('graph_version', '0'),
    ('state', 'ready'),
    ('store_id', lower(hex(randomblob(16))));

CREATE TABLE tg_documents (
    doc_id      TEXT PRIMARY KEY REFERENCES source_files(file_id) ON DELETE CASCADE,
    status      TEXT NOT NULL CHECK(status IN ('ready','failed')),
    error       TEXT NOT NULL DEFAULT '',
    fragments   INTEGER NOT NULL DEFAULT 0,
    unreadable  INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE tg_passages (
    passage_id    INTEGER PRIMARY KEY,
    doc_id        TEXT NOT NULL REFERENCES tg_documents(doc_id) ON DELETE CASCADE,
    chunk_index   INTEGER NOT NULL,
    text          TEXT NOT NULL,
    text_sha256   TEXT NOT NULL,
    embedding     BLOB NOT NULL,
    openie_state  TEXT NOT NULL CHECK(openie_state IN ('ok','unreadable','no_entities','not_applicable')),
    extractor_id  TEXT NOT NULL DEFAULT '',
    UNIQUE(doc_id, chunk_index)
);
CREATE INDEX tg_passages_sha ON tg_passages(text_sha256);

CREATE TABLE tg_entities (
    entity_id     TEXT PRIMARY KEY,
    norm          TEXT NOT NULL UNIQUE,
    display_name  TEXT NOT NULL,
    embedding     BLOB NOT NULL
);

CREATE TABLE tg_facts (
    fact_id     TEXT PRIMARY KEY,
    subject_id  TEXT NOT NULL REFERENCES tg_entities(entity_id),
    predicate   TEXT NOT NULL,
    object_id   TEXT NOT NULL REFERENCES tg_entities(entity_id),
    text        TEXT NOT NULL,
    embedding   BLOB NOT NULL
);
CREATE INDEX tg_facts_subject ON tg_facts(subject_id);
CREATE INDEX tg_facts_object ON tg_facts(object_id);

CREATE TABLE tg_fact_passages (
    fact_id     TEXT NOT NULL REFERENCES tg_facts(fact_id) ON DELETE CASCADE,
    passage_id  INTEGER NOT NULL REFERENCES tg_passages(passage_id) ON DELETE CASCADE,
    PRIMARY KEY (fact_id, passage_id)
) WITHOUT ROWID;
CREATE INDEX tg_fact_passages_passage ON tg_fact_passages(passage_id);

CREATE TABLE tg_passage_entities (
    passage_id  INTEGER NOT NULL REFERENCES tg_passages(passage_id) ON DELETE CASCADE,
    entity_id   TEXT NOT NULL REFERENCES tg_entities(entity_id) ON DELETE CASCADE,
    PRIMARY KEY (passage_id, entity_id)
) WITHOUT ROWID;
CREATE INDEX tg_passage_entities_entity ON tg_passage_entities(entity_id);

CREATE TABLE tg_synonyms (
    entity_a  TEXT NOT NULL REFERENCES tg_entities(entity_id) ON DELETE CASCADE,
    entity_b  TEXT NOT NULL REFERENCES tg_entities(entity_id) ON DELETE CASCADE,
    score     REAL NOT NULL CHECK(score > 0 AND score <= 1.0001),
    PRIMARY KEY (entity_a, entity_b),
    CHECK (entity_a < entity_b)
) WITHOUT ROWID;
CREATE INDEX tg_synonyms_b ON tg_synonyms(entity_b);

", openie_cache!());
