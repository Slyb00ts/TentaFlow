// =============================================================================
// Plik: flow_engine/node_adapter.rs
// Opis: Nowy NodeAdapter trait + ExecutionContext + AdapterRegistry. Plan v4.1
//       hard rule 8 (single execute method, streaming on executor not adapter)
//       i v4.1 typed accessor pattern (registry.llm: Arc<LlmNodeAdapter> obok
//       generic mapy). Stage 1b: standalone - stary `flow_engine::adapters`
//       pozostaje nietknięty do czasu executor rewrite w stage 1c.
// =============================================================================

use anyhow::Result;
use async_trait::async_trait;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

use super::dispatcher::{CallProvenance, FlowActor, FlowOrigin};
use super::dispatchers::{
    AuditSink, Clock, ConversationHistoryStore, DocumentsDispatcher, EmbeddingsDispatcher,
    LlmDispatcher, MemoryStore, MetricsSink, PiiRulesStore, ProgressSink, PromptStore,
    RerankDispatcher, SafeFailure, SttDispatcher, TtsCleaningStore, TtsDispatcher, VisionDispatcher,
};
use super::envelope::{FlowEnvelope, NodeInput, TokenUsage};
use super::types::{FlowDataType, FlowNode};
use crate::auth::actor::ActorKind;
use crate::flow_engine::blob_store::BlobStore;

/// Akumulator usage per-node - adaptery LLM/Embeddings pushują tu wynik,
/// executor zlicza po topo loopie do `FlowExecutionOutcome.usage` i mapuje do
/// `TraceStep.usage`.
#[derive(Default)]
pub struct UsageSink {
    inner: Mutex<Vec<(String, TokenUsage)>>,
    /// Model the LLM adapter resolved for this run, in call order. The tokens
    /// alone do not say what spent them, and the caller settling a run (an agent
    /// run row, a Code Studio turn) has to record both.
    models: Mutex<Vec<String>>,
}

impl UsageSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, node_id: impl Into<String>, usage: TokenUsage) {
        if let Ok(mut g) = self.inner.lock() {
            g.push((node_id.into(), usage));
        }
    }

    /// Zwraca per-node usage w kolejności wpisywania, zachowuje wewnętrzny
    /// stan (executor woła to per-node po execute żeby dorzucić do TraceStep).
    pub fn snapshot(&self) -> Vec<(String, TokenUsage)> {
        self.inner.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Records the model an LLM call resolved to, at request-build time - the
    /// only moment both the node config and the envelope fallback have been
    /// applied, and the moment the streaming path shares with the blocking one.
    pub fn record_model(&self, model: impl Into<String>) {
        if let Ok(mut g) = self.models.lock() {
            let model = model.into();
            if g.last() != Some(&model) {
                g.push(model);
            }
        }
    }

    /// The model of the LAST call. A flow may chain several, and the one that
    /// produced the answer is the one worth naming on the run.
    pub fn model(&self) -> Option<String> {
        self.models.lock().ok().and_then(|g| g.last().cloned())
    }

    /// Suma wszystkich token usage zarejestrowanych do tej pory.
    pub fn aggregate(&self) -> TokenUsage {
        let mut total = TokenUsage::default();
        if let Ok(g) = self.inner.lock() {
            for (_, u) in g.iter() {
                total.add(u);
            }
        }
        total
    }

    /// Zwraca i czyści usage zapisany od ostatniego pobrania. Używane przez
    /// executor po `execute()` node'a - usage przypisany do TraceStep tego
    /// node'a, mapa nie kumuluje globalnie.
    pub fn drain(&self) -> Vec<(String, TokenUsage)> {
        self.inner
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }
}

/// A nested model can itself resolve to a flow that stores history. Its
/// execution and accounting stay independent, its input carries the same ACL.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DocumentInput {
    pub(crate) org_id: Option<String>,
    references: std::collections::BTreeSet<(String, String)>,
    shared: bool,
}

impl DocumentInput {
    pub(crate) fn for_run(&self) -> RunSettle {
        let run = RunSettle {
            protected_prompt: !self.references.is_empty(),
            shared_input: Arc::new(std::sync::atomic::AtomicBool::new(self.shared)),
            ..RunSettle::default()
        };
        let documents = crate::project_studio::citations::Documents::default();
        for (handle, id) in &self.references {
            documents.record(handle, id);
        }
        run.retain_documents(&documents);
        run
    }
}

/// What was recognized in the audio a run starts with. An `stt` block given the
/// same audio returns it instead of recognizing the audio again.
#[derive(Debug)]
pub(crate) struct Heard {
    pub(crate) audio_sha256: String,
    pub(crate) recognition: crate::flow_engine::dispatchers::Recognition,
}

/// What a run shares with the code that bounds it from outside (the SLA
/// admission): the id of the audit row the executor created for it.
#[derive(Debug, Default)]
pub struct RunSettle {
    pub(crate) searches: parking_lot::Mutex<std::collections::BTreeMap<String,Vec<crate::compliance::governance::passages::Passage>>>,
    pub(crate) lineage: parking_lot::Mutex<crate::compliance::governance::jobs::Lineage>,
    /// Set by the entry point before the run starts. `envelope.meta` could not
    /// carry it: any block may write there.
    pub(crate) heard: std::sync::OnceLock<Heard>,
    /// The digest of the question a person started the run with, set by its first flow. `None`
    /// in it when another run wrote the text it started with.
    question: std::sync::OnceLock<Option<[u8; 32]>>,
    execution_id: std::sync::atomic::AtomicI64,
    private_documents: std::sync::atomic::AtomicBool,
    pub(crate) protected_prompt: bool,
    pub(crate) shared_input: Arc<std::sync::atomic::AtomicBool>,
    sources: parking_lot::Mutex<Vec<crate::project_studio::citations::Documents>>,
}

