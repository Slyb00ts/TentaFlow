// ===== File: services/tentagraf/mod.rs - TentaGraf: knowledge graph of a knowledge source in SQLite =====
//
// TentaGraf turns the fragments a document was split into (the same fragments,
// under the same `ref_id`, as the dense/BM25 index) into a graph of entities,
// facts and passages:
//   - OpenIE per fragment (entities, then triples conditioned on them), cached
//     by fragment text and extractor identity (`openie`);
//   - one normalization of every triple element (`normalize`);
//   - entity, fact and passage rows with their vectors, fact->passage and
//     passage->entity links, synonym pairs by cosine KNN (`synonyms`);
//   - the per-document write, delete and failure transactions plus the reads
//     retrieval needs (`store`);
//   - retrieval: facts scored against the question, a model filter, entity
//     and passage seeds, Personalized PageRank over the graph (`retrieve`,
//     `csr`, `ppr`).
//
// The tables live inside the source's core database (`project.db` for a
// project, schema in `schema`). Model and embedder calls go through the
// `ChatModel` / `TextEmbedder` traits; the flow blocks and the native ingest
// path supply the implementations.
//
// Write discipline: every mutation of one store runs under that store's
// process-wide `write_gate`. Embeddings and the synonym KNN of a document are
// computed under the gate but BEFORE `BEGIN IMMEDIATE`, so the SQLite write
// lock, shared with every other write to the source database, is held only
// for the inserts. The gate is what still lets document B see the entities
// document A committed (A releases it only after COMMIT).
//
// Example:
//   let gate = tentagraf::write_gate(&project_id).await;
//   let report = tentagraf::build_document(&pool, &gate, input, &embedder, &settings).await?;

pub mod csr;
pub mod normalize;
pub mod openie;
pub mod ppr;
pub mod prompts;
pub mod retrieve;
pub mod schema;
mod store;
pub mod synonyms;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;

pub use store::{
    any_file_without_graph, build_document, confirm_vectors, delete_document, entity_pair_weights, fact_rows,
    has_document, index_meta, mark_failed, mark_stale_embeddings, passage_entity_links,
    passage_rows, reembed, status, sweep, withdraw, withdraw_document, BuildReport,
    BuildSettings, DeleteReport, DocumentInput, EmbeddingIdentity, EntityPairWeight, FactRow,
    FragmentInput, FragmentOpenIe, GraphState, GraphStatus, IndexMeta, PassageRow,
    ReembedReport,
};

/// How the task register names the model calls that write or read the graph. They are chat
/// requests, but a file being indexed is not an answer to anyone.
pub(crate) const TASK_KIND: &str = "knowledge.graph";

/// Errors of TentaGraf operations. Callers distinguish the variants:
/// `EmbeddingMismatch` / `StaleEmbeddings` call for a re-embedding job,
/// `Unreadable` is a model-quality verdict, the rest are failures.
#[derive(Debug, thiserror::Error)]
pub enum TentaGrafError {
    #[error("TentaGraf database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("TentaGraf database: {0}")]
    Pool(#[from] crate::db::DbError),
    #[error("embedding call failed: {0:#}")]
    Embedder(anyhow::Error),
    #[error("model call failed: {0:#}")]
    Model(anyhow::Error),
    #[error("invalid embedding: {0}")]
    InvalidEmbedding(String),
    #[error("invalid document: {0}")]
    InvalidDocument(String),
    #[error(
        "TentaGraf vectors were computed with model '{stored_model}' ({stored_dim} dims), the \
         embedding alias now points to '{current_model}' ({current_dim} dims) - recompute \
         TentaGraf vectors"
    )]
    EmbeddingMismatch {
        stored_model: String,
        stored_dim: usize,
        current_model: String,
        current_dim: usize,
    },
    #[error("TentaGraf vectors are stale - recompute TentaGraf vectors")]
    StaleEmbeddings,
    #[error(
        "the stored vectors of the file do not come from the model the embedding alias points to \
         now - index the file again"
    )]
    ForeignVectors,
    #[error("the model returned unreadable answers for {unreadable} of {total} fragments")]
    Unreadable { unreadable: usize, total: usize },
    #[error("TentaGraf changed while the document was being prepared")]
    ConcurrentChange,
    #[error("synonym computation stopped: {0}")]
    Worker(String),
    #[error("corrupt TentaGraf store: {0}")]
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, TentaGrafError>;

