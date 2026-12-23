// ===== File: services/tentagraf/store.rs - TentaGraf writes, deletes, status and retrieval reads =====
//
// A document is written in three phases, all under the store's `WriteGate`:
//   1. prepare (no database): normalize triples, align inflected ends to the
//      fragment's entity list, qualify bare provision references ("art. 3")
//      with the document they come from, derive entity/fact ids and passage
//      links;
//   2. outside any transaction: find which entities and facts are new, embed
//      only those, run the synonym KNN of the new entities against the matrix
//      of all entities;
//   3. one `BEGIN IMMEDIATE` transaction: replace the document's passages,
//      insert the new entities/facts/links/synonyms, sweep what the old
//      version of the document left orphaned, bump `graph_version`.
// Phase 3 re-checks `graph_version`: a store changed by someone not holding
// the gate fails the build instead of receiving synonyms computed against a
// matrix that no longer exists.
//
// Deletion and failure marking run inside the CALLER's transaction, so the
// owner of the source file row can drop the file and its graph contribution
// (or mark the graph failed next to the file status) in one commit.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::normalize::{
    entity_id, fact_id, fact_text, is_bare_provision, listed_form, normalize, passage_key,
    provision_norm, ref_id_of, text_sha256,
};
use super::openie::{Extraction, OpenIeState};
use super::schema::{self, meta_key};
use super::synonyms::{
    self, cached_matrix, forget_matrix, knn, may_link, remember_matrix, EntityVectors, Query,
    SynonymPair, SynonymSettings,
};
use super::{Result, TentaGrafError, TextEmbedder, WriteGate};
use crate::db::DbPool;

/// Embedding alias of the store and the model it resolved to when the
/// vectors were computed. The response of an embedding call does not name
/// its model, so the caller resolves the alias and passes both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingIdentity {
    pub alias: String,
    pub target_model: String,
}

/// OpenIE result attached to a fragment.
#[derive(Debug, Clone, PartialEq)]
pub enum FragmentOpenIe {
    /// The fragment is a graph node without extraction (source code): it must
    /// exist so the dense seed can reach it, but code yields no entity facts.
    NotApplicable,
    Extracted {
        extractor_id: String,
        extraction: Extraction,
    },
}

/// One fragment as the dense index stored it.
#[derive(Debug, Clone, PartialEq)]
pub struct FragmentInput {
    pub chunk_index: i64,
    /// Same key as the dense/BM25 vector of this fragment.
    pub ref_id: u64,
    pub text: String,
    /// The dense vector of the fragment, reused as the passage vector.
    pub embedding: Vec<f32>,
    pub openie: FragmentOpenIe,
}

/// Everything one document contributes to the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct DocumentInput {
    /// Source file id (`source_files.file_id`).
    pub doc_id: String,
    pub embedding: EmbeddingIdentity,
    pub fragments: Vec<FragmentInput>,
}

/// Parameters of a document build.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuildSettings {
    /// Texts per embedding request.
    pub embed_batch: usize,
    /// Map inflected triple ends to the fragment's entity list.
    pub align_inflected_ends: bool,
    pub synonyms: SynonymSettings,
}

impl Default for BuildSettings {
    fn default() -> Self {
        BuildSettings {
            embed_batch: 64,
            align_inflected_ends: true,
            synonyms: SynonymSettings::default(),
        }
    }
}

/// Counters of one document build (numbers only: no document text).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildReport {
    pub passages: usize,
    pub unreadable: usize,
    pub entities_added: usize,
    pub facts_added: usize,
    pub synonym_pairs: usize,
    pub knn_comparisons: u64,
    pub entities_removed: usize,
    pub facts_removed: usize,
    pub graph_version: i64,
}

/// What a delete or failure marking removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub document_removed: bool,
    pub facts_removed: usize,
    pub entities_removed: usize,
    pub cache_rows_removed: usize,
}

/// Counters of a re-embedding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReembedReport {
    pub passages: usize,
    pub entities: usize,
    pub facts: usize,
    pub synonym_pairs: usize,
    pub graph_version: i64,
}

/// Usability of the graph as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphState {
    /// Every indexed file has its graph and the vectors match the model.
    Ready,
    /// Some indexed file has no ready graph (never built, failed, or built
    /// while the switch was off).
    Incomplete,
    /// Vectors were invalidated; nothing may use them until re-embedded.
    StaleEmbeddings,
}

impl GraphState {
    pub fn as_str(self) -> &'static str {
        match self {
            GraphState::Ready => "ready",
            GraphState::Incomplete => "incomplete",
            GraphState::StaleEmbeddings => "stale_embeddings",
        }
    }
}

/// Coverage and size of the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphStatus {
    pub state: GraphState,
    /// `source_files` rows with status `ready`.
    pub files_ready: usize,
    /// Of those, files without a `ready` graph document.
    pub files_without_graph: usize,
    pub documents_ready: usize,
    pub documents_failed: usize,
    pub passages: usize,
    pub entities: usize,
    pub facts: usize,
    pub synonyms: usize,
    pub graph_version: i64,
    pub embedding_target_model: String,
    pub embedding_dim: Option<usize>,
}

/// `tg_meta` as retrieval needs it before using the graph.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexMeta {
    pub schema_version: i64,
    pub normalization: String,
    pub fact_text_format: String,
    pub embedding_alias: String,
    pub embedding_target_model: String,
    pub embedding_dim: Option<usize>,
    pub graph_version: i64,
    pub stale_embeddings: bool,
    /// Random identity written when the tables were created; with
    /// `graph_version` it keys the in-memory copies of the graph.
    pub store_id: String,
}

/// Undirected entity-entity edge: `weight = max(fact_count, synonym)`.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityPairWeight {
    pub a: String,
    pub b: String,
    /// Fact-passage rows of the facts joining the pair, over all predicates.
    pub fact_count: usize,
    pub synonym: Option<f32>,
    pub weight: f32,
}

/// A fact as retrieval reads it: the ids and display names of its ends, the
/// predicate and the vector.
#[derive(Debug, Clone, PartialEq)]
pub struct FactRow {
    pub subject_id: String,
    pub subject_name: String,
    pub predicate: String,
    pub object_id: String,
    pub object_name: String,
    pub embedding: Vec<f32>,
}

/// A passage as retrieval reads it: its place and its vector. The fragment
/// text stays in the store; retrieval returns places and the vector index
/// supplies the text.
#[derive(Debug, Clone, PartialEq)]
pub struct PassageRow {
    pub ref_id: u64,
    pub doc_id: String,
    pub chunk_index: i64,
    pub embedding: Vec<f32>,
}