impl RunSettle {
    /// A tool may discover a private source after the run has started. Once
    /// that happens, all branches and the finalizer share the restriction.
    pub(crate) fn protect_documents(&self) {
        self.private_documents
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn has_private_documents(&self) -> bool {
        self.private_documents
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn document_refs(&self) -> std::collections::BTreeSet<(String, String)> {
        self.sources
            .lock()
            .iter()
            .flat_map(|source| source.references())
            .collect()
    }

    pub(crate) fn retain_documents(&self, documents: &crate::project_studio::citations::Documents) {
        self.protect_documents();
        let mut sources = self.sources.lock();
        if !sources.iter().any(|source| source.same_reads(documents)) {
            sources.push(documents.clone());
        }
    }

    /// Later reads by the parent cannot alter an already queued task.
    pub(crate) fn document_input(&self, org_id: Option<&str>) -> Option<Arc<DocumentInput>> {
        self.has_private_documents().then(|| {
            Arc::new(DocumentInput {
                org_id: org_id.map(str::to_owned),
                references: self.document_refs(),
                shared: self.shared_input.load(std::sync::atomic::Ordering::Acquire),
            })
        })
    }

    /// The run starts with the `question` of a person, or with a text of another run. A flow
    /// inside it starts with a text of its own, which changes nothing here.
    pub(crate) fn begin(&self, question: Option<&str>) {
        use sha2::{Digest, Sha256};
        let digest = question.map(|text| Sha256::digest(text).into());
        let _ = self.question.set(digest);
    }

    /// Whether `text` is what the person asked, word for word.
    pub(crate) fn asked(&self, text: &str) -> bool {
        use sha2::{Digest, Sha256};
        self.question.get().copied().flatten() == Some(Sha256::digest(text).into())
    }

    /// Recorded once, by the first run that creates a row: a child run that
    /// shares the handle must not replace its parent's id.
    pub(crate) fn publish(&self, id: i64) {
        let _ = self.execution_id.compare_exchange(
            0,
            id,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        );
    }

    /// The row id, `0` while none was created.
    pub fn execution_id(&self) -> i64 {
        self.execution_id.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Pełny zestaw zależności dostępny adapterom podczas execute(). Wszystkie pola
/// to Arc<dyn Trait> z dispatchers/ - zero ServiceManager, zero god-objectu.
///
/// `Clone` jest tani - każde pole to `Arc`/`Option`/`Copy`. Klonowanie jest
/// wymagane przez `SubflowRunner` (§3.5): blok `subflow`/`loop`/`map` wykonuje
/// flow-ciało na KLONIE kontekstu rodzica ze świeżym `execution_id` i świeżym
/// `usage_sink`, zachowując współdzielone dispatchery i guard rekurencji.
#[derive(Clone)]
pub struct ExecutionContext {
    pub(crate) passages: crate::compliance::governance::passages::Passages,
    /// What the content on this branch was anonymized for; see
    /// [`crate::flow_engine::node_adapters::data_protection::Release`].
    pub(crate) releases: crate::flow_engine::node_adapters::data_protection::Releases,
    pub(crate) evidence: Option<(crate::db::DbPool,String)>,
    pub request_id: String,
    pub execution_id: i64,
    /// The flow this run goes through, set when the run starts; empty for a graph
    /// with no row in `flows`. What a block does for the flow is told with it.
    pub flow_id: String,
    /// Shared with whoever bounds the run from outside; see [`RunSettle`].
    pub settle: Arc<RunSettle>,
    /// §3.5 - id of the run that spawned this one, recorded as
    /// `flow_executions.parent_execution_id` so the execution tree (parent →
    /// subflow / loop body / map element) is reconstructable. `SubflowRunner`
    /// sets it for real nested runs; top-level and light-mode runs leave it
    /// `None`. Kept separate from `execution_id` (the child's OWN id, assigned
    /// by `execute_blocking`) so the two never collide.
    pub parent_execution_id: Option<i64>,
    /// §3.5 blocks 1/2 - light run mode for `loop` iterations and `map`
    /// elements: `execute_blocking` neither creates nor persists a
    /// `flow_executions` row, so a 25-iteration agent loop (or a 50-element map)
    /// never spams the audit table. The iteration accounting lives in the agent
    /// run log and the parent's single `TraceStep` instead. `subflow`/`agent`
    /// leave this false - they DO get their own audit row.
    pub light: bool,
    pub session_id: Option<String>,
    pub user_id: Option<String>,
    pub user_role: Option<String>,
    /// RAG E1.0 - tożsamość addona-callera (== instance_id; `install_instance`
    /// przepisuje `[addon].id` na instancję, więc to klucz izolacji per-instancja).
    /// `Some` gdy flow został wyzwolony przez addon JAKO MODEL (przez
    /// `service_request`→executor→`FlowDispatcher`). `None` dla wywołań
    /// nie-addonowych (routing /v1 user, kamera, agent) - węzeł retrievalu odmawia
    /// zapisu bez tożsamości zamiast trafiać w cudzą przestrzeń.
    pub addon_id: Option<String>,
    /// RAG E1.0 - organizacja-właściciel wywołania. `None` => domyślny tenant
    /// (`DEFAULT_ORG_ID`) rozwiązywany przy użyciu w węźle. Razem z `addon_id`
    /// składa się na `(org, addon_instance, namespace)` izolacji wektorowej.
    pub org_id: Option<String>,
    pub deadline: Option<Instant>,
    /// §3.13 - accumulated human-wait time (millis) that the deadline check adds
    /// back to `deadline`, so time a run spends parked in `waiting_user` (an
    /// `ask_user` question / permission grant) does NOT consume `agent.timeout_secs`.
    /// Shared (`Arc`) so a clone of the context - a `loop`/`map`/`subflow` body -
    /// extends the SAME deadline its parent enforces. An `ask_user` block / the
    /// permission path bumps it by the millis it waited on the human; the
    /// executor adds it to `deadline` between nodes.
    pub deadline_extension_ms: Arc<std::sync::atomic::AtomicU64>,
    pub cancel_token: CancellationToken,
    /// The person who lets the blocks of this run go one by one. The executor
    /// takes it out before the first block, so nothing a block starts has it.
    pub trial: Option<Arc<crate::flow_engine::step_trial::StepTrial>>,

    /// §3.5 / §3.10 - guard rekurencji sub-flow, trzymany TU (nie w
    /// `envelope.meta`), bo meta jest zapisywalne przez każdy node, w tym blok
    /// addonu WASM deserializujący cały envelope z odpowiedzi gościa
    /// (`addon.rs:173`) - guard w meta dałby się wyzerować i otworzyć
    /// nieograniczoną rekurencję. `subflow_depth` to liczba zagnieżdżeń
    /// sub-flow nad bieżącym wykonaniem (0 = top-level).
    pub subflow_depth: u8,
    /// §3.5 - zbiór flow_id'ów na ścieżce stosu sub-flow (do detekcji cyklu:
    /// flow A → subflow B → subflow A jest błędem). `Arc` żeby klon kontekstu
    /// dzielił tę samą listę bez kopiowania; `SubflowRunner` rozszerza ją o
    /// flow dziecka przed zejściem w głąb.
    pub subflow_visited: Arc<Vec<String>>,
    /// True under an `agent` block: the nested agent runs under its caller's
    /// request id (and run row), so the id alone cannot tell the step's own
    /// model from the model of an agent the harness delegated to. Held HERE for
    /// the reason `subflow_depth` is; clones of the context (every body below
    /// the block) inherit it, and nothing resets it.
    pub nested_agent: bool,
    /// This run answers a question of a model, in which markers stand for data
    /// (see [`Excerpts::sealed`]). Clones of the context inherit it.
    ///
    /// [`Excerpts::sealed`]: crate::compliance::governance::excerpts::Excerpts::sealed
    pub(crate) asked_by_model: bool,
    /// See `CallProvenance::exact_model`; copied from the run's meta.
    pub exact_model: bool,

    /// Seed envelope dostarczony przez routing (request_id, model, payload,
    /// initial messages). Plan v4.2 D2: używa go TYLKO trigger.execute().
    /// Inne adaptery czytają inputs[0]; streaming LLM czyta envelope po
    /// wszystkich pre-LLM nodach, NIE initial.
    pub initial_envelope: Arc<FlowEnvelope>,

    pub clock: Arc<dyn Clock>,
    pub blobs: Arc<dyn BlobStore>,

    /// RAG E1.0 - rejestr przestrzeni wektorowych `(org, addon_instance, namespace)`.
    /// `VectorNodeAdapter` uderza w niego z `ctx.addon_id`/`ctx.org_id`. Współdzielony
    /// proces-szeroki manager (`services::vector_namespace_manager`); testy wstrzykują
    /// `with_root(tempdir)`.
    pub vectors: Arc<crate::services::vector::NamespaceManager>,

    /// The knowledge source this run reads or writes (a project chat turn, a
    /// project ingest), minted by Core at the entry point after the access
    /// check. `None` for every other run; `addon_id` then names the only scope
    /// an addon run has.
    ///
    /// Held HERE, not in `envelope.meta`, for the same reason as
    /// `subflow_depth`: meta is writable by every node, a WASM addon block
    /// included, so a source named there could be redirected by model output.
    /// It decides which knowledge base is searched and where a new index file
    /// is created on disk.
    pub knowledge: Option<Arc<crate::services::knowledge::KnowledgeScope>>,

    /// Several knowledge sources this run reads at once, when an agent asked
    /// one question of more than one source; set instead of `knowledge`,
    /// never beside it, and held here for the same reason. Only the blocks
    /// that know how to read a set (vector search, the RAG context blocks,
    /// the knowledge tools) use it; every other storage block refuses the run
    /// through `storage_scope` rather than silently reading one source.
    pub knowledge_set: Option<Arc<crate::services::knowledge::KnowledgeSet>>,

    /// §2.5 - server-minted provenance of this run: where the request entered
    /// and who is behind it. Copied verbatim from `FlowRequestMeta` by
    /// `ContextFactory::make_context` and inherited by every sub-flow / loop /
    /// map / agent body (the child context is a clone of the parent).
    ///
    /// Held HERE, not in `envelope.meta`, for the same reason as
    /// `subflow_depth` and `knowledge` above: meta is writable by every node,
    /// including a WASM addon block that deserializes a whole envelope from the
    /// guest's answer, so an `origin`/`actor` stamp living there could be
    /// rewritten by model output. This is the value the event log records, so
    /// it must be underivable from anything the model can say.
    pub origin: FlowOrigin,
    pub actor_kind: ActorKind,
    /// user_id / API key uid / addon instance id / system component id.
    pub actor_id: Option<String>,
    /// The user behind an API key; `None` marks a service key.
    pub actor_user_id: Option<String>,
    /// Ties this run to the audit trail and to `compliance_ai_events`.
    pub correlation_id: Option<String>,

    pub llm: Arc<dyn LlmDispatcher>,
    pub embeddings: Arc<dyn EmbeddingsDispatcher>,
    /// RAG C2 - cross-encoder reranker (/v1/rerank, alias `rag-reranker`).
    /// Krok retrievalu między vector-search a LLM.
    pub reranker: Arc<dyn RerankDispatcher>,
    /// PARTIA 0 (flow-ingest RAG) - typed surface `Documents` (`/v1/infer`).
    /// Detektory struktury strony dla node-adapterów page_detect/table/ocr (PARTIA 2).
    pub documents: Arc<dyn DocumentsDispatcher>,
    pub stt: Arc<dyn SttDispatcher>,
    pub tts: Arc<dyn TtsDispatcher>,
    pub vision: Arc<dyn VisionDispatcher>,
    pub prompts: Arc<dyn PromptStore>,
    pub memory: Arc<dyn MemoryStore>,
    pub history: Arc<dyn ConversationHistoryStore>,
    pub audit: Arc<dyn AuditSink>,
    pub metrics: Arc<dyn MetricsSink>,
    pub pii_rules: Arc<dyn PiiRulesStore>,
    pub tts_cleaning: Arc<dyn TtsCleaningStore>,

    /// §3.11 C - ephemeral execution progress fan-out. The executor emits
    /// NodeStarted/NodeFinished here; later phases (loop/map/router/child)
    /// emit their own variants. `scope` for emission is `progress_scope`.
    /// Defaults to a no-op when no broker is wired (headless / tests).
    pub progress: Arc<dyn ProgressSink>,
    /// Broadcast key for `progress` emissions - session id, falling back to
    /// the request id so a scope always exists even without a session.
    pub progress_scope: String,

    pub usage_sink: Arc<UsageSink>,
}

/// Where a vector or graph block of this run keeps its data: the knowledge
/// source Core bound to the run, or the instance of the addon that called the
/// flow. These are the two legitimate owners of stored data, not a fallback
/// chain: a project run has no addon identity, an addon run has no source.
pub struct StorageScope<'a> {
    pub org_id: String,
    /// Key of the namespaces / collections in the registry.
    pub scope: String,
    /// Set for a knowledge source: its access decides whether a write may
    /// happen, and its data home is where a new index is created.
    pub knowledge: Option<&'a crate::services::knowledge::KnowledgeScope>,
}

impl StorageScope<'_> {
    /// Refuses a write through a knowledge source minted for reading. An addon
    /// instance writes its own tree, as it always did.
    pub fn require_write(&self, block: &str) -> Result<()> {
        match self.knowledge {
            Some(scope) => scope.require_write(block),
            None => Ok(()),
        }
    }

    /// Directory for a vector namespace that does not exist yet; `None` = the
    /// default addon tree.
    pub fn vectors_home(&self) -> Option<std::path::PathBuf> {
        self.knowledge.map(|scope| scope.vectors_dir())
    }
}

impl ExecutionContext {
    pub(crate) fn mark_shared_input(&self) {
        self.settle
            .shared_input
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn has_shared_input(&self) -> bool {
        self.settle
            .shared_input
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn protect_documents(&self) {
        self.settle.protect_documents();
    }

    pub(crate) fn has_private_documents(&self) -> bool {
        self.settle.has_private_documents()
    }

    /// The register of what Core quotes for the person of this run.
    pub(crate) fn excerpts(&self) -> crate::compliance::governance::excerpts::Excerpts {
        let excerpts = self.settle.lineage.lock().excerpts.clone();
        if self.asked_by_model {
            excerpts.sealed()
        } else {
            excerpts
        }
    }

    pub(crate) fn protect_knowledge(&self, scope: &crate::services::knowledge::KnowledgeScope) {
        if scope.kind() == crate::services::knowledge::KnowledgeKind::AddonSource
            || !scope.readers().is_empty()
        {
            self.settle.retain_documents(scope.documents());
        }
    }

    /// The flow of this run starts with `initial`. A question put by another run is no
    /// person's.
    pub(crate) fn begin(&self, initial: &FlowEnvelope) {
        let asked_by_run = self.settle.lineage.lock().run_id.is_some();
        let question = initial.payload.as_text().filter(|_| !asked_by_run);
        self.settle.begin(question);
    }

    pub(crate) fn protect_bound_documents(&self) {
        if let Some(scope) = &self.knowledge {
            self.protect_knowledge(scope);
        }
        if let Some(set) = &self.knowledge_set {
            for scope in set.sources() {
                self.protect_knowledge(scope);
            }
        }
    }

    /// The storage owner of this run, see [`StorageScope`]. Without either a
    /// block cannot know whose data it touches, so it refuses.
    pub fn storage_scope(&self, block: &str) -> Result<StorageScope<'_>> {
        // A run over several sources has no single store; a block that reads
        // one would answer from whichever came first, or from the calling
        // addon's tree, as if it were the whole set.
        if self.knowledge_set.is_some() {
            return Err(anyhow::anyhow!(
                "{block}: the run reads several knowledge sources at once and this block \
                 works on a single store"
            ));
        }
        if let Some(scope) = self.knowledge.as_deref() {
            if scope.kind() == crate::services::knowledge::KnowledgeKind::AddonSource
                && scope.addon_ingest().is_none()
            {
                return Err(anyhow::anyhow!(
                    "{block}: document reads require the reader filter"
                ));
            }
            if scope.addon_ingest().is_some() && block != "store" {
                return Err(anyhow::anyhow!(
                    "{block}: document ingest cannot address other storage"
                ));
            }
            return Ok(StorageScope {
                org_id: scope.org_id().to_string(),
                scope: scope.vector_scope().to_string(),
                knowledge: Some(scope),
            });
        }
        let addon = self.addon_id.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "{block}: the run has neither a knowledge source nor a calling addon, \
                 so there is no store to use"
            )
        })?;
        Ok(StorageScope {
            org_id: self
                .org_id
                .clone()
                .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string()),
            scope: addon.to_string(),
            knowledge: None,
        })
    }

    /// Effective deadline = the base deadline pushed back by the human-wait time
    /// accumulated in `deadline_extension_ms` (§3.13). The executor checks this
    /// between nodes instead of the bare `deadline`, so a run parked in
    /// `waiting_user` does not burn its `agent.timeout_secs`.
    pub fn effective_deadline(&self) -> Option<Instant> {
        let base = self.deadline?;
        let extra = self
            .deadline_extension_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        Some(base + std::time::Duration::from_millis(extra))
    }

    /// Records `waited` human-wait time so it is added back to the deadline. An
    /// `ask_user` block / the permission path calls this after a human reply
    /// (or timeout) so the time spent blocked on a person is not charged against
    /// the run's budget.
    pub fn extend_deadline(&self, waited: std::time::Duration) {
        self.deadline_extension_ms.fetch_add(
            waited.as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Reassembles the actor this run was stamped with, so a nested run started
    /// from inside the flow (a spawned sub-agent) inherits the caller verbatim
    /// instead of re-deriving one from node state.
    pub fn actor(&self) -> FlowActor {
        FlowActor::from_parts(
            self.actor_kind,
            self.actor_id.clone(),
            self.actor_user_id.clone(),
        )
    }

    /// Whose conversations this run may read and continue. Built from the
    /// identity the entry point authorized, never from the session id or
    /// `envelope.meta`, which the caller and the nodes can write.
    pub(crate) fn conversation_owner(&self) -> crate::db::models::ConversationOwner {
        crate::db::models::ConversationOwner::new(
            self.org_id.as_deref(),
            self.user_id.as_deref().or(self.actor_user_id.as_deref()),
            self.actor_kind,
            self.actor_id.as_deref(),
        )
    }

    /// The question of the chat this run answers in the conversation `session`.
    /// `None` for a run started on the way to that answer: it carries the question
    /// too, but `session` is then a conversation of its own.
    pub(crate) fn chat_turn(
        &self,
        session: &str,
    ) -> Option<crate::flow_engine::chat_turn::ChatTurn> {
        let turn = self.settle.lineage.lock().turn.clone()?;
        turn.asked_in(&self.conversation_owner(), session)
            .then_some(turn)
    }

    /// This run as the block that reads `inputs` sees it: with the passages and the
    /// releases its own branch carries.
    pub(super) fn on_branch(
        &self,
        inputs: &[crate::flow_engine::envelope::NodeInput],
    ) -> std::borrow::Cow<'_, Self> {
        // A block without inputs starts the run, so it reads what the run was given. The
        // releases replace those of the context: a nested run inherits a context, but what
        // its content was released for is known only from the content's own envelope.
        let releases: crate::flow_engine::node_adapters::data_protection::Releases =
            if inputs.is_empty() {
                self.initial_envelope.releases.clone()
            } else {
                inputs.iter().flat_map(|i| i.envelope.releases.iter().cloned()).collect()
            };
        if releases == self.releases
            && inputs.iter().all(|i| i.envelope.passages.is_subset(&self.passages))
        {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut branch = self.clone();
        branch.releases = releases;
        for input in inputs {
            branch.passages.extend(input.envelope.passages.iter().cloned());
        }
        std::borrow::Cow::Owned(branch)
    }

    /// This run's provenance as one value, for the capability DTOs that carry it
    /// down into a nested runtime dispatch. Reads the struct fields, never
    /// `envelope.meta` - a node that rewrote meta must not be able to change
    /// where its own calls are reported from.
    pub fn provenance(&self) -> CallProvenance {
        // A node adapter only ever runs inside a run, so what it dispatches is
        // nested in that run.
        let mut provenance = CallProvenance::new(self.origin, self.actor()).nested_in_run();
        provenance.exact_model = self.exact_model;
        provenance.private_documents = self.settle.document_input(self.org_id.as_deref());
        let mut lineage = self.settle.lineage.lock().clone();
        lineage.excerpts = self.excerpts();
        lineage.passages.extend(self.passages.iter().cloned());
        lineage.run_id.get_or_insert_with(|| self.request_id.clone());
        if lineage.session.is_none() {
            lineage.session = self.session_id.clone();
        }
        if lineage.run_id.as_deref() == Some(&self.request_id) {
            lineage.step_id = super::dispatchers::progress::StepInvocation::current();
        }
        provenance.lineage = Some(lineage);
        provenance.with_org(self.org_id.clone())
    }
}

/// Pojedynczy port - nazwa + typ danych. Adapter zwraca `Vec<PortSpec>` z
/// `input_ports()`/`output_ports()`. Owned String pozwala na dynamiczne porty
/// (addon block adapter buduje listę z manifest blocks.json) bez `'static`
/// constraintu na rdzeniowych adapterach.
#[derive(Debug, Clone)]
pub struct PortSpec {
    pub name: String,
    pub data_type: FlowDataType,
}

impl PortSpec {
    pub fn new(name: impl Into<String>, data_type: FlowDataType) -> Self {
        Self {
            name: name.into(),
            data_type,
        }
    }
}

/// A failure the author of the flow may handle: with a branch wired to `port`
/// the run goes on there with `envelope`, without one it ends with `failure`.
#[derive(Debug)]
pub struct PortFailure {
    pub port: &'static str,
    pub envelope: Box<FlowEnvelope>,
    pub failure: SafeFailure,
}

impl std::fmt::Display for PortFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.failure.fmt(f)
    }
}