/// Embeds texts with the model the source's embedding alias resolves to. One
/// vector per input text, in order. Implementations do not normalize; TentaGraf
/// validates (finite, consistent dimension) and L2-normalizes every vector.
#[async_trait]
pub trait TextEmbedder: Send + Sync {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>>;
}

/// Role of one chat turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    System,
    User,
    Assistant,
}

/// One turn of a chat request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurn {
    pub role: ChatRole,
    pub content: String,
}

/// OpenIE step a model call belongs to (the caller logs it as
/// `"{node}/{ner|triples}#{fragment}"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenIeStep {
    Ner,
    Triples,
}

impl OpenIeStep {
    pub fn as_str(self) -> &'static str {
        match self {
            OpenIeStep::Ner => "ner",
            OpenIeStep::Triples => "triples",
        }
    }
}

/// One model call of the OpenIE stage.
#[derive(Debug, Clone, Copy)]
pub struct ChatRequest<'a> {
    pub step: OpenIeStep,
    /// Position of the fragment in the document (for the event log).
    pub fragment: usize,
    /// 0 for the first call, 1 for the repair call.
    pub attempt: u32,
    /// Model, temperature and token limit of the step.
    pub prompt: &'a openie::StepPrompt,
    pub turns: &'a [ChatTurn],
}

/// Answer of one model call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatReply {
    pub text: String,
    /// The answer stopped at the token limit (`finish_reason == length`), so
    /// the parser first repairs a cut-off JSON.
    pub truncated: bool,
}

/// Runs one chat completion. A [`FragmentCallFailed`] error fails only the
/// fragment the call was for (it counts as unreadable); any other error
/// (backend down, cancelled run) aborts the extraction, and fragments finished
/// before stay in the cache. Implementations sort their errors with
/// [`fragment_call_error`].
#[async_trait]
pub trait ChatModel: Send + Sync {
    async fn chat(&self, request: ChatRequest<'_>) -> anyhow::Result<ChatReply>;
}

/// A model call that failed for its fragment alone: it timed out (a model
/// looping to its token limit), or the backend failed this one request. The
/// next fragment may well succeed, so the document goes on and the fragment
/// is treated like one whose answer stayed unreadable.
#[derive(Debug, thiserror::Error)]
#[error("model call failed for this fragment: {0}")]
pub struct FragmentCallFailed(pub String);

/// Sorts the error of one OpenIE model call. Only a call that failed for its
/// own request - it ran out of its own time (`model.timeout`), or the backend
/// refused or failed exactly this request (`model.request_failed`) - becomes
/// [`FragmentCallFailed`]. Everything else stays an error that aborts the
/// extraction: an outage (`backend.unavailable` / `backend.busy`) the caller
/// waits for and retries, a stopped run (cancelled, or past its own deadline)
/// with no fragment left to go on with, and any cause the allowlist does not
/// name (a missing or unloaded model), which must fail the run as it is.
pub fn fragment_call_error(error: anyhow::Error, run_stopped: bool) -> anyhow::Error {
    let text = format!("{error:#}");
    if !run_stopped && crate::error::is_request_scoped_failure_text(&text) {
        FragmentCallFailed(text).into()
    } else {
        error
    }
}

/// Drops what this process keeps in memory to write the store of
/// `source_key` (the entity matrix of the synonym search). An ingest job calls
/// it when it ends: the matrix only saves reading every entity vector between
/// the documents of one job, and a source nobody is indexing must not keep it.
pub fn release_write_memory(source_key: &str) {
    synonyms::forget_matrix(source_key);
}

/// Exclusive write permission for one TentaGraf store, held across the whole
/// build of a document (embeddings, KNN, transaction) and across every other
/// mutation of the same store. The key names the knowledge source (a project
/// id) and also keys the in-memory entity matrix of that store.
pub struct WriteGate {
    source_key: String,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl WriteGate {
    pub fn source_key(&self) -> &str {
        &self.source_key
    }
}

/// Waits for the write permission of the store named `source_key`. The
/// database file is opened only by this process, so a process mutex is enough
/// to serialize graph writers; SQLite's own lock is then held only for the
/// short insert transaction.
pub async fn write_gate(source_key: &str) -> WriteGate {
    static GATES: OnceLock<parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let lock = {
        let mut gates = GATES.get_or_init(Default::default).lock();
        // A gate nobody holds or waits for is dropped, so the map tracks live
        // writers rather than every source this process ever touched.
        gates.retain(|key, gate| key == source_key || Arc::strong_count(gate) > 1);
        gates
            .entry(source_key.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    WriteGate {
        source_key: source_key.to_string(),
        _guard: lock.lock_owned().await,
    }
}