struct PreparedPassage {
    key: i64,
    chunk_index: i64,
    text: String,
    sha: String,
    embedding: Vec<f32>,
    state: &'static str,
    extractor_id: String,
    facts: BTreeSet<String>,
    entities: BTreeSet<String>,
}

struct PreparedEntity {
    norm: String,
    display: String,
}

struct PreparedFact {
    subject_id: String,
    predicate: String,
    object_id: String,
    text: String,
}

struct Prepared {
    dim: usize,
    passages: Vec<PreparedPassage>,
    entities: BTreeMap<String, PreparedEntity>,
    facts: BTreeMap<String, PreparedFact>,
    unreadable: usize,
}

struct Snapshot {
    store_id: String,
    graph_version: i64,
    missing_entities: Vec<String>,
    missing_facts: Vec<String>,
    /// Vectors of `missing_entities` / `missing_facts`, same order.
    entity_vectors: Vec<Vec<f32>>,
    fact_vectors: Vec<Vec<f32>>,
}

/// Least cosine of two vectors of one text that count as computed by one model. Batching and
/// precision move a vector by far less, another model by far more.
const SAME_MODEL_COSINE: f32 = 0.99;

/// Refuses a document whose fragment vectors were read back from the dense index and come from
/// another model than `embedder`. The index does not say which model computed them, and the graph
/// sets them beside vectors of entities and facts computed now. One run computed all vectors of a
/// document, so its first fragment, embedded again, speaks for the rest.
pub async fn confirm_vectors(embedder: &dyn TextEmbedder, input: &DocumentInput) -> Result<()> {
    let Some(fragment) = input.fragments.first() else {
        return Ok(());
    };
    let stored = unit_vector(&fragment.embedding)?;
    let texts = [fragment.text.clone()];
    let same = embed_all(embedder, &texts, 0, 1).await?.iter().all(|now| {
        let cosine: f32 = now.iter().zip(&stored).map(|(a, b)| a * b).sum();
        now.len() == stored.len() && cosine >= SAME_MODEL_COSINE
    });
    if same {
        Ok(())
    } else {
        Err(TentaGrafError::ForeignVectors)
    }
}

/// Writes (or replaces) the graph contribution of one document. The previous
/// contribution of the document stays untouched until the final transaction,
/// so any failure before it (embedding call, invalid vector, model mismatch)
/// leaves the store exactly as it was.
pub async fn build_document(
    db: &DbPool,
    gate: &WriteGate,
    input: DocumentInput,
    embedder: &dyn TextEmbedder,
    settings: &BuildSettings,
) -> Result<BuildReport> {
    let prepared = prepare(&input, settings.align_inflected_ends)?;
    let mut snapshot = {
        let conn = db.read()?;
        snapshot(&conn, &prepared, &input.embedding)?
    };

    let entity_texts: Vec<String> = snapshot
        .missing_entities
        .iter()
        .map(|id| prepared.entities[id].norm.clone())
        .collect();
    let fact_texts: Vec<String> = snapshot
        .missing_facts
        .iter()
        .map(|id| prepared.facts[id].text.clone())
        .collect();
    snapshot.entity_vectors =
        embed_all(embedder, &entity_texts, prepared.dim, settings.embed_batch).await?;
    snapshot.fact_vectors =
        embed_all(embedder, &fact_texts, prepared.dim, settings.embed_batch).await?;

    // A document without new entities (an unchanged re-ingest) needs neither
    // the matrix nor a single comparison.
    let cached = cached_matrix(
        gate.source_key(),
        &snapshot.store_id,
        snapshot.graph_version,
    );
    let matrix = match (&cached, snapshot.missing_entities.is_empty()) {
        (Some(matrix), _) => Some(matrix.clone()),
        (None, true) => None,
        (None, false) => {
            let conn = db.read()?;
            Some(Arc::new(load_entity_vectors(&conn, prepared.dim)?))
        }
    };
    let mut new_entities = EntityVectors::new(prepared.dim);
    let mut query_norms = Vec::new();
    for (id, vector) in snapshot
        .missing_entities
        .iter()
        .zip(&snapshot.entity_vectors)
    {
        let norm = &prepared.entities[id].norm;
        if new_entities.push(id.clone(), norm, vector) {
            query_norms.push(norm.clone());
        }
    }
    let new_entities = Arc::new(new_entities);
    // Matrix and queries hold only entities linkable by similarity; a document
    // whose new entities are all literals or provision references asks nothing.
    let knn_result = if new_entities.is_empty() {
        synonyms::KnnResult::default()
    } else {
        let matrix = matrix.clone().unwrap_or_default();
        let new_entities = new_entities.clone();
        let synonym_settings = settings.synonyms;
        tokio::task::spawn_blocking(move || {
            let queries: Vec<Query<'_>> = new_entities
                .ids
                .iter()
                .zip(&query_norms)
                .enumerate()
                .map(|(i, (id, norm))| Query {
                    id,
                    norm,
                    vector: &new_entities.data[i * new_entities.dim..(i + 1) * new_entities.dim],
                })
                .collect();
            knn(
                &queries,
                &[matrix.as_ref(), new_entities.as_ref()],
                &synonym_settings,
            )
        })
        .await
        .map_err(|e| TentaGrafError::Worker(e.to_string()))?
    };

    let mut report = {
        let mut conn = db.write()?;
        commit_document(
            &mut conn,
            &input,
            &prepared,
            &snapshot,
            &knn_result.pairs,
            settings,
        )?
    };
    report.knn_comparisons = knn_result.comparisons;

    forget_matrix(gate.source_key());
    drop(cached);
    if let (Some(matrix), 0) = (matrix, report.entities_removed) {
        let mut extended = Arc::unwrap_or_clone(matrix);
        extended.extend(&new_entities);
        remember_matrix(
            gate.source_key(),
            &snapshot.store_id,
            report.graph_version,
            Arc::new(extended),
        );
    }
    Ok(report)
}