impl std::error::Error for PortFailure {}

#[async_trait]
pub trait NodeAdapter: Send + Sync {
    fn node_type(&self) -> &str;

    /// Lista wspieranych input portów. Każdy z deklaracją typu (FlowDataType)
    /// dla walidacji R8 (edge type compatibility). Walidacja R3 sprawdza
    /// `edge.to_port` ∈ {p.name}.
    fn input_ports(&self) -> Vec<PortSpec>;

    /// Lista wspieranych output portów (analogicznie do `input_ports`).
    fn output_ports(&self) -> Vec<PortSpec>;

    /// Pojedyncza metoda execute - zgodnie z hard rule 8 z planu v4.1.
    /// Streaming jest cechą flow (executor decyduje), nie adaptera. LLM
    /// adapter ma osobną concrete metodę `prepare_request` w impl.
    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope>;

    /// Etap 2: typ danych przyjmowanych na danym input port. Default -
    /// derive z `input_ports()` (lookup po nazwie); jeśli port nie jest
    /// zadeklarowany zwraca `Any` (passthrough). Adapter z prostym mappingiem
    /// 1:1 może nie nadpisywać tej metody.
    fn input_port_type(&self, port: &str) -> FlowDataType {
        self.input_ports()
            .into_iter()
            .find(|p| p.name == port)
            .map(|p| p.data_type)
            .unwrap_or(FlowDataType::Any)
    }

    /// Etap 2: typ danych emitowanych na danym output port. Default -
    /// derive z `output_ports()` (analogicznie do `input_port_type`).
    fn output_port_type(&self, port: &str) -> FlowDataType {
        self.output_ports()
            .into_iter()
            .find(|p| p.name == port)
            .map(|p| p.data_type)
            .unwrap_or(FlowDataType::Any)
    }

    /// The type a port gives for this very node: a block whose settings change
    /// what it hands on (`combine`) answers from them.
    fn output_port_type_of(&self, _node: &FlowNode, port: &str) -> FlowDataType {
        self.output_port_type(port)
    }

    /// Etap 2: ArtifactKey deklaracje - klucze które adapter MOŻE wyprodukować
    /// w `envelope.artifacts`. Etap 2 używa to tylko jako dokumentacji i hint
    /// dla GUI; walidacja R9 (consumer ↔ producent typu artefaktu) zostaje na
    /// Etap 3.
    fn produced_artifacts(&self) -> &[(&'static str, FlowDataType)] {
        &[]
    }

    /// Etap 2: ArtifactKey deklaracje - klucze które adapter CZYTA z
    /// `envelope.artifacts` (przez node config `read_artifact = "key"` albo
    /// dedykowany input port w przyszłości). Etap 2 - same dokumentacja.
    fn consumed_artifact_types(&self) -> &[(&'static str, FlowDataType)] {
        &[]
    }

    /// Faza 4 §3.11 A - bramkowanie gałęzi (skip-semantyka). Po `execute`
    /// executor pyta adapter, które output porty są AKTYWNE dla tego konkretnego
    /// wyniku; następnik osiągalny WYŁĄCZNIE krawędziami z nieaktywnych portów
    /// dostaje status `Skipped` i nie wykonuje się.
    ///
    /// `None` (default) = wszystkie porty aktywne - zero zmian dla istniejących
    /// adapterów. Dodane jako metoda traitu z domyślną implementacją (NIE zmiana
    /// sygnatury `execute`), żeby równolegle rozwijane adaptery dalej się
    /// kompilowały bez dotykania ich kodu.
    ///
    /// `condition` nadpisuje to, zwracając dokładnie `{"true"}` albo `{"false"}`.
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        _result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        None
    }
}

/// Marker trait dla LLM adaptera - executor potrzebuje typed accessor żeby
/// wywołać `prepare_request` (concrete method spoza traita NodeAdapter).
/// Implementuje to konkretny `LlmNodeAdapter` w stage 1b dalej.
pub trait LlmAdapter: NodeAdapter {
    fn prepare_llm_request(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> super::dispatchers::LlmRequest;
}

/// Stage 3d Krok 2: streaming-aware adapter dla nodów które konsumują
/// upstream `EnvelopeDelta` stream i produkują downstream stream.
/// Używane do chain budowy w `executor::execute_streaming`:
/// `LLM → pii_filter (StreamingNodeAdapter) → tts_stream_bridge
/// (StreamingNodeAdapter) → output(stream)`.
///
/// Adapter implementujący ten trait MUSI też implementować `NodeAdapter`
/// (blocking ścieżka) - `register_streaming<T>` rejestruje go w obu slotach
/// rejestru.
#[async_trait]
pub trait StreamingNodeAdapter: NodeAdapter {
    /// Konsumuje upstream envelope stream, produkuje downstream envelope
    /// stream. `seed_envelope` to ostatni FlowEnvelope przed stream chain'em
    /// (zazwyczaj producer LLM blocking output) - pozwala adapterowi zasiać
    /// stan z payload + meta przed pierwszym chunkiem.
    async fn process_stream(
        &self,
        node: &FlowNode,
        upstream: futures::stream::BoxStream<
            'static,
            anyhow::Result<crate::flow_engine::envelope::EnvelopeDelta>,
        >,
        seed_envelope: std::sync::Arc<crate::flow_engine::envelope::FlowEnvelope>,
        ctx: &ExecutionContext,
    ) -> anyhow::Result<
        futures::stream::BoxStream<
            'static,
            anyhow::Result<crate::flow_engine::envelope::EnvelopeDelta>,
        >,
    >;