fn commit_document(
    conn: &mut Connection,
    input: &DocumentInput,
    prepared: &Prepared,
    snapshot: &Snapshot,
    synonym_pairs: &[SynonymPair],
    settings: &BuildSettings,
) -> Result<BuildReport> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (store_id, graph_version) = store_state(&tx)?;
    if store_id != snapshot.store_id || graph_version != snapshot.graph_version {
        return Err(TentaGrafError::ConcurrentChange);
    }
    let file_exists = tx
        .query_row(
            "SELECT 1 FROM source_files WHERE file_id = ?1",
            [&input.doc_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !file_exists {
        return Err(TentaGrafError::InvalidDocument(
            "the source file no longer exists".into(),
        ));
    }

    let old = touched(&tx, &input.doc_id)?;
    tx.execute("DELETE FROM tg_passages WHERE doc_id = ?1", [&input.doc_id])?;
    tx.execute(
        "INSERT INTO tg_documents(doc_id, status, error, fragments, unreadable, updated_at) \
         VALUES (?1, 'ready', '', ?2, ?3, datetime('now')) \
         ON CONFLICT(doc_id) DO UPDATE SET status = 'ready', error = '', \
         fragments = excluded.fragments, unreadable = excluded.unreadable, \
         updated_at = excluded.updated_at",
        params![
            input.doc_id,
            prepared.passages.len() as i64,
            prepared.unreadable as i64
        ],
    )?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO tg_passages(passage_id, doc_id, chunk_index, text, text_sha256, \
             embedding, openie_state, extractor_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for p in &prepared.passages {
            insert.execute(params![
                p.key,
                input.doc_id,
                p.chunk_index,
                p.text,
                p.sha,
                encode(&p.embedding),
                p.state,
                p.extractor_id
            ])?;
        }
    }
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO tg_entities(entity_id, norm, display_name, embedding) \
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (id, vector) in snapshot
            .missing_entities
            .iter()
            .zip(&snapshot.entity_vectors)
        {
            let entity = &prepared.entities[id];
            insert.execute(params![id, entity.norm, entity.display, encode(vector)])?;
        }
    }
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO tg_facts(fact_id, subject_id, predicate, object_id, text, embedding) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (id, vector) in snapshot.missing_facts.iter().zip(&snapshot.fact_vectors) {
            let fact = &prepared.facts[id];
            insert.execute(params![
                id,
                fact.subject_id,
                fact.predicate,
                fact.object_id,
                fact.text,
                encode(vector)
            ])?;
        }
    }
    {
        let mut link_entity = tx.prepare_cached(
            "INSERT OR IGNORE INTO tg_passage_entities(passage_id, entity_id) VALUES (?1, ?2)",
        )?;
        let mut link_fact = tx.prepare_cached(
            "INSERT OR IGNORE INTO tg_fact_passages(fact_id, passage_id) VALUES (?1, ?2)",
        )?;
        for p in &prepared.passages {
            for entity in &p.entities {
                link_entity.execute(params![p.key, entity])?;
            }
            for fact in &p.facts {
                link_fact.execute(params![fact, p.key])?;
            }
        }
    }

    let (facts_removed, entities_removed) = remove_orphans(&tx, &old.facts, &old.entities)?;
    remove_unused_cache(&tx, &old.shas)?;
    let synonym_pairs_written = write_synonyms(&tx, synonym_pairs)?;
    drop_unlinkable_synonyms(&tx, prepared.entities.keys())?;

    set_meta(&tx, meta_key::EMBEDDING_ALIAS, &input.embedding.alias)?;
    set_meta(
        &tx,
        meta_key::EMBEDDING_TARGET_MODEL,
        &input.embedding.target_model,
    )?;
    set_meta(&tx, meta_key::EMBEDDING_DIM, &prepared.dim.to_string())?;
    record_synonym_settings(&tx, &settings.synonyms)?;
    let graph_version = bump_version(&tx)?;
    tx.commit()?;

    Ok(BuildReport {
        passages: prepared.passages.len(),
        unreadable: prepared.unreadable,
        entities_added: snapshot.missing_entities.len(),
        facts_added: snapshot.missing_facts.len(),
        synonym_pairs: synonym_pairs_written,
        knn_comparisons: 0,
        entities_removed,
        facts_removed,
        graph_version,
    })
}

/// Removes the graph contribution of `doc_id` inside the caller's
/// transaction: the document, its passages and links, the facts and entities
/// no other passage uses (their synonyms go by cascade), and the OpenIE cache
/// rows of the document's fragment texts that no passage refers to any more -
/// the text of a deleted file must not survive in the cache. Shared facts and
/// entities stay.
///
/// Must run BEFORE the `source_files` row is deleted: the foreign-key cascade
/// would take the document's passages first, and with them the only record
/// of which facts, entities and cached texts were its own. A caller removing
/// many rows at once (a whole source) deletes them first and calls [`sweep`].
///
/// A document recorded as failed has no passages left (see [`mark_failed`])
/// while the cache still holds the extractions of its fragments, so for it,
/// and for a file that never reached the graph (an extraction stopped before
/// the build), every cache row no passage uses goes.
pub fn delete_document(
    tx: &Transaction<'_>,
    gate: &WriteGate,
    doc_id: &str,
) -> Result<DeleteReport> {
    let status: Option<String> = tx
        .query_row(
            "SELECT status FROM tg_documents WHERE doc_id = ?1",
            [doc_id],
            |row| row.get(0),
        )
        .optional()?;
    let shas = touched(tx, doc_id)?.shas;
    let mut report = withdraw_document(tx, gate, doc_id)?;
    report.cache_rows_removed = if status.as_deref() == Some("ready") {
        remove_unused_cache(tx, &shas)?
    } else {
        sweep_cache(tx)?
    };
    if report.cache_rows_removed > 0 && !report.document_removed {
        bump_version(tx)?;
    }
    Ok(report)
}

/// Removes the graph contribution of `doc_id` inside the caller's
/// transaction while the file stays: its document row, passages and links,
/// and the facts and entities only they used. The OpenIE cache is kept - the
/// file's text may be extracted again, and the cache is what makes that free.
///
/// Used when the file's fragments were written again without a graph build
/// (TentaGraf switched off, a cancelled or failed build): a graph document
/// left `ready` would describe text the dense index no longer holds, and the
/// graph would count as complete. Without the row the file is a missing
/// graph, so the graph is `Incomplete` and searches skip it until a build.
/// Writes nothing when the document has no graph row.
pub fn withdraw_document(
    tx: &Transaction<'_>,
    _gate: &WriteGate,
    doc_id: &str,
) -> Result<DeleteReport> {
    if !has_document(tx, doc_id)? {
        return Ok(DeleteReport::default());
    }
    let old = touched(tx, doc_id)?;
    tx.execute("DELETE FROM tg_documents WHERE doc_id = ?1", [doc_id])?;
    let (facts_removed, entities_removed) = remove_orphans(tx, &old.facts, &old.entities)?;
    bump_version(tx)?;
    Ok(DeleteReport {
        document_removed: true,
        facts_removed,
        entities_removed,
        cache_rows_removed: 0,
    })
}