    /// Typ delty który adapter konsumuje (np. `Llm` dla pii_filter). R8
    /// chain compatibility: producer.stream_output_kind == consumer.stream_input_kind.
    fn stream_input_kind(&self) -> crate::flow_engine::envelope::EnvelopeDeltaKind;

    /// Typ delty który adapter emituje. `pii_filter` Llm→Llm; `tts_stream_bridge`
    /// Llm→Audio; future STT bridges Audio→Text.
    fn stream_output_kind(&self) -> crate::flow_engine::envelope::EnvelopeDeltaKind;
}

/// Faza 4 §3.11 B - uogólnienie producenta strumienia. Dziś tylko LLM potrafi
/// produkować `EnvelopeDelta` (executor zakładał slot `registry.llm()`); ten
/// trait pozwala KAŻDEMU node'owi być źródłem strumienia (harness loop /
/// subflow forward, addon stream block itp.). Producent = node z wychodzącą
/// krawędzią `from_port="stream"` który ma zarejestrowany `StreamProducerAdapter`.
///
/// Adapter implementujący ten trait MUSI też implementować `NodeAdapter`
/// (blocking ścieżka dla non-streaming flow); `register_stream_producer<T>`
/// rejestruje go w obu slotach. `LlmNodeAdapter` jest jednym z producentów -
/// jego impl owija dotychczasową ścieżkę `prepare_llm_request` +
/// `ctx.llm.stream_chat`, BEZ duplikacji budowania requestu.
#[async_trait]
pub trait StreamProducerAdapter: NodeAdapter {
    /// Buduje strumień `EnvelopeDelta` dla tego node'a. Wołane przez
    /// `execute_streaming` po wykonaniu wszystkich pre-producent nodów -
    /// `inputs` to rozwiązane wejścia producenta (zwykle jedno). Strumień
    /// jest `'static` (spawnowany do finalizera), więc adapter klonuje co
    /// potrzebne z `ctx` przed zwróceniem.
    async fn produce_stream(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<
        futures::stream::BoxStream<
            'static,
            anyhow::Result<crate::flow_engine::envelope::EnvelopeDelta>,
        >,
    >;
}

/// Resolver dla dynamicznych typów node - adaptery rejestrowane runtime po
/// instalacji addonu (np. block z `addon.{id}.{name}`). Zwraca `None` gdy nie
/// znajduje match'a; registry zwraca wynik z `dynamic_resolver` jeśli builtin
/// map nie zawiera node_type.
pub type DynamicAdapterResolver = Arc<dyn Fn(&str) -> Option<Arc<dyn NodeAdapter>> + Send + Sync>;

/// Registry z typed accessorem dla LLM (plan v4.1 - bez downcastu) + streaming
/// slot (Krok 2) + dynamic_resolver dla addon block adapterów. Adaptery
/// dual-trait (NodeAdapter + StreamingNodeAdapter) rejestrują się przez
/// `register_streaming` w obu slotach.
///
/// Lookup priority: builtin `adapters` > `dynamic_resolver` (jeśli ustawiony).
/// To pozwala core adapterowi wygrać z addonem deklarującym ten sam node_type
/// (np. addon malicious rejestrujący `llm` nie nadpisze prawdziwego).
pub struct AdapterRegistry {
    adapters: HashMap<String, Arc<dyn NodeAdapter>>,
    llm: Option<Arc<dyn LlmAdapter>>,
    streaming_adapters: HashMap<String, Arc<dyn StreamingNodeAdapter>>,
    /// §3.11 B - node_type → stream producer. Generalizuje stary slot
    /// `llm`-only: dowolny node_type może produkować `EnvelopeDelta`.
    /// `LlmNodeAdapter` rejestruje się tu obok `llm` slotu (jeden node, oba
    /// kontrakty).
    stream_producers: HashMap<String, Arc<dyn StreamProducerAdapter>>,
    /// Resolver dla node_type'ów nie znalezionych w `adapters`. Cache wynikow
    /// (jeden lookup = jedno wywolanie) wewnatrz resolver-impl, registry nie
    /// memoize'uje - co compile flow to nowe pytanie. RwLock bo `set` jest
    /// jednorazowe (po inicjalizacji `AddonManager`), reads tylko klonują
    /// Arc - kontencja zerowa w praktyce.
    dynamic_resolver: RwLock<Option<DynamicAdapterResolver>>,
}

impl AdapterRegistry {
    pub fn new() -> Self {
        Self {
            adapters: HashMap::new(),
            llm: None,
            streaming_adapters: HashMap::new(),
            stream_producers: HashMap::new(),
            dynamic_resolver: RwLock::new(None),
        }
    }

    /// Rejestracja adaptera. Duplicate node_type → ostatnia rejestracja wygrywa
    /// (executor i tak woła `get` po node_type - adapter rejestrowany dwa razy
    /// znaczy że ktoś źle skonfigurował bootstrap).
    pub fn register(&mut self, adapter: Arc<dyn NodeAdapter>) {
        let key = adapter.node_type().to_string();
        self.adapters.insert(key, adapter);
    }

    #[cfg(test)]
    pub(crate) fn node_types(&self) -> Vec<&str> {
        self.adapters.keys().map(String::as_str).collect()
    }

    /// Rejestracja LLM adaptera - equivalent `register` plus zapamiętanie
    /// typed referencji ORAZ rejestracja w slocie producentów strumienia
    /// (§3.11 B - LLM jest jednym z producentów). Wymaga osobnej metody bo
    /// `Arc<dyn LlmAdapter>` nie koerc'uje się do `Arc<dyn NodeAdapter>`
    /// automatycznie. Bound `StreamProducerAdapter` jest wymuszony - LLM
    /// MUSI umieć produkować strumień, a wpis w `stream_producers` zastępuje
    /// stary slot `llm`-only w detekcji producenta (cache/validation/executor).
    pub fn register_llm<A>(&mut self, adapter: Arc<A>)
    where
        A: LlmAdapter + StreamProducerAdapter + 'static,
    {
        let key = adapter.node_type().to_string();
        let typed: Arc<dyn LlmAdapter> = adapter.clone();
        let producer: Arc<dyn StreamProducerAdapter> = adapter.clone();
        let generic: Arc<dyn NodeAdapter> = adapter;
        self.adapters.insert(key.clone(), generic);
        self.stream_producers.insert(key, producer);
        self.llm = Some(typed);
    }

    /// §3.11 B - rejestracja non-LLM producenta strumienia (np. harness
    /// `loop`/`subflow` forward, addon stream block). Generic bound + osobna
    /// koercja per slot - trait-object upcasting nie wymagany.
    pub fn register_stream_producer<T>(&mut self, adapter: Arc<T>)
    where
        T: NodeAdapter + StreamProducerAdapter + 'static,
    {
        let key = adapter.node_type().to_string();
        let blocking: Arc<dyn NodeAdapter> = adapter.clone();
        let producer: Arc<dyn StreamProducerAdapter> = adapter;
        self.adapters.insert(key.clone(), blocking);
        self.stream_producers.insert(key, producer);
    }

    /// §3.11 B - accessor producenta strumienia per node_type. Executor i
    /// detekcja producenta (cache/validation) używają tego zamiast zakładać
    /// LLM. `None` = node nie potrafi produkować strumienia.
    pub fn stream_producer(&self, node_type: &str) -> Option<&Arc<dyn StreamProducerAdapter>> {
        self.stream_producers.get(node_type)
    }

    /// §3.11 B - czy dany node_type ma zarejestrowanego producenta strumienia.
    pub fn is_stream_producer(&self, node_type: &str) -> bool {
        self.stream_producers.contains_key(node_type)
    }

    /// Ustawia dynamic resolver dla node_type'ów nie zarejestrowanych jako
    /// builtin. Może być wołane z innego wątku po inicjalizacji rejestru.
    /// Nadpisuje poprzedni resolver.
    pub fn set_dynamic_resolver(&self, resolver: DynamicAdapterResolver) {
        *self.dynamic_resolver.write() = Some(resolver);
    }

    /// Zwraca adapter dla podanego node_type. Najpierw szuka w builtin map,
    /// fallback przez `dynamic_resolver` (jeśli skonfigurowany). Wynik
    /// resolvera jest klonem `Arc` - nie cache'ujemy w registry, bo addon
    /// może w międzyczasie zostać odinstalowany.
    pub fn get(&self, node_type: &str) -> Option<Arc<dyn NodeAdapter>> {
        if let Some(a) = self.adapters.get(node_type) {
            return Some(a.clone());
        }
        let resolver = self.dynamic_resolver.read().clone();
        resolver.and_then(|r| r(node_type))
    }

    pub fn has(&self, node_type: &str) -> bool {
        if self.adapters.contains_key(node_type) {
            return true;
        }
        let resolver = self.dynamic_resolver.read().clone();
        resolver.map(|r| r(node_type).is_some()).unwrap_or(false)
    }

    pub fn llm(&self) -> Option<&Arc<dyn LlmAdapter>> {
        self.llm.as_ref()
    }

    /// Zwraca tylko statycznie zarejestrowane node_type'y. Dynamiczne addon
    /// block typy nie są tu wymienione, bo resolver nie wie a priori jakie
    /// typy potrafi obsłużyć - to znana niedokładność (acceptable: GUI list
    /// addon blocks z `AddonFlowRegistry`, builtin types z tego API).
    pub fn registered_types(&self) -> Vec<&str> {
        self.adapters.keys().map(|s| s.as_str()).collect()
    }

    /// Stage 3d Krok 2: rejestracja adaptera implementującego `NodeAdapter` +
    /// `StreamingNodeAdapter`. Generic bound + osobna koercja per slot -
    /// trait-object upcasting nie wymagany.
    pub fn register_streaming<T>(&mut self, adapter: Arc<T>)
    where
        T: NodeAdapter + StreamingNodeAdapter + 'static,
    {
        let key = adapter.node_type().to_string();
        let blocking: Arc<dyn NodeAdapter> = adapter.clone();
        let streaming: Arc<dyn StreamingNodeAdapter> = adapter;
        self.adapters.insert(key.clone(), blocking);
        self.streaming_adapters.insert(key, streaming);
    }

    /// Streaming-aware accessor - zwraca `Some` gdy node_type ma rejestrację
    /// `StreamingNodeAdapter`. Executor stream chain woła to żeby zbudować
    /// fold pipeline; brak rejestracji oznacza że node nie obsługuje stream.
    pub fn streaming_adapter(&self, node_type: &str) -> Option<&Arc<dyn StreamingNodeAdapter>> {
        self.streaming_adapters.get(node_type)
    }
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    //! Stub dispatcherów + builder ExecutionContext dla testów adapterów.
    //! Każdy stub panickuje na call - testy które używają konkretnej
    //! capability nadpisują pole na własny mock.

    use super::*;
    use crate::flow_engine::blob_store::{BlobStore, InMemoryBlobStore};
    use crate::flow_engine::dispatchers::audit::AuditEvent;
    use crate::flow_engine::dispatchers::clock::SystemClock;
    use crate::flow_engine::dispatchers::embeddings::{EmbeddingsRequest, EmbeddingsResponse};
    use crate::flow_engine::dispatchers::llm::{LlmRequest, LlmResponse};
    use crate::flow_engine::dispatchers::memory::{
        MemoryQuery, MemoryRecall, MemoryRecord, MemoryStoreReceipt,
    };
    use crate::flow_engine::dispatchers::metrics::NoopMetrics;
    use crate::flow_engine::dispatchers::pii_rules::PiiRule;
    use crate::flow_engine::dispatchers::progress::NoopProgress;
    use crate::flow_engine::dispatchers::rerank::{RerankRequest, RerankResponse, RerankResult};
    use crate::flow_engine::dispatchers::stt::{SttRequest, SttResponse};
    use crate::flow_engine::dispatchers::tts::{TtsRequest, TtsResponse};
    use crate::flow_engine::envelope::{ChatMessage, FlowEnvelope, LlmStreamChunk};
    use anyhow::Result;
    use async_trait::async_trait;
    use futures::stream::BoxStream;