/// Whether `doc_id` has a graph row (ready or failed).
pub fn has_document(conn: &Connection, doc_id: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM tg_documents WHERE doc_id = ?1",
            [doc_id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// [`withdraw_document`] in a transaction of its own, for a caller outside
/// any transaction. Reads first and takes neither the gate nor the write lock
/// when the document has no graph row, so a source that never built a graph
/// gets no write at all.
pub async fn withdraw(db: &DbPool, source_key: &str, doc_id: &str) -> Result<bool> {
    let present = {
        let conn = db.read()?;
        has_document(&conn, doc_id)?
    };
    if !present {
        return Ok(false);
    }
    let gate = super::write_gate(source_key).await;
    let mut conn = db.write()?;
    let tx = conn.transaction()?;
    let report = withdraw_document(&tx, &gate, doc_id)?;
    tx.commit()?;
    Ok(report.document_removed)
}

/// Removes, inside the caller's transaction, what deleted `source_files`
/// rows left behind once the cascade took their documents: every fact without
/// a passage, every entity without a passage or fact, every OpenIE cache row
/// no passage uses. For the removal of many files at once (a whole source),
/// where one sweep is cheaper than one [`delete_document`] per file.
pub fn sweep(tx: &Transaction<'_>, _gate: &WriteGate) -> Result<DeleteReport> {
    let (facts_removed, entities_removed) = sweep_orphans(tx)?;
    let cache_rows_removed = sweep_cache(tx)?;
    let report = DeleteReport {
        document_removed: false,
        facts_removed,
        entities_removed,
        cache_rows_removed,
    };
    if report != DeleteReport::default() {
        bump_version(tx)?;
    }
    Ok(report)
}

/// Records that the graph of `doc_id` could not be built, inside the caller's
/// transaction (next to the file status). The document's passages are
/// removed - there is no partial graph of a document - and so are the facts
/// and entities only they used. OpenIE cache rows stay: they make the retry
/// cheap, and `delete_document` removes them with the file.
pub fn mark_failed(
    tx: &Transaction<'_>,
    _gate: &WriteGate,
    doc_id: &str,
    error: &str,
) -> Result<DeleteReport> {
    let old = touched(tx, doc_id)?;
    tx.execute("DELETE FROM tg_passages WHERE doc_id = ?1", [doc_id])?;
    tx.execute(
        "INSERT INTO tg_documents(doc_id, status, error, fragments, unreadable, updated_at) \
         VALUES (?1, 'failed', ?2, 0, 0, datetime('now')) \
         ON CONFLICT(doc_id) DO UPDATE SET status = 'failed', error = excluded.error, \
         fragments = 0, unreadable = 0, updated_at = excluded.updated_at",
        params![doc_id, error],
    )?;
    let (facts_removed, entities_removed) = remove_orphans(tx, &old.facts, &old.entities)?;
    bump_version(tx)?;
    Ok(DeleteReport {
        document_removed: false,
        facts_removed,
        entities_removed,
        cache_rows_removed: 0,
    })
}

/// Invalidates every vector inside the caller's transaction (an archive
/// imported under a different embedding model). Triples, links and the OpenIE
/// cache stay, so `reembed` restores the graph without any model call.
pub fn mark_stale_embeddings(tx: &Transaction<'_>, _gate: &WriteGate) -> Result<()> {
    for table in ["tg_passages", "tg_entities", "tg_facts"] {
        tx.execute(&format!("UPDATE {table} SET embedding = X''"), [])?;
    }
    tx.execute("DELETE FROM tg_synonyms", [])?;
    set_meta(tx, meta_key::STATE, schema::STATE_STALE_EMBEDDINGS)?;
    bump_version(tx)?;
    Ok(())
}

/// Embeds every passage, entity and fact again with the current model and
/// recomputes all synonym pairs. No language-model call: texts are in the
/// store. Clears the `stale_embeddings` state.
pub async fn reembed(
    db: &DbPool,
    gate: &WriteGate,
    embedder: &dyn TextEmbedder,
    identity: &EmbeddingIdentity,
    settings: &BuildSettings,
) -> Result<ReembedReport> {
    let (store_id, graph_version, passages, entities, facts) = {
        let conn = db.read()?;
        let (store_id, graph_version) = store_state(&conn)?;
        (
            store_id,
            graph_version,
            id_texts(
                &conn,
                "SELECT passage_id, text FROM tg_passages ORDER BY passage_id",
            )?,
            id_texts(
                &conn,
                "SELECT entity_id, norm FROM tg_entities ORDER BY entity_id",
            )?,
            id_texts(&conn, "SELECT fact_id, text FROM tg_facts ORDER BY fact_id")?,
        )
    };
    let (entity_texts, passage_texts, fact_texts) =
        (texts_of(&entities), texts_of(&passages), texts_of(&facts));
    let entity_vectors = embed_all(embedder, &entity_texts, 0, settings.embed_batch).await?;
    let dim = entity_vectors.first().map_or(0, Vec::len);
    let passage_vectors = embed_all(embedder, &passage_texts, dim, settings.embed_batch).await?;
    let dim = dim.max(passage_vectors.first().map_or(0, Vec::len));
    let fact_vectors = embed_all(embedder, &fact_texts, dim, settings.embed_batch).await?;
    let dim = dim.max(fact_vectors.first().map_or(0, Vec::len));

    let mut matrix = EntityVectors::new(dim);
    let mut norms = Vec::new();
    for ((id, norm), vector) in entities.iter().zip(&entity_vectors) {
        if matrix.push(id.clone(), norm, vector) {
            norms.push(norm.clone());
        }
    }
    let matrix = Arc::new(matrix);
    let knn_result = full_knn(matrix.clone(), norms, settings.synonyms).await?;

    let graph_version = {
        let mut conn = db.write()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if store_state(&tx)? != (store_id.clone(), graph_version) {
            return Err(TentaGrafError::ConcurrentChange);
        }
        for (sql, rows, vectors) in [
            (
                "UPDATE tg_passages SET embedding = ?2 WHERE passage_id = CAST(?1 AS INTEGER)",
                &passages,
                &passage_vectors,
            ),
            (
                "UPDATE tg_entities SET embedding = ?2 WHERE entity_id = ?1",
                &entities,
                &entity_vectors,
            ),
            (
                "UPDATE tg_facts SET embedding = ?2 WHERE fact_id = ?1",
                &facts,
                &fact_vectors,
            ),
        ] {
            let mut update = tx.prepare_cached(sql)?;
            for ((id, _), vector) in rows.iter().zip(vectors) {
                update.execute(params![id, encode(vector)])?;
            }
        }
        tx.execute("DELETE FROM tg_synonyms", [])?;
        write_synonyms(&tx, &knn_result.pairs)?;
        set_meta(&tx, meta_key::EMBEDDING_ALIAS, &identity.alias)?;
        set_meta(
            &tx,
            meta_key::EMBEDDING_TARGET_MODEL,
            &identity.target_model,
        )?;
        set_meta(&tx, meta_key::EMBEDDING_DIM, &dim.to_string())?;
        set_meta(&tx, meta_key::STATE, schema::STATE_READY)?;
        record_synonym_settings(&tx, &settings.synonyms)?;
        let version = bump_version(&tx)?;
        tx.commit()?;
        version
    };
    remember_matrix(gate.source_key(), &store_id, graph_version, matrix);
    Ok(ReembedReport {
        passages: passages.len(),
        entities: entities.len(),
        facts: facts.len(),
        synonym_pairs: knn_result.pairs.len(),
        graph_version,
    })
}

/// Coverage and size of the graph. Coverage is computed against
/// `source_files` at read time, never stored, so it cannot drift.
pub fn status(conn: &Connection) -> Result<GraphStatus> {
    let count = |sql: &str| -> Result<usize> {
        Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))? as usize)
    };
    let files_ready = count("SELECT COUNT(*) FROM source_files WHERE status = 'ready'")?;
    let files_without_graph = count(&format!(
        "SELECT COUNT(*) FROM source_files f WHERE {FILE_WITHOUT_GRAPH}"
    ))?;
    let meta = index_meta(conn)?;
    let state = if meta.stale_embeddings {
        GraphState::StaleEmbeddings
    } else if files_without_graph > 0 {
        GraphState::Incomplete
    } else {
        GraphState::Ready
    };
    Ok(GraphStatus {
        state,
        files_ready,
        files_without_graph,
        documents_ready: count("SELECT COUNT(*) FROM tg_documents WHERE status = 'ready'")?,
        documents_failed: count("SELECT COUNT(*) FROM tg_documents WHERE status = 'failed'")?,
        passages: count("SELECT COUNT(*) FROM tg_passages")?,
        entities: count("SELECT COUNT(*) FROM tg_entities")?,
        facts: count("SELECT COUNT(*) FROM tg_facts")?,
        synonyms: count("SELECT COUNT(*) FROM tg_synonyms")?,
        graph_version: meta.graph_version,
        embedding_target_model: meta.embedding_target_model,
        embedding_dim: meta.embedding_dim,
    })
}