    pub struct StubLlm;
    #[async_trait]
    impl LlmDispatcher for StubLlm {
        async fn execute_chat(&self, _req: LlmRequest) -> Result<LlmResponse> {
            panic!("stub LlmDispatcher: execute_chat called");
        }
        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            panic!("stub LlmDispatcher: stream_chat called");
        }
    }

    /// A model of a known window that answers every chat call with `reply`
    /// and keeps the requests, for blocks whose budgets follow the window.
    pub struct WindowLlm {
        pub window: Option<u32>,
        pub reply: String,
        pub requests: Mutex<Vec<LlmRequest>>,
    }

    impl WindowLlm {
        pub fn new(window: Option<u32>, reply: &str) -> Arc<Self> {
            Arc::new(Self {
                window,
                reply: reply.to_string(),
                requests: Mutex::new(Vec::new()),
            })
        }

        pub fn calls(&self) -> usize {
            self.requests.lock().unwrap().len()
        }
    }

    #[async_trait]
    impl LlmDispatcher for WindowLlm {
        async fn execute_chat(&self, req: LlmRequest) -> Result<LlmResponse> {
            self.requests.lock().unwrap().push(req);
            Ok(LlmResponse {
                content: self.reply.clone(),
                reasoning_content: None,
                usage: Default::default(),
                finish_reason: crate::flow_engine::envelope::FinishReason::Stop,
                tool_calls: Vec::new(),
                audio: None,
                model: None,
                tools_unavailable: false,
            })
        }
        async fn stream_chat(
            &self,
            _req: LlmRequest,
        ) -> Result<BoxStream<'static, Result<LlmStreamChunk>>> {
            panic!("WindowLlm: stream_chat called");
        }
        async fn context_tokens(&self, _model: &str) -> Option<u32> {
            self.window
        }
    }

    pub struct StubEmbeddings;
    #[async_trait]
    impl EmbeddingsDispatcher for StubEmbeddings {
        async fn embed(&self, _req: EmbeddingsRequest) -> Result<EmbeddingsResponse> {
            panic!("stub EmbeddingsDispatcher: embed called");
        }
    }

    /// Deterministyczny stub rerankera: score = pozycja od końca (pierwszy
    /// dokument dostaje najwyższy score), wynik posortowany malejąco, ucięty
    /// do `top_n`. NIE panickuje - inne węzły z `stub_ctx` mają działać.
    pub struct StubReranker;
    #[async_trait]
    impl RerankDispatcher for StubReranker {
        async fn rerank(&self, req: RerankRequest) -> Result<RerankResponse> {
            let n = req.documents.len();
            let mut results: Vec<RerankResult> = (0..n)
                .map(|i| RerankResult {
                    index: i,
                    score: (n - i) as f32,
                })
                .collect();
            results.sort_by(|a, b| b.score.total_cmp(&a.score));
            if let Some(top) = req.top_n {
                results.truncate(top as usize);
            }
            Ok(RerankResponse {
                results,
                usage: crate::flow_engine::envelope::TokenUsage::default(),
            })
        }
    }

    /// Stub typed-surface Documents: zwraca pusty `regions` - inne węzły z
    /// `stub_ctx` mają działać (nie panickuje). Realna detekcja idzie przez
    /// `DocumentsDispatcherImpl` wpięty w Router::new.
    pub struct StubDocuments;
    #[async_trait]
    impl DocumentsDispatcher for StubDocuments {
        async fn infer(
            &self,
            _model: &str,
            _image: &[u8],
            _mime: &str,
            _task: &str,
            _provenance: CallProvenance,
        ) -> Result<tentaflow_protocol::DocumentInferResult> {
            Ok(tentaflow_protocol::DocumentInferResult {
                regions: Vec::new(),
            })
        }
        async fn parse(
            &self,
            _model: &str,
            _image: &[u8],
            _mime: &str,
            _provenance: CallProvenance,
        ) -> Result<String> {
            Ok(String::new())
        }
    }

    pub struct StubStt;
    #[async_trait]
    impl SttDispatcher for StubStt {
        async fn transcribe(&self, _req: SttRequest) -> Result<SttResponse> {
            panic!("stub SttDispatcher: transcribe called");
        }
    }

    pub struct StubTts;
    #[async_trait]
    impl TtsDispatcher for StubTts {
        async fn synthesize(&self, _req: TtsRequest) -> Result<TtsResponse> {
            panic!("stub TtsDispatcher: synthesize called");
        }
        async fn stream_synthesize(
            &self,
            _req: TtsRequest,
        ) -> Result<
            futures::stream::BoxStream<
                'static,
                Result<crate::flow_engine::dispatchers::TtsStreamChunk>,
            >,
        > {
            Ok(Box::pin(futures::stream::empty()))
        }
    }

    pub struct StubPrompts;
    #[async_trait]
    impl PromptStore for StubPrompts {
        async fn get_prompt(&self, _reference: &str, _version: Option<&str>) -> Result<Option<String>> {
            panic!("stub PromptStore: get_prompt called");
        }
    }

    pub struct StubMemory;
    #[async_trait]
    impl MemoryStore for StubMemory {
        async fn recall(&self, _q: MemoryQuery) -> Result<MemoryRecall> {
            panic!("stub MemoryStore: recall called");
        }
        async fn store(&self, _r: MemoryRecord) -> Result<MemoryStoreReceipt> {
            panic!("stub MemoryStore: store called");
        }
    }

    pub struct StubHistory;
    #[async_trait]
    impl ConversationHistoryStore for StubHistory {
        async fn recent(
            &self,
            _s: &str,
            _n: u32,
            _ctx: &ExecutionContext,
        ) -> Result<Vec<ChatMessage>> {
            panic!("stub ConversationHistoryStore: recent called");
        }
        async fn count(&self, _s: &str, _ctx: &ExecutionContext) -> Result<u64> {
            panic!("stub ConversationHistoryStore: count called");
        }
        async fn conversation(
            &self,
            _s: &str,
            _n: u32,
            _ctx: &ExecutionContext,
        ) -> Result<Vec<crate::flow_engine::dispatchers::StoredMessage>> {
            panic!("stub ConversationHistoryStore: conversation called");
        }
        async fn append_batch(
            &self,
            _s: &str,
            _m: &[ChatMessage],
            _ctx: &ExecutionContext,
        ) -> Result<()> {
            panic!("stub ConversationHistoryStore: append_batch called");
        }
    }

    pub struct StubAudit;
    #[async_trait]
    impl AuditSink for StubAudit {
        async fn record(&self, _e: AuditEvent) -> Result<()> {
            panic!("stub AuditSink: record called");
        }
    }

    pub struct StubPiiRules;
    #[async_trait]
    impl PiiRulesStore for StubPiiRules {
        async fn active_rules(&self) -> Result<Vec<PiiRule>> {
            // Default empty - testy które potrzebują reguł nadpisują pole.
            Ok(Vec::new())
        }
    }

    pub struct StubTtsCleaning;
    #[async_trait]
    impl TtsCleaningStore for StubTtsCleaning {
        async fn clean(&self, text: &str, _language: Option<&str>) -> Result<String> {
            // Default identity - testy które potrzebują cleaningu nadpisują pole.
            Ok(text.to_string())
        }
    }