/// A ready source file without a ready graph document.
const FILE_WITHOUT_GRAPH: &str = "f.status = 'ready' AND NOT EXISTS \
     (SELECT 1 FROM tg_documents d WHERE d.doc_id = f.file_id AND d.status = 'ready')";

/// Whether any ready file lacks a ready graph: the one coverage question a
/// search asks, answered without counting anything.
pub fn any_file_without_graph(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM source_files f WHERE {FILE_WITHOUT_GRAPH})"),
        [],
        |row| row.get::<_, bool>(0),
    )?)
}

/// Index metadata (normalization, fact text format, embedding space, version).
pub fn index_meta(conn: &Connection) -> Result<IndexMeta> {
    let meta = read_meta(conn)?;
    let text = |key: &str| meta.get(key).cloned().unwrap_or_default();
    let int = |key: &str| -> Result<i64> {
        text(key)
            .parse()
            .map_err(|_| TentaGrafError::Corrupt(format!("tg_meta.{key}")))
    };
    Ok(IndexMeta {
        schema_version: int(meta_key::SCHEMA_VERSION)?,
        normalization: text(meta_key::NORMALIZATION),
        fact_text_format: text(meta_key::FACT_TEXT_FORMAT),
        embedding_alias: text(meta_key::EMBEDDING_ALIAS),
        embedding_target_model: text(meta_key::EMBEDDING_TARGET_MODEL),
        embedding_dim: text(meta_key::EMBEDDING_DIM).parse().ok(),
        graph_version: int(meta_key::GRAPH_VERSION)?,
        stale_embeddings: text(meta_key::STATE) == schema::STATE_STALE_EMBEDDINGS,
        store_id: text(meta_key::STORE_ID),
    })
}

/// Every undirected entity-entity edge with its weight. Self-loops are not
/// edges; a pair joined by facts and a synonym is one edge.
pub fn entity_pair_weights(conn: &Connection) -> Result<Vec<EntityPairWeight>> {
    let mut pairs: BTreeMap<(String, String), (usize, Option<f32>)> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT min(f.subject_id, f.object_id), max(f.subject_id, f.object_id), COUNT(*) \
             FROM tg_fact_passages fp JOIN tg_facts f ON f.fact_id = fp.fact_id \
             WHERE f.subject_id <> f.object_id GROUP BY 1, 2",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        for row in rows {
            let (a, b, n) = row?;
            pairs.entry((a, b)).or_default().0 = n as usize;
        }
    }
    {
        let mut stmt = conn.prepare("SELECT entity_a, entity_b, score FROM tg_synonyms")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, f64>(2)?,
            ))
        })?;
        for row in rows {
            let (a, b, score) = row?;
            pairs.entry((a, b)).or_default().1 = Some(score as f32);
        }
    }
    Ok(pairs
        .into_iter()
        .map(|((a, b), (fact_count, synonym))| EntityPairWeight {
            weight: (fact_count as f32).max(synonym.unwrap_or(0.0)),
            a,
            b,
            fact_count,
            synonym,
        })
        .collect())
}

/// Every passage-entity ("contains") edge as (passage `ref_id`, entity id).
pub fn passage_entity_links(conn: &Connection) -> Result<Vec<(u64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT passage_id, entity_id FROM tg_passage_entities ORDER BY passage_id, entity_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| row.map(|(p, e)| (ref_id_of(p), e)).map_err(Into::into))
        .collect()
}

/// Every fact with its vector, ordered by id.
pub fn fact_rows(conn: &Connection) -> Result<Vec<FactRow>> {
    let mut stmt = conn.prepare(
        "SELECT f.subject_id, s.display_name, f.predicate, f.object_id, o.display_name, \
         f.embedding FROM tg_facts f \
         JOIN tg_entities s ON s.entity_id = f.subject_id \
         JOIN tg_entities o ON o.entity_id = f.object_id ORDER BY f.fact_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(FactRow {
            subject_id: row.get(0)?,
            subject_name: row.get(1)?,
            predicate: row.get(2)?,
            object_id: row.get(3)?,
            object_name: row.get(4)?,
            embedding: decode(&row.get::<_, Vec<u8>>(5)?),
        })
    })?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

/// Every passage with its vector, ordered by `ref_id` key.
pub fn passage_rows(conn: &Connection) -> Result<Vec<PassageRow>> {
    let mut stmt = conn.prepare(
        "SELECT passage_id, doc_id, chunk_index, embedding FROM tg_passages \
         ORDER BY passage_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(PassageRow {
            ref_id: ref_id_of(row.get(0)?),
            doc_id: row.get(1)?,
            chunk_index: row.get(2)?,
            embedding: decode(&row.get::<_, Vec<u8>>(3)?),
        })
    })?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

fn prepare(input: &DocumentInput, align: bool) -> Result<Prepared> {
    let mut prepared = Prepared {
        dim: 0,
        passages: Vec::with_capacity(input.fragments.len()),
        entities: BTreeMap::new(),
        facts: BTreeMap::new(),
        unreadable: 0,
    };
    let label = document_label(input);
    let mut seen_index = HashSet::new();
    let mut seen_key = HashSet::new();
    for fragment in &input.fragments {
        if !seen_index.insert(fragment.chunk_index) || !seen_key.insert(fragment.ref_id) {
            return Err(TentaGrafError::InvalidDocument(format!(
                "fragment {} appears twice",
                fragment.chunk_index
            )));
        }
        let embedding = unit_vector(&fragment.embedding)?;
        if prepared.dim == 0 {
            prepared.dim = embedding.len();
        } else if embedding.len() != prepared.dim {
            return Err(TentaGrafError::InvalidEmbedding(format!(
                "fragment {} has {} dimensions, expected {}",
                fragment.chunk_index,
                embedding.len(),
                prepared.dim
            )));
        }
        let mut passage = PreparedPassage {
            key: passage_key(fragment.ref_id),
            chunk_index: fragment.chunk_index,
            text: fragment.text.clone(),
            sha: text_sha256(&fragment.text),
            embedding,
            state: "not_applicable",
            extractor_id: String::new(),
            facts: BTreeSet::new(),
            entities: BTreeSet::new(),
        };
        if let FragmentOpenIe::Extracted {
            extractor_id,
            extraction,
        } = &fragment.openie
        {
            passage.extractor_id = extractor_id.clone();
            add_triples(&mut prepared, &mut passage, extraction, align, &label);
            passage.state = if extraction.state == OpenIeState::Unreadable {
                prepared.unreadable += 1;
                "unreadable"
            } else if passage.facts.is_empty() {
                "no_entities"
            } else {
                "ok"
            };
        }
        prepared.passages.push(passage);
    }
    Ok(prepared)
}

/// The document a bare provision reference belongs to.
struct DocumentLabel {
    /// Normalized qualifier appended to the reference.
    norm: String,
    /// Spelling shown next to the reference.
    display: String,
}

/// The title of a document: the first segment of the first `# A › B` place
/// line of its fragments (the outline puts the document title first), unless
/// that segment is itself a provision ("Art. 1. Zmiany" of a text without a
/// title). Without a title the document id stands in: it names nothing to a
/// reader, but it keeps the provisions of two documents apart.
fn document_label(input: &DocumentInput) -> DocumentLabel {
    let title = input.fragments.iter().find_map(|fragment| {
        let place = fragment.text.lines().next()?.strip_prefix("# ")?;
        let title = place.split(" › ").next()?.trim();
        let norm = normalize(title)?;
        provision_norm(title).is_none().then(|| DocumentLabel {
            norm,
            display: title.to_string(),
        })
    });
    title.unwrap_or_else(|| DocumentLabel {
        norm: normalize(&input.doc_id).unwrap_or_else(|| input.doc_id.clone()),
        display: input.doc_id.clone(),
    })
}

/// Normalized form and display spelling of a triple end. An end that starts
/// with a provision reference spells "§" as "paragraf" ([`provision_norm`]);
/// a bare one ("art. 3", "§ 5 ust. 2") also gets the document's label, since
/// "art 3" of two statutes are two different provisions and one node would
/// join documents that have nothing in common. A reference that already
/// names its act ("art. 3 ustawy o PCC") is kept as written, even when the
/// act is another document's: the text named it.
fn qualified_end(norm: String, spelling: &str, label: &DocumentLabel) -> (String, String) {
    match provision_norm(spelling) {
        Some(reference) if is_bare_provision(&reference) => (
            format!("{reference} {}", label.norm),
            format!("{spelling} ({})", label.display),
        ),
        Some(reference) => (reference, spelling.to_string()),
        None => (norm, spelling.to_string()),
    }
}

/// Normalizes the triples of one fragment into facts, entities and links.
/// An entity exists only as the end of a triple; the entity list of the
/// fragment serves for aligning inflected ends and for display spelling.
fn add_triples(
    prepared: &mut Prepared,
    passage: &mut PreparedPassage,
    extraction: &Extraction,
    align: bool,
    label: &DocumentLabel,
) {
    let mut listed_spelling: HashMap<String, &str> = HashMap::new();
    for entity in &extraction.entities {
        if let Some(norm) = normalize(entity) {
            listed_spelling.entry(norm).or_insert(entity.trim());
        }
    }
    let listed: HashSet<String> = listed_spelling.keys().cloned().collect();
    let end = |raw: &str| -> Option<(String, String)> {
        let mut norm = normalize(raw)?;
        if align {
            if let Some(form) = listed_form(&norm, &listed) {
                norm = form;
            }
        }
        let display = listed_spelling
            .get(&norm)
            .copied()
            .unwrap_or_else(|| raw.trim());
        Some(qualified_end(norm, display, label))
    };
    for [s, p, o] in &extraction.triples {
        let (Some(predicate), Some((subject, subject_display)), Some((object, object_display))) =
            (normalize(p), end(s), end(o))
        else {
            continue;
        };
        let subject_id = entity_id(&subject);
        let object_id = entity_id(&object);
        for (id, norm, display) in [
            (&subject_id, &subject, subject_display),
            (&object_id, &object, object_display),
        ] {
            prepared
                .entities
                .entry(id.clone())
                .or_insert_with(|| PreparedEntity {
                    norm: norm.clone(),
                    display,
                });
        }
        let id = fact_id(&subject, &predicate, &object);
        passage.entities.insert(subject_id.clone());
        passage.entities.insert(object_id.clone());
        passage.facts.insert(id.clone());
        prepared.facts.entry(id).or_insert_with(|| PreparedFact {
            text: fact_text(&subject, &predicate, &object),
            subject_id,
            predicate,
            object_id,
        });
    }
}