    /// Stub `NamespaceManager` na izolowanym tempdirze (root pod `TMPDIR`, więc
    /// nie dotyka `~/.tentaflow` ani sieciowego dysku). DB in-memory z pełnymi
    /// migracjami (tabela `addon_vector_namespaces`). Każde wywołanie daje świeży
    /// katalog (unikalny suffix), więc testy nie współdzielą stanu. Katalog NIE
    /// jest sprzątany - to ephemeralny tmpfs/scratch w testach.
    pub fn stub_vectors() -> Arc<crate::services::vector::NamespaceManager> {
        use rusqlite::Connection;
        let conn = Connection::open_in_memory().expect("in-memory db");
        crate::db::migrations::run(&conn).expect("run migrations");
        let pool = Arc::new(crate::db::Db::from_connection(conn));
        let root =
            std::env::temp_dir().join(format!("tf-vec-stub-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).expect("create stub vectors root");
        Arc::new(crate::services::vector::NamespaceManager::with_root(
            pool, root,
        ))
    }

    pub fn stub_ctx() -> ExecutionContext {
        ExecutionContext {
            passages: Default::default(),
            releases: Default::default(),
            evidence: None,
            request_id: "test".into(),
            execution_id: 0,
            flow_id: String::new(),
            settle: Arc::default(),
            parent_execution_id: None,
            light: false,
            session_id: None,
            user_id: None,
            user_role: None,
            addon_id: None,
            knowledge: None,
            knowledge_set: None,
            org_id: None,
            // Test contexts run as the system with no entry point behind them.
            origin: FlowOrigin::System,
            actor_kind: ActorKind::System,
            actor_id: None,
            actor_user_id: None,
            correlation_id: None,
            deadline: None,
            deadline_extension_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            cancel_token: CancellationToken::new(),
            trial: None,
            subflow_depth: 0,
            subflow_visited: Arc::new(Vec::new()),
            nested_agent: false,
            asked_by_model: false,
            exact_model: false,
            initial_envelope: Arc::new(FlowEnvelope::empty()),
            clock: Arc::new(SystemClock),
            blobs: Arc::new(InMemoryBlobStore::new()) as Arc<dyn BlobStore>,
            vectors: stub_vectors(),
            llm: Arc::new(StubLlm),
            embeddings: Arc::new(StubEmbeddings),
            reranker: Arc::new(StubReranker),
            documents: Arc::new(StubDocuments),
            stt: Arc::new(StubStt),
            tts: Arc::new(StubTts),
            // Pusty slot executora - stub context testów idzie ścieżką fallback
            // (bezpośrednie singletony) w VisionDispatcherImpl.
            vision: Arc::new(
                crate::flow_engine::dispatchers_impl::VisionDispatcherImpl::new(Arc::new(
                    parking_lot::RwLock::new(None),
                )),
            ),
            prompts: Arc::new(StubPrompts),
            memory: Arc::new(StubMemory),
            history: Arc::new(StubHistory),
            audit: Arc::new(StubAudit),
            metrics: Arc::new(NoopMetrics),
            pii_rules: Arc::new(StubPiiRules),
            tts_cleaning: Arc::new(StubTtsCleaning),
            progress: Arc::new(NoopProgress),
            progress_scope: "test".into(),
            usage_sink: Arc::new(UsageSink::new()),
        }
    }

    /// Builder ułatwiający test który potrzebuje custom initial envelope -
    /// np. trigger.execute() musi widzieć określony payload/messages.
    pub fn stub_ctx_with_initial(initial: FlowEnvelope) -> ExecutionContext {
        let mut ctx = stub_ctx();
        ctx.initial_envelope = Arc::new(initial);
        ctx
    }

    /// Capturing `ProgressSink` - records every (scope, event) for assertions.
    /// Used by executor / dispatcher tests to prove NodeStarted/NodeFinished
    /// emission (§3.11 C).
    #[derive(Default)]
    pub struct CapturingProgress {
        events: Mutex<Vec<(String, super::super::dispatchers::ProgressEvent)>>,
        keeps_io: bool,
    }

    impl CapturingProgress {
        pub fn new() -> Self {
            Self::default()
        }

        /// A sink that also asks for step content, like the event log does,
        /// so the engine builds the `NodeIo` events a test wants to read.
        pub fn keeping_io() -> Self {
            Self {
                keeps_io: true,
                ..Self::default()
            }
        }

        /// The output of every `NodeIo` reported for `node_id`, in order.
        pub fn outputs_of(&self, node_id: &str) -> Vec<String> {
            self.events()
                .into_iter()
                .filter_map(|(_, event)| match event {
                    super::super::dispatchers::ProgressEvent::NodeIo {
                        node_id: id,
                        output: Some(output),
                        ..
                    } if id == node_id => Some(output),
                    _ => None,
                })
                .collect()
        }

        /// Snapshot of all captured events in emission order.
        pub fn events(&self) -> Vec<(String, super::super::dispatchers::ProgressEvent)> {
            self.events.lock().map(|g| g.clone()).unwrap_or_default()
        }
    }

    impl super::super::dispatchers::ProgressSink for CapturingProgress {
        fn emit(&self, scope: &str, event: super::super::dispatchers::ProgressEvent) {
            if let Ok(mut g) = self.events.lock() {
                g.push((scope.to_string(), event));
            }
        }

        fn wants_io(&self) -> bool {
            self.keeps_io
        }
    }

    /// Minimalny non-LLM `StreamProducerAdapter` dla testów (§3.11 B). Emituje
    /// stały dwuchunkowy strumień `EnvelopeDelta::Llm` (text + terminal), żeby
    /// dowieść że executor streamuje z dowolnego zarejestrowanego producenta,
    /// nie tylko ze slotu LLM.
    pub struct TestStreamProducer {
        node_type: String,
    }

    impl TestStreamProducer {
        pub fn new(node_type: impl Into<String>) -> Self {
            Self {
                node_type: node_type.into(),
            }
        }
    }

    #[async_trait]
    impl NodeAdapter for TestStreamProducer {
        fn node_type(&self) -> &str {
            &self.node_type
        }
        fn input_ports(&self) -> Vec<PortSpec> {
            vec![PortSpec::new(
                "in",
                crate::flow_engine::types::FlowDataType::Text,
            )]
        }
        fn output_ports(&self) -> Vec<PortSpec> {
            vec![
                PortSpec::new("stream", crate::flow_engine::types::FlowDataType::Text),
                PortSpec::new("full", crate::flow_engine::types::FlowDataType::Text),
            ]
        }
        async fn execute(
            &self,
            _node: &FlowNode,
            inputs: &[NodeInput],
            _ctx: &ExecutionContext,
        ) -> Result<FlowEnvelope> {
            let mut out = inputs
                .first()
                .map(|i| (*i.envelope).clone())
                .unwrap_or_else(FlowEnvelope::empty);
            out.payload = crate::flow_engine::envelope::FlowValue::Text("test-produced".into());
            Ok(out)
        }
    }

    #[async_trait]
    impl StreamProducerAdapter for TestStreamProducer {
        async fn produce_stream(
            &self,
            _node: &FlowNode,
            _inputs: &[NodeInput],
            _ctx: &ExecutionContext,
        ) -> Result<BoxStream<'static, Result<crate::flow_engine::envelope::EnvelopeDelta>>>
        {
            use crate::flow_engine::envelope::{EnvelopeDelta, FinishReason};
            use futures::StreamExt;
            let first = LlmStreamChunk {
                text_delta: "hello from test producer".into(),
                ..Default::default()
            };
            let last = LlmStreamChunk {
                finish_reason: Some(FinishReason::Stop),
                ..Default::default()
            };
            let items = vec![Ok(EnvelopeDelta::Llm(first)), Ok(EnvelopeDelta::Llm(last))];
            Ok(futures::stream::iter(items).boxed())
        }
    }
}