fn snapshot(
    conn: &Connection,
    prepared: &Prepared,
    identity: &EmbeddingIdentity,
) -> Result<Snapshot> {
    if stored_stale(conn)? {
        return Err(TentaGrafError::StaleEmbeddings);
    }
    let meta = read_meta(conn)?;
    let stored_model = meta
        .get(meta_key::EMBEDDING_TARGET_MODEL)
        .cloned()
        .unwrap_or_default();
    let stored_dim = stored_dim(conn)?;
    let populated = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tg_passages) OR EXISTS(SELECT 1 FROM tg_entities)",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if populated
        && prepared.dim > 0
        && (stored_model != identity.target_model || stored_dim != Some(prepared.dim))
    {
        return Err(TentaGrafError::EmbeddingMismatch {
            stored_model,
            stored_dim: stored_dim.unwrap_or(0),
            current_model: identity.target_model.clone(),
            current_dim: prepared.dim,
        });
    }
    let (store_id, graph_version) = store_state(conn)?;
    let mut entity_exists =
        conn.prepare_cached("SELECT 1 FROM tg_entities WHERE entity_id = ?1")?;
    let mut missing_entities = Vec::new();
    for id in prepared.entities.keys() {
        if entity_exists
            .query_row([id], |_| Ok(()))
            .optional()?
            .is_none()
        {
            missing_entities.push(id.clone());
        }
    }
    let mut fact_exists = conn.prepare_cached("SELECT 1 FROM tg_facts WHERE fact_id = ?1")?;
    let mut missing_facts = Vec::new();
    for id in prepared.facts.keys() {
        if fact_exists
            .query_row([id], |_| Ok(()))
            .optional()?
            .is_none()
        {
            missing_facts.push(id.clone());
        }
    }
    Ok(Snapshot {
        store_id,
        graph_version,
        missing_entities,
        missing_facts,
        entity_vectors: Vec::new(),
        fact_vectors: Vec::new(),
    })
}

/// The texts of `(id, text)` rows, in order. A named function rather than a
/// closure: a closure over borrowed rows held across an `.await` makes the
/// future not provably `Send`.
fn texts_of(rows: &[(String, String)]) -> Vec<String> {
    rows.iter().map(|(_, text)| text.clone()).collect()
}

/// Embeds `texts` in batches; every vector must be finite, non-zero and of
/// `dim` dimensions (`dim == 0` adopts the first vector's size). Returned
/// vectors are L2-normalized.
async fn embed_all(
    embedder: &dyn TextEmbedder,
    texts: &[String],
    dim: usize,
    batch: usize,
) -> Result<Vec<Vec<f32>>> {
    let mut out = Vec::with_capacity(texts.len());
    let mut dim = dim;
    for chunk in texts.chunks(batch.max(1)) {
        let vectors = embedder
            .embed(chunk)
            .await
            .map_err(TentaGrafError::Embedder)?;
        if vectors.len() != chunk.len() {
            return Err(TentaGrafError::InvalidEmbedding(format!(
                "{} vectors for {} texts",
                vectors.len(),
                chunk.len()
            )));
        }
        for vector in vectors {
            let vector = unit_vector(&vector)?;
            if dim == 0 {
                dim = vector.len();
            } else if vector.len() != dim {
                return Err(TentaGrafError::InvalidEmbedding(format!(
                    "{} dimensions, expected {dim}",
                    vector.len()
                )));
            }
            out.push(vector);
        }
    }
    Ok(out)
}

async fn full_knn(
    matrix: Arc<EntityVectors>,
    norms: Vec<String>,
    settings: SynonymSettings,
) -> Result<synonyms::KnnResult> {
    tokio::task::spawn_blocking(move || {
        let queries: Vec<Query<'_>> = matrix
            .ids
            .iter()
            .zip(&norms)
            .enumerate()
            .map(|(i, (id, norm))| Query {
                id,
                norm,
                vector: &matrix.data[i * matrix.dim..(i + 1) * matrix.dim],
            })
            .collect();
        knn(&queries, &[matrix.as_ref()], &settings)
    })
    .await
    .map_err(|e| TentaGrafError::Worker(e.to_string()))
}

fn unit_vector(vector: &[f32]) -> Result<Vec<f32>> {
    if vector.is_empty() {
        return Err(TentaGrafError::InvalidEmbedding("empty vector".into()));
    }
    if vector.iter().any(|x| !x.is_finite()) {
        return Err(TentaGrafError::InvalidEmbedding(
            "vector holds NaN or infinity".into(),
        ));
    }
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm == 0.0 || !norm.is_finite() {
        return Err(TentaGrafError::InvalidEmbedding("zero vector".into()));
    }
    Ok(vector.iter().map(|x| x / norm).collect())
}

fn encode(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn decode(bytes: &[u8]) -> Vec<f32> {
    let (words, _) = bytes.as_chunks::<4>();
    words.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

fn load_entity_vectors(conn: &Connection, dim: usize) -> Result<EntityVectors> {
    let mut matrix = EntityVectors::new(dim);
    let mut stmt =
        conn.prepare("SELECT entity_id, norm, embedding FROM tg_entities ORDER BY entity_id")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Vec<u8>>(2)?,
        ))
    })?;
    for row in rows {
        let (id, norm, blob) = row?;
        let vector = decode(&blob);
        if vector.len() != dim {
            return Err(TentaGrafError::Corrupt(format!(
                "entity vector has {} dimensions, the store records {dim}",
                vector.len()
            )));
        }
        matrix.push(id, &norm, &vector);
    }
    Ok(matrix)
}

fn id_texts(conn: &Connection, sql: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |row| {
        let id = match row.get_ref(0)? {
            rusqlite::types::ValueRef::Integer(n) => n.to_string(),
            _ => row.get::<_, String>(0)?,
        };
        Ok((id, row.get::<_, String>(1)?))
    })?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

struct Touched {
    facts: Vec<String>,
    entities: Vec<String>,
    shas: Vec<String>,
}

/// Facts, entities and fragment texts the current passages of `doc_id` use.
fn touched(conn: &Connection, doc_id: &str) -> Result<Touched> {
    let list = |sql: &str| -> Result<Vec<String>> {
        let mut stmt = conn.prepare_cached(sql)?;
        let rows = stmt.query_map([doc_id], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
    };
    Ok(Touched {
        facts: list(
            "SELECT DISTINCT fp.fact_id FROM tg_fact_passages fp \
             JOIN tg_passages p ON p.passage_id = fp.passage_id WHERE p.doc_id = ?1",
        )?,
        entities: list(
            "SELECT DISTINCT pe.entity_id FROM tg_passage_entities pe \
             JOIN tg_passages p ON p.passage_id = pe.passage_id WHERE p.doc_id = ?1",
        )?,
        shas: list("SELECT DISTINCT text_sha256 FROM tg_passages WHERE doc_id = ?1")?,
    })
}

/// Deletes the given facts and entities when nothing refers to them any more.
/// Returns (facts removed, entities removed).
fn remove_orphans(
    conn: &Connection,
    facts: &[String],
    entities: &[String],
) -> Result<(usize, usize)> {
    let mut fact_delete = conn.prepare_cached(
        "DELETE FROM tg_facts WHERE fact_id = ?1 AND NOT EXISTS \
         (SELECT 1 FROM tg_fact_passages WHERE fact_id = ?1)",
    )?;
    let mut facts_removed = 0;
    for id in facts {
        facts_removed += fact_delete.execute([id])?;
    }
    let mut entity_delete = conn.prepare_cached(
        "DELETE FROM tg_entities WHERE entity_id = ?1 \
         AND NOT EXISTS (SELECT 1 FROM tg_passage_entities WHERE entity_id = ?1) \
         AND NOT EXISTS (SELECT 1 FROM tg_facts WHERE subject_id = ?1 OR object_id = ?1)",
    )?;
    let mut entities_removed = 0;
    for id in entities {
        entities_removed += entity_delete.execute([id])?;
    }
    Ok((facts_removed, entities_removed))
}

/// Deletes every fact without a passage and every entity without a passage or
/// fact. Returns (facts removed, entities removed).
fn sweep_orphans(conn: &Connection) -> Result<(usize, usize)> {
    let facts = conn.execute(
        "DELETE FROM tg_facts WHERE NOT EXISTS (SELECT 1 FROM tg_fact_passages fp \
         WHERE fp.fact_id = tg_facts.fact_id)",
        [],
    )?;
    let entities = conn.execute(
        "DELETE FROM tg_entities WHERE \
         NOT EXISTS (SELECT 1 FROM tg_passage_entities pe WHERE pe.entity_id = tg_entities.entity_id) \
         AND NOT EXISTS (SELECT 1 FROM tg_facts f WHERE f.subject_id = tg_entities.entity_id) \
         AND NOT EXISTS (SELECT 1 FROM tg_facts f WHERE f.object_id = tg_entities.entity_id)",
        [],
    )?;
    Ok((facts, entities))
}

fn remove_unused_cache(conn: &Connection, shas: &[String]) -> Result<usize> {
    let mut delete = conn.prepare_cached(
        "DELETE FROM tg_openie_cache WHERE text_sha256 = ?1 AND NOT EXISTS \
         (SELECT 1 FROM tg_passages WHERE text_sha256 = ?1)",
    )?;
    let mut removed = 0;
    for sha in shas {
        removed += delete.execute([sha])?;
    }
    Ok(removed)
}

/// Deletes every OpenIE cache row no passage uses.
fn sweep_cache(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM tg_openie_cache WHERE NOT EXISTS (SELECT 1 FROM tg_passages p \
         WHERE p.text_sha256 = tg_openie_cache.text_sha256)",
        [],
    )?)
}

/// Deletes the synonym edges of `entities` that [`may_link`] rejects. A store
/// built before literals and provision references were kept out of the KNN
/// still holds such edges ("20" with "2"); every rebuilt document clears the
/// ones touching its entities, and `reembed` recomputes them all.
fn drop_unlinkable_synonyms<'a>(
    conn: &Connection,
    entities: impl Iterator<Item = &'a String>,
) -> Result<()> {
    let mut edges = conn.prepare_cached(
        "SELECT s.entity_a, s.entity_b, a.norm, b.norm FROM tg_synonyms s \
         JOIN tg_entities a ON a.entity_id = s.entity_a \
         JOIN tg_entities b ON b.entity_id = s.entity_b \
         WHERE s.entity_a = ?1 OR s.entity_b = ?1",
    )?;
    let mut delete =
        conn.prepare_cached("DELETE FROM tg_synonyms WHERE entity_a = ?1 AND entity_b = ?2")?;
    for entity in entities {
        let rejected: Vec<(String, String)> = edges
            .query_map([entity], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .filter_map(|row| match row {
                Ok((a, b, norm_a, norm_b)) if !may_link(&norm_a, &norm_b) => Some(Ok((a, b))),
                Ok(_) => None,
                Err(e) => Some(Err(e)),
            })
            .collect::<rusqlite::Result<_>>()?;
        for (a, b) in rejected {
            delete.execute([a, b])?;
        }
    }
    Ok(())
}

/// Inserts pairs whose two entities still exist, keeping the higher score
/// when the pair is already stored. Returns the number of pairs written.
fn write_synonyms(conn: &Connection, pairs: &[SynonymPair]) -> Result<usize> {
    let mut insert = conn.prepare_cached(
        "INSERT INTO tg_synonyms(entity_a, entity_b, score) \
         SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM tg_entities WHERE entity_id = ?1) \
         AND EXISTS (SELECT 1 FROM tg_entities WHERE entity_id = ?2) \
         ON CONFLICT(entity_a, entity_b) DO UPDATE SET score = max(score, excluded.score)",
    )?;
    let mut written = 0;
    for pair in pairs {
        written += insert.execute(params![pair.a, pair.b, f64::from(pair.score)])?;
    }
    Ok(written)
}

fn read_meta(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare_cached("SELECT key, value FROM tg_meta")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO tg_meta(key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn record_synonym_settings(conn: &Connection, settings: &SynonymSettings) -> Result<()> {
    set_meta(
        conn,
        meta_key::SYNONYM_THRESHOLD,
        &settings.threshold.to_string(),
    )?;
    set_meta(
        conn,
        meta_key::SYNONYM_MAX,
        &settings.max_neighbors.to_string(),
    )?;
    set_meta(
        conn,
        meta_key::SYNONYM_MIN_ALNUM,
        &settings.min_alnum.to_string(),
    )
}

fn store_state(conn: &Connection) -> Result<(String, i64)> {
    let meta = read_meta(conn)?;
    let store_id = meta
        .get(meta_key::STORE_ID)
        .cloned()
        .ok_or_else(|| TentaGrafError::Corrupt("tg_meta.store_id".into()))?;
    let version = meta
        .get(meta_key::GRAPH_VERSION)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| TentaGrafError::Corrupt("tg_meta.graph_version".into()))?;
    Ok((store_id, version))
}

fn stored_stale(conn: &Connection) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT value FROM tg_meta WHERE key = ?1",
            [meta_key::STATE],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .is_some_and(|state| state == schema::STATE_STALE_EMBEDDINGS))
}

fn stored_dim(conn: &Connection) -> Result<Option<usize>> {
    Ok(conn
        .query_row(
            "SELECT value FROM tg_meta WHERE key = ?1",
            [meta_key::EMBEDDING_DIM],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|v| v.parse().ok()))
}

fn bump_version(conn: &Connection) -> Result<i64> {
    conn.execute(
        "UPDATE tg_meta SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT) WHERE key = ?1",
        [meta_key::GRAPH_VERSION],
    )?;
    Ok(conn.query_row(
        "SELECT CAST(value AS INTEGER) FROM tg_meta WHERE key = ?1",
        [meta_key::GRAPH_VERSION],
        |row| row.get(0),
    )?)
}
