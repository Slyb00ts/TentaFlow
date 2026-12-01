// =============================================================================
// Plik: flow_engine/dispatcher.rs
// Opis: FlowDispatcher - brama wejściowa flow engine. Bootstrap'uje
//       AdapterRegistry (13 node adapters) + ContextFactory (10 dispatcher
//       impls + blob store + clock + metrics). Eksponuje try_dispatch /
//       dispatch_by_flow_id / try_dispatch_streaming dla callerów (routing,
//       services::runtime::executor).
// =============================================================================

use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use tokio::time::{timeout, Duration};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::auth::acl;
use crate::auth::actor::ActorKind;
use crate::db::{repository, DbPool};
use crate::flow_engine::blob_store::BlobStore;
use crate::flow_engine::cache::{CachedFlow, CompiledFlow, FlowCache};
use crate::flow_engine::dispatchers::clock::SystemClock;
use crate::flow_engine::dispatchers::{
    AuditSink, Clock, ConversationHistoryStore, DocumentsDispatcher, EmbeddingsDispatcher,
    LlmDispatcher, MemoryStore, MetricsSink, NoopMetrics, NoopProgress, PiiRulesStore,
    ProgressSink, PromptStore, RerankDispatcher, SttDispatcher, TtsCleaningStore, TtsDispatcher,
    VisionDispatcher,
};
use crate::flow_engine::dispatchers_impl::{
    AuditSinkImpl, ConversationHistoryImpl, DocumentsDispatcherImpl, EmbeddingsDispatcherImpl,
    LlmDispatcherImpl, MemoryStoreImpl, ModelRuntimeSlot, PiiRulesStoreImpl, PromptsImpl,
    RerankDispatcherImpl, ServiceManagerQuicFinder, SttDispatcherImpl, TtsCleaningStoreImpl,
    TtsDispatcherImpl, VisionDispatcherImpl,
};
use crate::flow_engine::envelope::{
    AudioStreamChunk, EnvelopeDelta, FlowEnvelope, FlowExecutionOutcome, FlowValue, LlmStreamChunk,
};
use crate::flow_engine::executor::{
    execute_blocking, execute_direct_blocking, execute_direct_streaming, execute_streaming,
    StreamingExecution,
};
use crate::flow_engine::node_adapter::{AdapterRegistry, ExecutionContext, NodeAdapter, UsageSink};
use crate::flow_engine::node_adapters::{
    AgentContextNodeAdapter, AgentNodeAdapter, AgentRouterNodeAdapter, AskUserNodeAdapter,
    AwaitSubagentsNodeAdapter, CameraAlertNodeAdapter, CameraVerdictNodeAdapter, ChunkNodeAdapter,
    CombineNodeAdapter, CompactContextNodeAdapter, ConditionNodeAdapter,
    ConversationHistoryNodeAdapter, CriticGateNodeAdapter, DelegateCliNodeAdapter,
    DocumentMergeNodeAdapter, DocumentParseNodeAdapter, DocumentRouterNodeAdapter,
    EmbedChunksNodeAdapter, EmbeddingsNodeAdapter, ExcelExtractNodeAdapter, ExecCommandNodeAdapter,
    GraphConflictsNodeAdapter, GraphExtractNodeAdapter, GraphFactVectorsNodeAdapter, GraphicElementsNodeAdapter, IntervalNodeAdapter, LlmNodeAdapter,
    LoopNodeAdapter, MapNodeAdapter, MemoryNodeAdapter, OcrNodeAdapter, OcrPagesNodeAdapter,
    OnSubagentCompleteNodeAdapter, OutputNodeAdapter, PageDetectNodeAdapter,
    PageDetectPagesNodeAdapter, PatchReviewNodeAdapter, PdfRasterizeNodeAdapter,
    PersistTurnNodeAdapter, PiiFilterNodeAdapter, PlatformSwitchNodeAdapter,
    PptxExtractNodeAdapter, ProjectKnowledgeNodeAdapter, RagAccumulateNodeAdapter,
    RagAnswerCheckNodeAdapter, RagAnswerVerdictNodeAdapter, RagFinalizeNodeAdapter, RagPlanNodeAdapter, RagGraphFactsNodeAdapter, RagGraphSeedNodeAdapter, RagJudgeNodeAdapter,
    RagOverviewNodeAdapter, RagQuerySeedNodeAdapter, RerankerNodeAdapter, SessionContextNodeAdapter, SpawnNodeAdapter,
    SpeakerContextNodeAdapter, StoreNodeAdapter, SttNodeAdapter, SubagentStatusNodeAdapter,
    SubflowNodeAdapter, TableStructureNodeAdapter, TaskGateNodeAdapter, TextExtractNodeAdapter,
    ToolExecNodeAdapter, TriggerNodeAdapter, TtsCleanNodeAdapter, TtsNodeAdapter,
    VectorNodeAdapter, VisionClassifyNodeAdapter, VisionNodeAdapter, VisionOcrNodeAdapter,
    VisionParseNodeAdapter, VisionParsePagesNodeAdapter, WordExtractNodeAdapter,
    WorkspaceContextNodeAdapter,
};
use crate::flow_engine::progress_broker::RunDescriptor;
use crate::flow_engine::resolver;
use crate::flow_engine::sla_admission::{Bounded, SlaAdmission};
use crate::flow_engine::subflow_runner::{SubflowRunner, SubflowRunnerSlot};
use crate::flow_engine::types::{FlowDefinition, FlowNode};
use crate::flow_engine::validation::{self, FlowValidationError};
use crate::processes::blocks::BlockAccessError;
use crate::services::runtime::quic_handle::ServiceManager;
use crate::sla::{AdmitOrigin, RefusalReason, SlaRefusal, SlaRegistry};

/// Globalny cap na CAŁY flow to już TYLKO backstop anty-zawieszeniowy (nie
/// limit „budżetu czasu"): per-node 600 s + `max_iterations` ograniczają normalne
/// multi-hop/extraction flow, więc 1 h nigdy nie ucina poprawnego wykonania, a
/// jedynie łapie faktycznie zawieszony / nieskończony flow.
const FLOW_BACKSTOP_SECS: u64 = 3600;

/// The backstop of one flow: never shorter than the wall clocks of its blocks
/// that run longer than the default, added up. A flat 1 h cap failed long
/// documents mid-extraction against a remote model while every block was
/// still inside its own limit.
fn flow_backstop(definition: &FlowDefinition) -> Duration {
    let floor = Duration::from_secs(crate::flow_engine::executor::NODE_TIMEOUT_SECS);
    let declared: Duration = definition
        .nodes
        .iter()
        .map(crate::flow_engine::executor::node_timeout)
        .filter(|budget| *budget > floor)
        .sum();
    declared.max(Duration::from_secs(FLOW_BACKSTOP_SECS))
}

/// Stage 3d-0b-final: typed dispatch error żeby routing layer mógł
/// mapować na precyzyjne HTTP status codes:
/// - `Denied` → 404 model_not_found (plan v1.5: nie ujawniamy istnienia
///   modelu klientom bez ACL).
/// - `CompileFailed` → 500 z msg ("user-defined flow nie kompiluje się").
/// - `Unsupported` → 500 z msg ("brak capability dla service_type").
/// - `Internal` → 500 (runtime err / timeout / inne).
#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error("flow {flow_id} ACL denied for user")]
    Denied { flow_id: String },
    #[error("flow {flow_id} compile failed: {msg}")]
    CompileFailed { flow_id: String, msg: String },
    #[error("direct dispatch unsupported for service_type='{service_type}', model='{model}'")]
    Unsupported { service_type: String, model: String },
    #[error("flow dispatch internal: {0}")]
    Internal(String),
    /// No running STT service on this node (typed so the edge answers 503).
    #[error("{}", crate::error::CoreError::SttServiceUnavailable)]
    SttServiceUnavailable,
    /// A node's model call was refused because a token quota is spent; typed so
    /// the edge answers 429 instead of a generic 500. Carries the gateway's text.
    #[error("{0}")]
    QuotaExceeded(String),
    /// An SLA policy refused the run: the flow is at its call limit, or every
    /// slot is taken and the waiting queue is full or its wait ran out. Typed so
    /// the edge answers 429 with `Retry-After` (or defers, for a BPMN task)
    /// instead of a generic 500. The text starts with the stable code
    /// `sla.overloaded`, so every edge that only prints the error still carries it.
    #[error("sla.overloaded: {}, retry after {retry_after_ms} ms", reason.code())]
    Overloaded {
        reason: RefusalReason,
        retry_after_ms: u64,
    },
    /// A model service a node called is at its `max_concurrent` and no slot
    /// freed in time. Typed so the edge answers 503 with `Retry-After`. The text
    /// starts with the stable code `backend.busy` and names no service.
    #[error("backend.busy: retry after {retry_after_ms} ms")]
    BackendBusy { retry_after_ms: u64 },
    /// The policy's execution timeout elapsed before the run finished.
    #[error("sla.timeout: flow {flow_id} exceeded its {timeout_ms} ms timeout")]
    TimedOut { flow_id: String, timeout_ms: u64 },
}

impl From<SlaRefusal> for DispatchError {
    fn from(refusal: SlaRefusal) -> Self {
        DispatchError::Overloaded {
            reason: refusal.reason,
            retry_after_ms: refusal.retry_after_ms,
        }
    }
}

impl From<anyhow::Error> for DispatchError {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast_ref::<crate::error::CoreError>() {
            Some(crate::error::CoreError::SttServiceUnavailable) => {
                DispatchError::SttServiceUnavailable
            }
            Some(crate::error::CoreError::RateLimitExceeded { message }) => {
                DispatchError::QuotaExceeded(message.clone())
            }
            Some(crate::error::CoreError::BackendBusy { retry_after_ms, .. }) => {
                DispatchError::BackendBusy {
                    retry_after_ms: *retry_after_ms,
                }
            }
            _ => DispatchError::Internal(format!("{e:#}")),
        }
    }
}

/// What [`FlowDispatcher::validate_flow`] can reject. Wider than
/// [`FlowValidationError`] because the save path checks two things the
/// registry-only `validation::validate` cannot: the DB-backed list of
/// installed TentaBus instances, and each `bus_consume` node's
/// `ConsumeConfig`, whose parser lives in the bus-aware node adapter.
/// Outside its own tests `validation.rs` reaches for neither the DB nor
/// `crate::bus` - it is also the per-load check `CompiledFlow::compile` runs
/// - so the extra variant lives here, next to the caller that produces it,
/// the same way `validate_bus_instances` takes its installed-instance set as
/// an argument instead of querying for it.
#[derive(Debug, thiserror::Error)]
pub enum FlowSaveValidationError {
    /// Everything `validation::validate` and `validation::
    /// validate_bus_instances` already report, forwarded verbatim so the
    /// message `dispatch::handlers::validate_flow_json_str` puts in its
    /// `bad_request` is unchanged.
    #[error("{0}")]
    Validation(#[from] FlowValidationError),
    /// A `bus_consume` node whose `config` does not parse into a
    /// `ConsumeConfig`: missing `topic`/`group`, an `instance_id` that is not
    /// a bus instance id, an unknown `on_error`, or a `commit_mode` no flow
    /// can honour (`explicit` - no flow node commits offsets). `detail` is
    /// the parser's own message, which names the field and the accepted
    /// values.
    #[error("node '{node_id}': {detail}")]
    BusConsumeConfig { node_id: String, detail: String },
}

/// Parses every `bus_consume` node's `config` with the same
/// `ConsumeConfig::from_config` that `bus::reactor::build_subscriptions` uses
/// to build the subscription, so a config the reactor would refuse to run is
/// refused at SAVE instead of being stored as an active flow that silently
/// never runs (the reactor's own signal is one `tracing::warn` per reconcile
/// cycle in the server log).
///
/// DB-free, and deliberately NOT part of `validation::validate`: that one has
/// no `crate::bus` dependency and runs on every flow LOAD from the DB
/// (`CompiledFlow::compile`), where re-rejecting an already-stored flow would
/// turn a config mistake into a load failure instead of a save failure.
fn validate_bus_consume_configs(def: &FlowDefinition) -> Result<(), FlowSaveValidationError> {
    use crate::flow_engine::node_adapters::bus_consume::{ConsumeConfig, NODE_TYPE};
    for node in &def.nodes {
        if node.node_type != NODE_TYPE {
            continue;
        }
        if let Err(e) = ConsumeConfig::from_config(&node.config) {
            return Err(FlowSaveValidationError::BusConsumeConfig {
                node_id: node.id.clone(),
                detail: e.to_string(),
            });
        }
    }
    Ok(())
}

/// Wynik resolve_cached - rozróżnia 3 stany żeby caller wiedział czy wykonać
/// model bezpośrednio (NotFound) czy zwrócić błąd kompilacji (CompileFailed).
enum ResolvedFlow {
    Found(Arc<CachedFlow>),
    /// Resolver nie znalazł jawnego flow dla danego (model, kind, modality).
    /// Caller wykonuje model BEZPOŚREDNIO na executorze (bez flow engine,
    /// bez pii_filter) - jedna capability: llm/vision_llm/tts/stt/embeddings.
    NotFound,
    /// User-defined flow istnieje ale compile failed. Cache'owane jako None
    /// żeby nie próbować ponownie do invalidate. Direct NIE aktywuje się
    /// (admin chciał konkretny flow - niech go naprawi).
    CompileFailed,
}

/// Where a flow request entered the system. An enum, not a `String`, so a typo
/// cannot reach the event log; the snake_case slug from [`FlowOrigin::as_str`]
/// is the only spelling that ever leaves the process.
///
/// Minted by the entry point AFTER authorization and carried as a struct field
/// - never as an `envelope.meta` key. Meta is writable by every node, including
/// a WASM addon block that deserializes a whole envelope from guest memory, so
/// a provenance stamp living there would be forgeable by model output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowOrigin {
    /// Dashboard chat / audio surface over the binary protocol.
    Chat,
    /// Dashboard administration / builder surfaces over the binary protocol
    /// that call a model but are not a conversation: a voice preview in
    /// Settings, Agent Builder assist, an agent playground run. Separate from
    /// `Chat` because folding them together makes the chat volume wrong and
    /// hides admin-initiated model spend behind end-user traffic.
    Dashboard,
    /// Project Studio (project chat, project ingest).
    Project,
    /// Code Studio assist.
    CodeStudio,
    /// External `/v1/*` REST integration.
    Api,
    /// A WASM addon calling core as a model / ingest client.
    Addon,
    /// Camera analysis pipeline (no human in the loop).
    Camera,
    /// Meeting Bot turn. The bot drives the flow, but a person invited it to the
    /// meeting, so the actor is that owner and not the sidecar.
    Meeting,
    /// Admin scheduler tick.
    Scheduler,
    /// Reverse mesh path - a peer node forwarded the request.
    Mesh,
    /// Agent harness run (including sub-agent and reactive continuations).
    Agent,
    /// Internal core work with no external caller (translate, catalog probes,
    /// benchmarks, ML Studio evaluation). Never a default - a call reaches this
    /// variant only by naming it.
    System,
    /// TentaBus reactor (`bus::reactor`) - a flow whose entry is `bus_consume`,
    /// dispatched in the background when new records land on its subscribed
    /// topic/group. The message carries no identity, so the run acts as the
    /// flow's bound service account (`FlowActor::api_key`, no user); this
    /// origin is what distinguishes it in the event log from `System`'s other
    /// internal-work callers.
    Bus,
    /// BPMN process engine - a Service task running an addon tool (and later
    /// other implementations) as the instance initiator. The actor names the
    /// invocation, so an operator can find the process step behind the call.
    Process,
}

impl FlowOrigin {
    /// Stable wire spelling - persisted in the event log and rendered by the UI.
    pub fn as_str(self) -> &'static str {
        match self {
            FlowOrigin::Chat => "chat",
            FlowOrigin::Dashboard => "dashboard",
            FlowOrigin::Project => "project",
            FlowOrigin::CodeStudio => "code_studio",
            FlowOrigin::Api => "api",
            FlowOrigin::Addon => "addon",
            FlowOrigin::Camera => "camera",
            FlowOrigin::Meeting => "meeting",
            FlowOrigin::Scheduler => "scheduler",
            FlowOrigin::Mesh => "mesh",
            FlowOrigin::Agent => "agent",
            FlowOrigin::System => "system",
            FlowOrigin::Bus => "bus",
            FlowOrigin::Process => "process",
        }
    }

    /// Exact inverse of [`FlowOrigin::as_str`]. `None` for anything else - a
    /// stored value we cannot read must REFUSE, not fall back to `System`: a
    /// silent default would report a Code Studio run as internal core work and
    /// hide exactly the provenance this enum exists to keep.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "chat" => FlowOrigin::Chat,
            "dashboard" => FlowOrigin::Dashboard,
            "project" => FlowOrigin::Project,
            "code_studio" => FlowOrigin::CodeStudio,
            "api" => FlowOrigin::Api,
            "addon" => FlowOrigin::Addon,
            "camera" => FlowOrigin::Camera,
            "meeting" => FlowOrigin::Meeting,
            "scheduler" => FlowOrigin::Scheduler,
            "mesh" => FlowOrigin::Mesh,
            "agent" => FlowOrigin::Agent,
            "system" => FlowOrigin::System,
            "bus" => FlowOrigin::Bus,
            "process" => FlowOrigin::Process,
            _ => return None,
        })
    }
}

/// The authenticated caller. Built ONLY by an entry point, after authorization
/// - the constructors are the whole public surface, so no code path can invent
/// an actor from request content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowActor {
    kind: ActorKind,
    /// user_id / API key uid / addon instance id / system component id.
    id: Option<String>,
    /// The user an API key resolves to; `None` marks a service key.
    user_id: Option<String>,
}

impl FlowActor {
    pub fn user(user_id: impl Into<String>) -> Self {
        let user_id = user_id.into();
        Self {
            kind: ActorKind::User,
            id: Some(user_id.clone()),
            user_id: Some(user_id),
        }
    }

    /// `bound_user` is the user an API key resolves to; `None` marks a service
    /// key, which the UI shows explicitly rather than as an empty field. The
    /// binding is resolved server-side while verifying the key - the call
    /// itself does not carry it.
    pub fn api_key(key_uid: impl Into<String>, bound_user: Option<String>) -> Self {
        Self {
            kind: ActorKind::ApiKey,
            id: Some(key_uid.into()),
            user_id: bound_user,
        }
    }

    pub fn addon(addon_id: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::Addon,
            id: Some(addon_id.into()),
            user_id: None,
        }
    }

    pub fn system() -> Self {
        Self {
            kind: ActorKind::System,
            id: None,
            user_id: None,
        }
    }

    /// System actor naming the core component that acted (a camera id, a
    /// scheduler job id). Keeps `ActorKind::System` - there is no user behind
    /// it - while still answering "which part of the system".
    pub fn system_component(id: impl Into<String>) -> Self {
        Self {
            kind: ActorKind::System,
            id: Some(id.into()),
            user_id: None,
        }
    }

    /// Rebuilds an actor from the flat fields it was spread into (a
    /// `FlowRequestMeta` / `ExecutionContext` carries the three parts, not the
    /// struct). `pub(crate)` - outside the crate the constructors above stay
    /// the only way to mint one.
    pub(crate) fn from_parts(kind: ActorKind, id: Option<String>, user_id: Option<String>) -> Self {
        Self { kind, id, user_id }
    }

    pub fn kind(&self) -> ActorKind {
        self.kind
    }

    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The user behind this actor, when there is one: the user themselves, or
    /// the user an API key is bound to.
    pub fn user_id(&self) -> Option<&str> {
        self.user_id.as_deref()
    }
}

/// §2.5 - origin + actor of one call, carried as ONE value so no layer can pair
/// the wrong actor with the wrong origin.
///
/// Threaded through the capability-dispatcher DTOs (`LlmRequest`,
/// `EmbeddingsRequest`, …) for exactly the reason `flow_depth` is: the runtime
/// `ExecutionContext` a capability dispatcher builds RE-ENTERS the executor, and
/// an alias that resolves onto a flow surface starts THAT flow with this stamp.
/// Without it every capability hop would reset the origin to `system` and the
/// event log would lose the entry point one node below the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallProvenance {
    pub origin: FlowOrigin,
    pub actor: FlowActor,
    /// The organization a BPMN process runs in. Set only for
    /// `FlowOrigin::Process`; every other origin leaves the audit to resolve the
    /// organization from the caller's membership, as before.
    pub org_id: Option<String>,
    /// The call is made by a node of a flow run that is executing right now, so
    /// whatever it dispatches onto another flow is part of that run and takes
    /// no SLA slot of its own. Everything that enters from outside (a request,
    /// a mesh peer, a bus record, a BPMN job, an addon call) leaves it false.
    pub nested_in_run: bool,
}

impl CallProvenance {
    pub fn new(origin: FlowOrigin, actor: FlowActor) -> Self {
        Self {
            origin,
            actor,
            org_id: None,
            nested_in_run: false,
        }
    }

    pub fn nested_in_run(mut self) -> Self {
        self.nested_in_run = true;
        self
    }

    pub fn with_org(mut self, org_id: Option<String>) -> Self {
        self.org_id = org_id;
        self
    }

    /// Internal core work with no external caller - a statement, not an
    /// omission. Deliberately NOT a `Default` impl: a defaulted provenance is
    /// the silent `system` stamp the whole design exists to prevent, and it
    /// would compile at a call site that simply forgot to say where it came
    /// from.
    pub fn system() -> Self {
        Self {
            origin: FlowOrigin::System,
            actor: FlowActor::system(),
            org_id: None,
            nested_in_run: false,
        }
    }
}

/// A flow named outright by the caller, optionally at one stored version.
///
/// `version_id` runs that version's graph instead of the flow's current one: a
/// Code Studio session is pinned to the harness version it opened with, and
/// resolving the flow by id alone would silently run whatever the graph was
/// edited into since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowRef {
    pub flow_id: String,
    pub version_id: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PinnedFlowSnapshot {
    pub flow_id: String,
    pub source_version: u32,
    pub graph_json: String,
    pub graph_sha256: String,
}

impl FlowRef {
    /// The flow's current graph.
    pub fn live(flow_id: impl Into<String>) -> Self {
        Self {
            flow_id: flow_id.into(),
            version_id: None,
        }
    }
}

/// Per-request metadata przekazywane przez callera. FlowDispatcher buduje z
/// tego `ExecutionContext` (klonując Arc'i dispatcherów + clock + blobs).
#[derive(Clone)]
pub struct FlowRequestMeta {
    pub request_id: String,
    pub session_id: Option<String>,
    pub user_id: Option<String>,
    pub user_role: Option<String>,
    /// RAG E1.0 - tożsamość addona-callera (== instance_id) przeprowadzona z
    /// `CallerContext.addon_id` przez executor. `Some` tylko dla flow wyzwolonego
    /// przez addon JAKO MODEL; `None` dla /v1 user / kamera / agent. `make_context`
    /// kopiuje to do `ExecutionContext.addon_id`.
    pub addon_id: Option<String>,
    /// RAG E1.0 - organizacja-właściciel (`CallerContext.org_id`). `None` =>
    /// domyślny tenant rozwiązywany przy użyciu. Kopiowane do `ExecutionContext.org_id`.
    pub org_id: Option<String>,
    /// Katalog dla NOWEJ przestrzeni wektorowej tego wywolania - patrz
    /// `ExecutionContext::vector_home`. Osobne pole, nie klucz w `options`/meta:
    /// caller-addon nie moze sterowac miejscem zapisu indeksu.
    pub vector_home: Option<std::path::PathBuf>,
    /// Directory for a NEW graph collection of this call - see
    /// `ExecutionContext::graph_home`. A separate field for the same reason as
    /// `vector_home`: a caller addon must not steer where a graph file is
    /// created on disk.
    pub graph_home: Option<std::path::PathBuf>,
    /// §2.5 - where this request entered the system. Minted by the entry point
    /// after authorization. A separate field, not a `meta` key, for the same
    /// reason as `vector_home`: `envelope.meta` is writable by every node
    /// (a WASM addon block included), so identity kept there would be
    /// derivable from model output.
    pub origin: FlowOrigin,
    /// §2.5 - kind of the authenticated caller. Set together with `actor_id` /
    /// `actor_user_id` from a [`FlowActor`] built by the entry point.
    pub actor_kind: ActorKind,
    /// user_id / API key uid / addon instance id / system component id.
    pub actor_id: Option<String>,
    /// The user behind an API key; `None` means a service key with no binding
    /// (the UI must show that explicitly, not as an empty field).
    pub actor_user_id: Option<String>,
    /// Ties this run to the audit trail and to `compliance_ai_events`.
    pub correlation_id: Option<String>,
    pub deadline: Option<Instant>,
    pub cancel_token: CancellationToken,
    /// §3.11 C - per-request progress fan-out. The caller (a handler holding
    /// AppState's `ProgressBroker`) injects the production sink; `None` →
    /// no-op (headless / tests). Scope = `progress_scope()`: a server-minted
    /// scope when the entry point set one, else session_id, falling back to
    /// request_id so a broadcast key always exists.
    pub progress_sink: Option<Arc<dyn ProgressSink>>,
    /// RAG C2 (recursion guard) - głębokość zagnieżdżenia flow odziedziczona
    /// po runtime'owym `ExecutionContext.flow_stack`. Gdy capability dispatcher
    /// (reranker/embeddings) rozwiąże alias na flow-surface, ten flow re-wchodzi
    /// w silnik przez `dispatch_by_flow_id`; bez przekazania głębokości nowy
    /// `make_context` resetowałby `subflow_depth` do 0 i guard rekurencji nigdy
    /// by nie narósł (nieograniczona rekurencja). `make_context` seeduje z tego
    /// pola `subflow_depth`.
    pub flow_depth: u8,
    /// The call is made from inside a running flow run (a node of that run
    /// resolved a model onto this flow), as opposed to entering the system from
    /// outside. Taken from the run's provenance, never from `flow_depth`. A
    /// nested call takes no SLA slot: it would wait for the one its caller
    /// holds.
    pub nested_in_run: bool,
    /// The run needs no slot of its own: its caller holds the permit for the
    /// run's whole duration (the bus reactor counts the call, owns the window
    /// and pauses a refused unit itself), or it continues work of a bus run
    /// that was admitted already (a sub-agent completion reaction, an agent run
    /// the flow started). The dispatcher takes no second slot, so a call is
    /// counted once and never refused here, but still applies the policy's
    /// timeout to the run as a backstop.
    pub slot_held_by_caller: bool,
    /// Shared with the SLA admission of this run: the audit row the executor
    /// creates is published here.
    pub settle: Arc<crate::flow_engine::node_adapter::RunSettle>,
    /// The bus record that triggered this run (coordinates only), stamped by the
    /// reactor dispatch for `FlowOrigin::Bus` runs and written on the run-start
    /// event. A separate field for the same reason as `origin`.
    pub bus_source: Option<crate::events::store::BusRecordRef>,
    /// Server-minted broadcast scope that replaces the session id for this run.
    /// A client-chosen session id is low-entropy and shared by every run of a
    /// conversation, so using it as the scope would let another user's run
    /// collide with it (and its events and audit rows be suppressed) and would
    /// file one run's trailing rows under the next.
    pub(crate) progress_scope_override: Option<String>,
}

/// Maps a refused block access to the dispatch error a caller already handles:
/// a definite refusal is `Denied`, "cannot tell" is `Internal`.
fn process_block_denial(flow_id: &str, error: BlockAccessError) -> DispatchError {
    match error {
        BlockAccessError::NotAllowed
        | BlockAccessError::ModelDenied
        | BlockAccessError::Initiator => DispatchError::Denied {
            flow_id: flow_id.to_owned(),
        },
        BlockAccessError::Unavailable => DispatchError::Internal(error.to_string()),
    }
}

impl FlowRequestMeta {
    /// `origin` and `actor` are mandatory positional arguments on purpose:
    /// there is no defaulted variant, so an entry point that forgets to say
    /// where a request came from fails to COMPILE instead of silently logging
    /// `system`. `correlation_id` starts empty - only callers that already hold
    /// an audit / compliance request id set it.
    pub fn new(request_id: impl Into<String>, origin: FlowOrigin, actor: FlowActor) -> Self {
        Self {
            request_id: request_id.into(),
            session_id: None,
            user_id: None,
            user_role: None,
            addon_id: None,
            vector_home: None,
            graph_home: None,
            org_id: None,
            origin,
            actor_kind: actor.kind,
            actor_id: actor.id,
            actor_user_id: actor.user_id,
            correlation_id: None,
            deadline: None,
            cancel_token: CancellationToken::new(),
            progress_sink: None,
            flow_depth: 0,
            nested_in_run: false,
            slot_held_by_caller: false,
            settle: Arc::default(),
            bus_source: None,
            progress_scope_override: None,
        }
    }

    /// Effective broadcast scope for progress events - the server-minted scope
    /// when one was set, else the session id when present, else the request id.
    pub fn progress_scope(&self) -> String {
        self.progress_scope_override
            .clone()
            .or_else(|| self.session_id.clone())
            .unwrap_or_else(|| self.request_id.clone())
    }

    /// Puts this run on the Events log under a scope of its own. Called by the
    /// AI entry points only: a run without a sink publishes nothing, and a
    /// nested flow (reached through a model alias) must not call it, or the
    /// inner run would be recorded as a second top-level run. The scope is the
    /// request id, minted by the server per run, so no other principal can
    /// observe or contest it and the conversation's `session_id` stays what it
    /// is for memory.
    pub fn record_to_event_log(&mut self) {
        self.progress_scope_override = Some(self.request_id.clone());
        self.progress_sink = Some(Arc::new(
            crate::flow_engine::progress_broker::BrokerProgressSink::new(
                crate::flow_engine::progress_broker::global_broker(),
            ),
        ));
    }
}

/// Process-global handle to the constructed FlowDispatcher, so non-flow callers
/// (the camera cold path) can run a camera's assigned analysis flow. Set once by
/// the router after construction; `None` until then (cold path falls back to the
/// hardcoded enrichment).
static GLOBAL_FLOW_DISPATCHER: std::sync::OnceLock<Arc<FlowDispatcher>> =
    std::sync::OnceLock::new();

pub fn set_global_flow_dispatcher(d: Arc<FlowDispatcher>) {
    let _ = GLOBAL_FLOW_DISPATCHER.set(d);
}
pub fn global_flow_dispatcher() -> Option<Arc<FlowDispatcher>> {
    GLOBAL_FLOW_DISPATCHER.get().cloned()
}

pub struct FlowDispatcher {
    db: DbPool,
    cache: FlowCache,
    registry: Arc<AdapterRegistry>,
    ctx_factory: Arc<ContextFactory>,
    /// `AddonFlowRegistry` udostępniany handlerom GUI (Flow Builder lista
    /// templates dorzuca tu addon blocks). Ustawiany przez `set_addon_resolver`
    /// razem z resolverem dla AdapterRegistry - single touchpoint w main.rs.
    addon_flow_blocks:
        parking_lot::RwLock<Option<Arc<crate::addon::flow_blocks::AddonFlowRegistry>>>,
    /// Addon tools for BPMN Service tasks; filled together with the resolver.
    process_tool_host:
        parking_lot::RwLock<Option<Arc<dyn crate::processes::tool_host::ProcessToolHost>>>,
    process_tool_gate: Arc<crate::processes::tool_host::ToolCallGate>,
    /// Runs the agent of a BPMN agent step; filled at startup once the agent
    /// run manager exists, so a process worker without one waits instead of
    /// failing the step.
    process_agent_runs: parking_lot::RwLock<Option<Arc<crate::agents::AgentRunManager>>>,
    /// Harness §3.5.0: AgentServiceSlot - wypełniany z main.rs przez
    /// `set_agent_service` po zbudowaniu AddonManager/AppState. Phase-3 bloki
    /// (`agent_context`, `tool_exec`) trzymają KLON tego slotu (wpięty w
    /// `build_registry`), więc `set_agent_service` zapełnia go dla adapterów i
    /// dispatchera naraz. Pusty slot = błąd node'a (sloty wypełniane na starcie,
    /// przed obsługą ruchu).
    agent_service: crate::agents::AgentServiceSlot,
    /// Harness §3.5.0: SubflowRunnerSlot - w przeciwieństwie do `agent_service`
    /// wypełniany JUŻ w `FlowDispatcher::new` (dispatcher ma DbPool i registry).
    /// `subflow`/`loop`/`map`/`agent` trzymają klon tego slotu (wpięty w
    /// `build_registry`); runner trzyma `Weak<AdapterRegistry>`, więc cykl
    /// registry→adapter→slot→runner→registry jest przerwany.
    subflow_runner: SubflowRunnerSlot,
    /// Ephemeral in-memory blob layer overlaid in front of the durable store for
    /// `ctx.blobs`. The camera cold path puts a raw frame here, dispatches the
    /// analysis flow (whose nodes read it via the composite), then deletes it -
    /// so per-frame frames never hit disk and a frame delete can never touch a
    /// durable blob. See [`crate::flow_engine::blob_store::CompositeBlobStore`].
    frame_blobs: Arc<dyn BlobStore>,
    pub(crate) process_runtime:
        parking_lot::Mutex<Option<Arc<crate::processes::runtime::ProcessRuntime>>>,
    /// Mesh node id for the AI gateway, resolved per call (the registry is
    /// filled after construction).
    local_node_id: crate::services::runtime::resolver::LocalNodeIdProvider,
    /// The registry of SLA gates the top-level runs are admitted through; the
    /// node's global one outside tests, where a test that must not share the
    /// global gates swaps it (`use_sla_registry`).
    sla: parking_lot::RwLock<&'static SlaRegistry>,
}

/// Pre-zbudowane Arc'i wszystkich capability dispatcherów + clock + blobs.
/// `make_context` klonuje je do nowego `ExecutionContext` per request.
struct ContextFactory {
    clock: Arc<dyn Clock>,
    blobs: Arc<dyn BlobStore>,
    vectors: Arc<crate::services::vector::NamespaceManager>,
    #[cfg(feature = "graph")]
    graph: Arc<crate::services::graph::GraphManager>,
    llm: Arc<dyn LlmDispatcher>,
    embeddings: Arc<dyn EmbeddingsDispatcher>,
    reranker: Arc<dyn RerankDispatcher>,
    documents: Arc<dyn DocumentsDispatcher>,
    stt: Arc<dyn SttDispatcher>,
    tts: Arc<dyn TtsDispatcher>,
    vision: Arc<dyn VisionDispatcher>,
    prompts: Arc<dyn PromptStore>,
    memory: Arc<dyn MemoryStore>,
    history: Arc<dyn ConversationHistoryStore>,
    audit: Arc<dyn AuditSink>,
    metrics: Arc<dyn MetricsSink>,
    pii_rules: Arc<dyn PiiRulesStore>,
    tts_cleaning: Arc<dyn TtsCleaningStore>,
}

impl ContextFactory {
    fn make_context(&self, meta: &FlowRequestMeta, descriptor: RunDescriptor) -> ExecutionContext {
        // §2.5 - the one place every dispatch entry passes through holding the
        // authorized meta. The event log copies the provenance bound here; a
        // `ProgressEvent` carries none, and nothing a node writes can reach it.
        // `descriptor` travels the same way and for the same reason: the
        // resolved model and the compiled flow exist only in the caller's
        // frame, and the log's opening row is an audit record that may not
        // reconstruct them from anything a node could have written.
        crate::flow_engine::progress_broker::begin_run(meta, descriptor);
        ExecutionContext {
            request_id: meta.request_id.clone(),
            execution_id: 0,
            settle: meta.settle.clone(),
            parent_execution_id: None,
            light: false,
            session_id: meta.session_id.clone(),
            user_id: meta.user_id.clone(),
            user_role: meta.user_role.clone(),
            addon_id: meta.addon_id.clone(),
            org_id: meta.org_id.clone(),
            vector_home: meta.vector_home.clone(),
            graph_home: meta.graph_home.clone(),
            origin: meta.origin,
            actor_kind: meta.actor_kind,
            actor_id: meta.actor_id.clone(),
            actor_user_id: meta.actor_user_id.clone(),
            correlation_id: meta.correlation_id.clone(),
            deadline: meta.deadline,
            deadline_extension_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            cancel_token: meta.cancel_token.clone(),
            subflow_depth: meta.flow_depth,
            subflow_visited: Arc::new(Vec::new()),
            nested_agent: false,
            initial_envelope: Arc::new(FlowEnvelope::empty()),
            clock: self.clock.clone(),
            blobs: self.blobs.clone(),
            vectors: self.vectors.clone(),
            #[cfg(feature = "graph")]
            graph: self.graph.clone(),
            llm: self.llm.clone(),
            embeddings: self.embeddings.clone(),
            reranker: self.reranker.clone(),
            documents: self.documents.clone(),
            stt: self.stt.clone(),
            tts: self.tts.clone(),
            vision: self.vision.clone(),
            prompts: self.prompts.clone(),
            memory: self.memory.clone(),
            history: self.history.clone(),
            audit: self.audit.clone(),
            metrics: self.metrics.clone(),
            pii_rules: self.pii_rules.clone(),
            tts_cleaning: self.tts_cleaning.clone(),
            progress: meta
                .progress_sink
                .clone()
                .unwrap_or_else(|| Arc::new(NoopProgress) as Arc<dyn ProgressSink>),
            progress_scope: meta.progress_scope(),
            usage_sink: Arc::new(UsageSink::new()),
        }
    }
}

impl FlowDispatcher {
    pub fn new(
        db: DbPool,
        service_manager: Arc<ServiceManager>,
        runtime_slot: ModelRuntimeSlot,
        blobs: Arc<dyn BlobStore>,
    ) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let metrics: Arc<dyn MetricsSink> = Arc::new(NoopMetrics);

        let prompts: Arc<dyn PromptStore> =
            Arc::new(PromptsImpl::new(service_manager.prompt_registry.clone()));
        let audit: Arc<dyn AuditSink> = Arc::new(AuditSinkImpl::new(db.clone()));
        let pii_rules: Arc<dyn PiiRulesStore> = Arc::new(PiiRulesStoreImpl::new(db.clone()));
        let tts_cleaning: Arc<dyn TtsCleaningStore> =
            Arc::new(TtsCleaningStoreImpl::new(db.clone()));
        let history: Arc<dyn ConversationHistoryStore> =
            Arc::new(ConversationHistoryImpl::new(db.clone()));
        let quic_finder = Arc::new(ServiceManagerQuicFinder::new(service_manager.clone()));
        let memory: Arc<dyn MemoryStore> = Arc::new(MemoryStoreImpl::new(quic_finder));

        // Harness §3.4: the LLM dispatcher is gateway-aware - it gets the
        // DbPool so it can open one compliance_ai_events row per `execute_chat`,
        // auditing every `llm` node in every flow per call. The node id matches
        // the routing layer's gateway (the mesh node id, which the token leases are
        // keyed by; resolved per call because the registry isn't populated yet at
        // FlowDispatcher::new).
        // Ephemeral frame layer for the camera cold path: nodes read frames via
        // the composite `ctx.blobs`, but durable node-produced blobs still write
        // to (and GC from) the original persistent store. Built BEFORE the
        // capability dispatchers so the LLM/TTS/STT dispatchers (which resolve
        // image/audio BlobRefs straight from the request, e.g. `vision_llm`
        // feeding a camera frame to a multimodal model) share the same composite
        // and can therefore see the ephemeral frame, not just durable blobs.
        let frame_blobs: Arc<dyn BlobStore> =
            Arc::new(crate::flow_engine::blob_store::EphemeralBlobStore::new());
        let ctx_blobs: Arc<dyn BlobStore> =
            Arc::new(crate::flow_engine::blob_store::CompositeBlobStore::new(
                frame_blobs.clone(),
                blobs.clone(),
            ));

        let local_node_id =
            crate::services::runtime::resolver::local_node_id_provider_for_router(&service_manager);
        let llm: Arc<dyn LlmDispatcher> = Arc::new(LlmDispatcherImpl::new(
            runtime_slot.clone(),
            ctx_blobs.clone(),
            Some(db.clone()),
            local_node_id.clone(),
        ));
        let embeddings: Arc<dyn EmbeddingsDispatcher> =
            Arc::new(EmbeddingsDispatcherImpl::new(
                runtime_slot.clone(),
                Some(db.clone()),
                local_node_id.clone(),
            ));
        let reranker: Arc<dyn RerankDispatcher> =
            Arc::new(RerankDispatcherImpl::new(runtime_slot.clone()));
        let documents: Arc<dyn DocumentsDispatcher> =
            Arc::new(DocumentsDispatcherImpl::new(runtime_slot.clone()));
        let tts: Arc<dyn TtsDispatcher> = Arc::new(TtsDispatcherImpl::new(
            runtime_slot.clone(),
            ctx_blobs.clone(),
        ));
        let stt: Arc<dyn SttDispatcher> = Arc::new(SttDispatcherImpl::new(
            runtime_slot.clone(),
            ctx_blobs.clone(),
        ));
        let vision: Arc<dyn VisionDispatcher> = Arc::new(VisionDispatcherImpl::new(runtime_slot));

        // RAG E1.0 - współdzielony proces-szeroki rejestr przestrzeni wektorowych.
        // Te same backendy co host functions addona (jeden katalog w procesie),
        // więc flow-node i ingest host-fn widzą tę samą przestrzeń instancji.
        let vectors = crate::services::vector_namespace_manager(&db).clone();

        // RAG E1.1 - współdzielony proces-szeroki rejestr kolekcji grafowych.
        // Te same backendy co host functions addona (jeden katalog w procesie),
        // więc graph_search node i ingest host-fn widzą tę samą kolekcję instancji.
        #[cfg(feature = "graph")]
        let graph = crate::services::graph_manager(&db).clone();

        let ctx_factory = Arc::new(ContextFactory {
            clock,
            blobs: ctx_blobs,
            vectors,
            #[cfg(feature = "graph")]
            graph,
            llm,
            embeddings,
            reranker,
            documents,
            stt,
            tts,
            vision,
            prompts,
            memory,
            history,
            audit,
            metrics,
            pii_rules,
            tts_cleaning,
        });

        let agent_service: crate::agents::AgentServiceSlot =
            Arc::new(parking_lot::RwLock::new(None));
        // SubflowRunnerSlot is filled here (not from main.rs): the runner needs
        // only the DbPool and the registry, both available now. The adapters
        // registered below carry a clone of this still-empty slot; we fill it
        // once the registry Arc exists so the runner's Weak resolves.
        let subflow_runner: SubflowRunnerSlot = Arc::new(parking_lot::RwLock::new(None));
        let registry = Arc::new(build_registry(
            agent_service.clone(),
            subflow_runner.clone(),
        ));
        *subflow_runner.write() = Some(Arc::new(SubflowRunner::new(
            db.clone(),
            Arc::downgrade(&registry),
        )));
        Self {
            db,
            cache: FlowCache::new(60),
            registry,
            ctx_factory,
            addon_flow_blocks: parking_lot::RwLock::new(None),
            process_tool_host: parking_lot::RwLock::new(None),
            process_tool_gate: Arc::new(crate::processes::tool_host::ToolCallGate::default()),
            process_agent_runs: parking_lot::RwLock::new(None),
            agent_service,
            subflow_runner,
            frame_blobs,
            process_runtime: parking_lot::Mutex::new(None),
            local_node_id,
            sla: parking_lot::RwLock::new(crate::sla::global()),
        }
    }

    /// Ephemeral frame store for the camera cold path (put/delete a transient RGB
    /// frame around an analysis-flow dispatch). Distinct from [`Self::blobs`],
    /// which is the durable store.
    pub fn frame_blobs(&self) -> Arc<dyn BlobStore> {
        self.frame_blobs.clone()
    }

    pub fn registry(&self) -> &Arc<AdapterRegistry> {
        &self.registry
    }

    pub(crate) fn process_database(&self) -> &DbPool {
        &self.db
    }

    /// Save-time validation entry point (plan-app-platform §3.3), called
    /// from `dispatch::handlers::validate_flow_json_str` - the ONLY place a
    /// flow's `bus_*` `instance_id`s get checked against what is actually
    /// installed; every save-shaped handler (flow create, flow update, and
    /// the two other call sites `validate_flow_json_str` covers) routes
    /// through that one function, so this method has exactly one caller by
    /// design rather than four call sites duplicating the DB lookup.
    ///
    /// Runs the generic port/graph rules (`validation::validate`) PLUS two
    /// bus-specific checks `validation::validate` cannot make on its own:
    /// every `bus_consume`/`bus_publish`/`bus_transform` node's `instance_id`
    /// must name an INSTALLED TentaBus instance (`validation::
    /// validate_bus_instances`, which needs the DB-backed instance list), and
    /// every `bus_consume` node's `config` must parse into a `ConsumeConfig`
    /// (`validate_bus_consume_configs`, which needs the bus-aware node
    /// adapter). `validation::validate` alone (no DB access, no `crate::bus`
    /// dependency) is still what `CompiledFlow::compile` runs on every load -
    /// this wrapper is for the save path specifically, which has a DB handle
    /// and runs far less often than a flow load/execution.
    ///
    /// The `ConsumeConfig` parse runs LAST so the two instance-specific
    /// errors keep their better wording: the palette ships `"instance_id":""`
    /// as a fresh `bus_consume` node's default, and `MissingBusInstance`
    /// ("no TentaBus instance selected") says more about it than the parser's
    /// generic required-field message would.
    ///
    /// Two guarantees kept deliberately separate:
    /// - a flow with NO `bus_*` node (`validation::
    ///   flow_references_a_bus_instance` is `false`) never even runs the
    ///   `list_package_instances` query - an unrelated flow's save can never
    ///   be rejected by a TentaBus DB hiccup;
    /// - when the flow DOES reference an instance and the query itself
    ///   fails, this fails CLOSED (`FlowValidationError::
    ///   BusInstanceLookupFailed`, a message distinct from "not installed"
    ///   so the caller does not go hunting for the wrong problem) - the same
    ///   fail-closed posture `dispatch::app_gate` uses for its own DB
    ///   lookups.
    pub fn validate_flow(&self, def: &FlowDefinition) -> Result<(), FlowSaveValidationError> {
        validation::validate(def, &self.registry)?;
        if validation::flow_references_a_bus_instance(def) {
            let installed: std::collections::HashSet<String> =
                match repository::list_package_instances(
                    &self.db,
                    crate::bus::instance::BusInstanceId::PACKAGE_ID,
                ) {
                    Ok(rows) => rows.into_iter().map(|(addon_id, _, _)| addon_id).collect(),
                    Err(e) => {
                        tracing::warn!(
                            "flow save validation: TentaBus instance list failed, failing \
                             closed: {e}"
                        );
                        return Err(FlowValidationError::BusInstanceLookupFailed.into());
                    }
                };
            validation::validate_bus_instances(def, &installed)?;
        }
        validate_bus_consume_configs(def)
    }

    /// Wpina addon manager jako resolver custom flow blocks. Wołane raz
    /// z main.rs po `AddonManager::new` - od tego momentu compile flow
    /// pasuje node_type'y w formacie "addon.{id}.{block}" do
    /// `AddonNodeAdapter` zbudowanego z `AddonFlowRegistry::find_block`.
    /// Builtin adaptery (`llm`, `tts`, ...) wygrywają nad addon resolverem,
    /// więc addon nie może nadpisać core node_type.
    pub fn set_addon_resolver(&self, manager: Arc<crate::addon::AddonManager>) {
        use crate::flow_engine::node_adapters::AddonNodeAdapter;
        let blocks_registry = manager.flow_blocks_registry().clone();
        // Zachowaj referencję do registry zeby handlery GUI mogly listowac
        // addon blocks (Flow Builder palette).
        *self.addon_flow_blocks.write() = Some(blocks_registry.clone());
        self.set_process_tool_host(manager.clone());
        let resolver: crate::flow_engine::node_adapter::DynamicAdapterResolver =
            Arc::new(move |node_type: &str| -> Option<Arc<dyn NodeAdapter>> {
                // Tylko prefiks "addon." idzie do registry - szybki bail
                // dla wszystkich innych node_type'ów (oszczędność jednego
                // RwLock read na każde compile flow).
                if !node_type.starts_with("addon.") {
                    return None;
                }
                let block = blocks_registry.find_block(node_type)?;
                let adapter = AddonNodeAdapter::from_block(&block, manager.clone());
                Some(Arc::new(adapter) as Arc<dyn NodeAdapter>)
            });
        self.registry.set_dynamic_resolver(resolver);
    }

    pub fn set_process_tool_host(
        &self,
        host: Arc<dyn crate::processes::tool_host::ProcessToolHost>,
    ) {
        *self.process_tool_host.write() = Some(host);
    }

    pub fn process_tool_host(
        &self,
    ) -> Option<Arc<dyn crate::processes::tool_host::ProcessToolHost>> {
        self.process_tool_host.read().clone()
    }

    pub fn process_tool_gate(&self) -> &Arc<crate::processes::tool_host::ToolCallGate> {
        &self.process_tool_gate
    }

    pub fn set_process_agent_runs(&self, manager: Arc<crate::agents::AgentRunManager>) {
        *self.process_agent_runs.write() = Some(manager);
    }

    pub fn process_agent_runs(&self) -> Option<Arc<crate::agents::AgentRunManager>> {
        self.process_agent_runs.read().clone()
    }

    /// Process counterpart of [`authorize_process_tool`] for an agent step: the
    /// initiator must be an active member of the organization and the agent must
    /// still be runnable (exists, enabled, runs on a model). Everything else about
    /// the agent may have changed since publication; a process uses its current
    /// version.
    pub fn authorize_process_agent(
        &self,
        agent_id: &str,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<crate::db::models::DbAgent, crate::processes::agent_pin::AgentPinError>
    {
        self.authorize_process_agent_with(user_id, org_id, |conn| {
            crate::processes::agent_pin::runnable_agent(conn, agent_id)
        })
    }

    /// [`authorize_process_agent`] for the critic of a step: the agent must also
    /// be one whose harness can run a critic.
    pub fn authorize_process_critic(
        &self,
        agent_id: &str,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<crate::db::models::DbAgent, crate::processes::agent_pin::AgentPinError>
    {
        self.authorize_process_agent_with(user_id, org_id, |conn| {
            crate::processes::agent_pin::runnable_critic(conn, agent_id)
        })
    }

    fn authorize_process_agent_with(
        &self,
        user_id: &str,
        org_id: &str,
        runnable: impl FnOnce(
            &rusqlite::Connection,
        ) -> std::result::Result<
            crate::db::models::DbAgent,
            crate::processes::agent_pin::AgentPinError,
        >,
    ) -> std::result::Result<crate::db::models::DbAgent, crate::processes::agent_pin::AgentPinError>
    {
        use crate::processes::agent_pin::AgentPinError;
        use crate::processes::tool_host::ToolAccessError;
        self.check_process_initiator(user_id, org_id)
            .map_err(|error| match error {
                ToolAccessError::Unavailable => AgentPinError::Unavailable,
                _ => AgentPinError::Initiator,
            })?;
        let conn = self.db.read().map_err(|_| AgentPinError::Unavailable)?;
        runnable(&conn)
    }

    /// Process counterpart of [`authorize_process_flow`] for an addon tool: the
    /// initiator must be an active member of the organization, and the addon
    /// runtime must still offer the tool to them.
    pub fn authorize_process_tool(
        &self,
        addon_id: &str,
        tool_name: &str,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<
        crate::processes::tool_host::ProcessToolDescriptor,
        crate::processes::tool_host::ToolAccessError,
    > {
        use crate::processes::tool_host::ToolAccessError;
        self.check_process_initiator(user_id, org_id)?;
        self.process_tool_host()
            .ok_or(ToolAccessError::Unavailable)?
            .authorize(addon_id, tool_name, user_id, org_id)
    }

    /// A failed read is "cannot tell now", never a verdict on the initiator: only
    /// a user who is missing, inactive or outside the organization is lost.
    fn check_process_initiator(
        &self,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<(), crate::processes::tool_host::ToolAccessError> {
        use crate::processes::tool_host::ToolAccessError;
        repository::get_user_account_by_id(&self.db, user_id)
            .map_err(|_| ToolAccessError::Unavailable)?
            .filter(|user| user.is_active)
            .ok_or(ToolAccessError::Initiator)?;
        crate::services::rbac::resolve_org_context(&self.db, user_id, Some(org_id)).map_err(
            |error| match error {
                crate::services::rbac::OrgContextError::Db(_) => ToolAccessError::Unavailable,
                _ => ToolAccessError::Initiator,
            },
        )?;
        Ok(())
    }

    /// The addon tools `authorize_process_tool` would accept for this user,
    /// decided with one initiator check and one addon decision per addon. An
    /// initiator who is no longer valid is offered nothing; a failed read is
    /// `Unavailable`, never an empty catalogue, so the caller cannot mistake
    /// "cannot tell now" for "no tools". No wired tool host means no tools.
    pub fn offered_process_tools(
        &self,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<
        Vec<crate::processes::tool_host::OfferedTool>,
        crate::processes::tool_host::ToolAccessError,
    > {
        use crate::processes::tool_host::ToolAccessError;
        match self.check_process_initiator(user_id, org_id) {
            Ok(()) => {}
            Err(ToolAccessError::Unavailable) => return Err(ToolAccessError::Unavailable),
            Err(_) => return Ok(Vec::new()),
        }
        Ok(self
            .process_tool_host()
            .map(|host| host.offered_tools(user_id, org_id))
            .unwrap_or_default())
    }

    /// Pin of an addon tool for publication, shaped like a Flow snapshot: the
    /// reference stands in for the flow id and the canonical pin JSON for the
    /// graph.
    pub fn snapshot_process_tool(
        &self,
        addon_id: &str,
        tool_name: &str,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<PinnedFlowSnapshot, crate::processes::tool_host::ToolAccessError>
    {
        let descriptor = self.authorize_process_tool(addon_id, tool_name, user_id, org_id)?;
        let (graph_json, graph_sha256) =
            crate::processes::tool_host::tool_pin(addon_id, tool_name, &descriptor)
                .map_err(|_| crate::processes::tool_host::ToolAccessError::Unavailable)?;
        Ok(PinnedFlowSnapshot {
            flow_id: tentaflow_protocol::processes::tool_source_ref(addon_id, tool_name),
            source_version: 0,
            graph_json,
            graph_sha256,
        })
    }

    /// Pin of an agent step for publication. The initiator must be an active
    /// member of the organization; the agent itself is checked and described by
    /// [`crate::processes::agent_pin`]. There is no `flows` row behind it.
    pub fn snapshot_process_agent(
        &self,
        agent_id: &str,
        allowed_tools: &[String],
        max_iterations: u32,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<PinnedFlowSnapshot, crate::processes::agent_pin::AgentPinError> {
        use crate::processes::agent_pin::{pin_agent, AgentPinError};
        use crate::processes::tool_host::ToolAccessError;
        self.check_process_initiator(user_id, org_id)
            .map_err(|error| match error {
                ToolAccessError::Unavailable => AgentPinError::Unavailable,
                _ => AgentPinError::Initiator,
            })?;
        let pin = pin_agent(&self.db, agent_id, allowed_tools, max_iterations)?;
        Ok(PinnedFlowSnapshot {
            flow_id: tentaflow_protocol::processes::agent_source_ref(agent_id),
            source_version: 0,
            graph_json: pin.graph_json,
            graph_sha256: pin.graph_sha256,
        })
    }

    /// Pin of the critic of a step for publication, with the same initiator
    /// check as [`Self::snapshot_process_agent`] and the critic's read-only tools.
    pub fn snapshot_process_critic(
        &self,
        agent_id: &str,
        tools: &[String],
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<PinnedFlowSnapshot, crate::processes::agent_pin::AgentPinError> {
        use crate::processes::agent_pin::{pin_critic, AgentPinError};
        use crate::processes::tool_host::ToolAccessError;
        self.check_process_initiator(user_id, org_id)
            .map_err(|error| match error {
                ToolAccessError::Unavailable => AgentPinError::Unavailable,
                _ => AgentPinError::Initiator,
            })?;
        let pin = pin_critic(&self.db, agent_id, tools)?;
        Ok(PinnedFlowSnapshot {
            flow_id: tentaflow_protocol::processes::agent_source_ref(agent_id),
            source_version: 0,
            graph_json: pin.graph_json,
            graph_sha256: pin.graph_sha256,
        })
    }

    /// Process counterpart of [`authorize_process_flow`] for a block run as a
    /// Service task. The block must be on the allow-list, the initiator an
    /// active member of the organization, and, for a block that calls a model,
    /// the initiator must have access to THAT model: the same per-model ACL the
    /// chat and embeddings endpoints apply. A failed read is `Unavailable`,
    /// never a denial.
    pub fn authorize_process_block(
        &self,
        node_type: &str,
        config: &serde_json::Value,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<FlowRequestMeta, BlockAccessError> {
        if crate::processes::blocks::allowed_block(node_type).is_none() {
            return Err(BlockAccessError::NotAllowed);
        }
        let account = repository::get_user_account_by_id(&self.db, user_id)
            .map_err(|_| BlockAccessError::Unavailable)?
            .filter(|user| user.is_active)
            .ok_or(BlockAccessError::Initiator)?;
        crate::services::rbac::resolve_org_context(&self.db, user_id, Some(org_id)).map_err(
            |error| match error {
                crate::services::rbac::OrgContextError::Db(_) => BlockAccessError::Unavailable,
                _ => BlockAccessError::Initiator,
            },
        )?;
        if crate::processes::blocks::needs_model(node_type) {
            // A pin without a usable model must not skip the model check and
            // fall back to whatever the envelope or node would supply.
            let Some(model) = crate::processes::blocks::block_model(node_type, config)
                .filter(|model| !model.trim().is_empty())
            else {
                return Err(BlockAccessError::ModelDenied);
            };
            match acl::check_access(&self.db, "model", model, user_id, &account.role) {
                Ok(true) => {}
                Ok(false) => return Err(BlockAccessError::ModelDenied),
                Err(_) => return Err(BlockAccessError::Unavailable),
            }
        }
        let mut meta = FlowRequestMeta::new(
            uuid::Uuid::new_v4().to_string(),
            FlowOrigin::Process,
            FlowActor::user(user_id),
        );
        meta.user_id = Some(account.id);
        meta.user_role = Some(account.role);
        meta.org_id = Some(org_id.to_owned());
        // A process step is an AI run like any other: it goes on the Events log
        // under its own run id and the process's organisation.
        crate::routing::start_recording(&mut meta, Some(&self.db), Some(org_id));
        Ok(meta)
    }

    /// Whether the initiator's token quota for the block's model is already
    /// spent, is not, or cannot be told. Asked before the dispatch boundary, so a refused job never starts;
    /// the gateway applies the same rule again when the call is made.
    pub fn process_block_over_quota(
        &self,
        node_type: &str,
        config: &serde_json::Value,
        user_id: &str,
        org_id: &str,
    ) -> crate::processes::blocks::QuotaCheck {
        use crate::processes::blocks::QuotaCheck;
        let Some(model) = crate::processes::blocks::block_model(node_type, config) else {
            return QuotaCheck::Within;
        };
        let gateway = crate::compliance::ai_gateway::AiGateway::new(
            self.db.clone(),
            super::dispatchers_impl::gateway_node_id(&self.local_node_id),
            crate::compliance::ai_gateway::token_quota_enabled(),
        );
        let user = crate::auth::acl::UserContext {
            user_id: user_id.to_owned(),
            role: String::new(),
            org_id: None,
        };
        let context = crate::compliance::ai_gateway::AiGatewayContext {
            org_id: Some(org_id.to_owned()),
            ..Default::default()
        };
        QuotaCheck::from_gateway(gateway.check_token_quota(model, Some(&user), Some(&context)))
    }

    /// Pin of a block for publication: the canonical one-block graph, built
    /// from the block type and its configuration and proved to compile against
    /// the live adapter registry. There is no row in `flows` behind it.
    pub fn snapshot_process_block(
        &self,
        node_type: &str,
        config: &serde_json::Value,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<PinnedFlowSnapshot, DispatchError> {
        let flow_id = tentaflow_protocol::processes::block_source_ref(node_type);
        let (graph_json, graph_sha256) = crate::processes::blocks::block_pin(node_type, config)
            .map_err(|error| DispatchError::CompileFailed {
                flow_id: flow_id.clone(),
                msg: error.to_string(),
            })?;
        self.authorize_process_block(node_type, config, user_id, org_id)
            .map_err(|error| process_block_denial(&flow_id, error))?;
        self.validate_process_snapshot(&flow_id, &graph_json)?;
        CompiledFlow::from_json("", &graph_json, &self.registry).map_err(|error| {
            DispatchError::CompileFailed {
                flow_id: flow_id.clone(),
                msg: error.to_string(),
            }
        })?;
        Ok(PinnedFlowSnapshot {
            flow_id,
            source_version: 0,
            graph_json,
            graph_sha256,
        })
    }

    /// Runs a pinned one-block graph without a `flows` row (so no execution
    /// record is written, as for any flow with an empty id). The flow ACL is
    /// replaced by [`authorize_process_block`]; the hash and the graph rules are
    /// the same as for a pinned flow, and the graph must have the structure of a
    /// one-block graph (it is not compared with what today's code would build).
    ///
    /// The caller has just authorized the job and committed nothing yet to run,
    /// so a definite refusal here stops the run, while a failed read ("cannot
    /// tell") does not: failing then would turn a run that never started into an
    /// unconfirmed external effect.
    pub async fn dispatch_pinned_synthetic(
        &self,
        snapshot: &PinnedFlowSnapshot,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        use sha2::{Digest, Sha256};

        let denied = || DispatchError::Denied {
            flow_id: snapshot.flow_id.clone(),
        };
        let (Some(user_id), Some(org_id)) = (meta.user_id.clone(), meta.org_id.clone()) else {
            return Err(denied());
        };
        if meta.actor_user_id.as_deref() != Some(user_id.as_str())
            || hex::encode(Sha256::digest(snapshot.graph_json.as_bytes())) != snapshot.graph_sha256
        {
            return Err(denied());
        }
        let pinned = crate::processes::blocks::parse_pinned_block(&snapshot.graph_json).map_err(
            |error| DispatchError::CompileFailed {
                flow_id: snapshot.flow_id.clone(),
                msg: error.to_string(),
            },
        )?;
        if snapshot.flow_id != tentaflow_protocol::processes::block_source_ref(&pinned.node_type) {
            return Err(denied());
        }
        let (node_type, config) = (pinned.node_type.clone(), pinned.config.clone());
        let definite = |result: std::result::Result<FlowRequestMeta, BlockAccessError>| match result
        {
            Err(
                error @ (BlockAccessError::NotAllowed
                | BlockAccessError::Initiator
                | BlockAccessError::ModelDenied),
            ) => Err(process_block_denial(&snapshot.flow_id, error)),
            Ok(_) | Err(BlockAccessError::Unavailable) => Ok(()),
        };
        definite(self.authorize_process_block(&node_type, &config, &user_id, &org_id))?;
        self.validate_process_snapshot(&snapshot.flow_id, &snapshot.graph_json)?;
        let compiled = Arc::new(
            CompiledFlow::compile("", pinned.into_run_definition(), &self.registry).map_err(
                |error| DispatchError::CompileFailed {
                    flow_id: snapshot.flow_id.clone(),
                    msg: error.to_string(),
                },
            )?,
        );
        let outcome = self
            .run_blocking(compiled, initial, meta, RunDescriptor::default(), None)
            .await?;
        // Only a definite loss of access discards a result that already exists.
        definite(self.authorize_process_block(&node_type, &config, &user_id, &org_id))?;
        Ok(outcome)
    }

    /// Zwraca `AddonFlowRegistry` jesli `set_addon_resolver` zostalo wolane.
    /// Handler `FlowNodeTemplatesListRequest` uzywa do dorzucenia addon
    /// blocks do palety Flow Buildera.
    pub fn addon_flow_blocks(&self) -> Option<Arc<crate::addon::flow_blocks::AddonFlowRegistry>> {
        self.addon_flow_blocks.read().clone()
    }

    /// Harness §3.5.0: wpina `AgentService` do slotu. Wołane raz z main.rs po
    /// zbudowaniu `AddonManager`/`AppState` (analogicznie do
    /// `set_addon_resolver`). Phase-3 bloki czytają slot przez `agent_service`.
    pub fn set_agent_service(&self, service: Arc<crate::agents::AgentService>) {
        *self.agent_service.write() = Some(service);
    }

    /// Zwraca `AgentService` jeśli slot został wypełniony. Bloki `agent_context`
    /// / `tool_exec` czytają ten sam slot przez swój klon (wpięty w
    /// `build_registry`); ten accessor służy callerom dispatchera.
    pub fn agent_service(&self) -> Option<Arc<crate::agents::AgentService>> {
        self.agent_service.read().clone()
    }

    /// Zwraca `SubflowRunner` (wypełniony w `FlowDispatcher::new`). Bloki
    /// `subflow`/`loop`/`map`/`agent` czytają ten sam slot przez swój klon
    /// (wpięty w `build_registry`); accessor służy callerom dispatchera, którzy
    /// chcą uruchomić flow jako pod-flow poza grafem.
    pub fn subflow_runner(&self) -> Option<Arc<SubflowRunner>> {
        self.subflow_runner.read().clone()
    }

    /// Etap 2: BlobStore handle - używane przez TTS-as-flow path w
    /// services/runtime/executor.rs do pobrania bytes audio po BlobRef
    /// po zakończeniu flow.
    pub fn blobs(&self) -> Arc<dyn BlobStore> {
        self.ctx_factory.blobs.clone()
    }

    /// Etap 3c: TtsDispatcher handle - używane przez
    /// `/v1/audio/speech/stream` endpoint do uruchomienia
    /// `stream_synthesize` poza flow path.
    pub fn tts(&self) -> Arc<dyn TtsDispatcher> {
        self.ctx_factory.tts.clone()
    }

    pub fn invalidate_cache(&self) {
        self.cache.invalidate_all();
    }

    pub async fn try_dispatch(
        &self,
        model_name: &str,
        service_type: &str,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        let modality = derive_modality(&initial);
        self.try_dispatch_with_modality(model_name, service_type, modality, initial, meta)
            .await
    }

    /// Wariant `try_dispatch` z JAWNĄ modality zamiast wyprowadzanej z payloadu.
    /// RAG ingest seeduje binarny payload, który może być `Image` ALBO `Other`
    /// (PDF/xlsx/docx) - `derive_modality` rozszczepiłoby to na dwa różne flow
    /// (`:image` vs `:text`). Ingest chce JEDNEGO flow `<model>:ingest:document`
    /// niezależnie od typu pliku, więc resolwuje po stałej modality `"document"`.
    pub async fn try_dispatch_with_modality(
        &self,
        model_name: &str,
        service_type: &str,
        modality: &'static str,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        let cache_key = format!("{}:{}:{}", model_name, service_type, modality);
        match self
            .resolve_cached(&cache_key, model_name, service_type, modality)
            .await
            .map_err(DispatchError::from)?
        {
            ResolvedFlow::Found(cached) => {
                if !self.acl_allow(&cached.flow.id, &meta) {
                    return Err(DispatchError::Denied {
                        flow_id: cached.flow.id.clone(),
                    });
                }
                self.run_blocking(
                    cached.compiled.clone(),
                    initial,
                    meta,
                    RunDescriptor::resolved(model_name, service_type, modality),
                    None,
                )
                .await
            }
            ResolvedFlow::NotFound => {
                // Brak jawnego flow - model wykonywany BEZPOŚREDNIO na
                // executorze (jedna capability, bez flow engine, bez pii_filter).
                self.run_direct_blocking(service_type, model_name, modality, initial, meta)
                    .await
            }
            ResolvedFlow::CompileFailed => Err(DispatchError::CompileFailed {
                flow_id: String::new(),
                msg: format!("user-defined flow for '{model_name}/{service_type}'"),
            }),
        }
    }

    pub async fn dispatch_by_flow_id(
        &self,
        flow_id: String,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        // Compiled-flow cache keyed by id (distinct `byid:` namespace from the
        // model-resolution path). The camera cold path dispatches the same flow
        // on every detection event; without this it would re-fetch + re-compile
        // the flow JSON per event. Flow create/update/delete/version-restore
        // handlers call `invalidate_cache()`, so a cached compile never serves a
        // stale edit; the 60 s TTL bounds any other drift.
        let cache_key = format!("byid:{flow_id}");
        let cached = match self.cache.get(&cache_key) {
            Some(slot) => slot,
            None => {
                let pool = self.db.clone();
                let lookup_id = flow_id.clone();
                let flow_opt =
                    tokio::task::spawn_blocking(move || repository::get_flow(&pool, &lookup_id))
                        .await
                        .map_err(|e| DispatchError::Internal(e.to_string()))?
                        .map_err(|e| DispatchError::Internal(e.to_string()))?;
                let flow = flow_opt.ok_or_else(|| DispatchError::CompileFailed {
                    flow_id: flow_id.clone(),
                    msg: "flow id nie istnieje w DB".to_string(),
                })?;
                match CompiledFlow::from_json(&flow.id, &flow.flow_json, &self.registry) {
                    Ok(c) => {
                        let cached = Arc::new(CachedFlow {
                            flow,
                            compiled: Arc::new(c),
                        });
                        self.cache.set(&cache_key, Some(cached.clone()));
                        Some(cached)
                    }
                    Err(e) => {
                        warn!(flow_id, "compile failed: {e}");
                        // Negative cache: a structurally broken flow JSON stays
                        // broken until an admin edits it (which invalidates).
                        self.cache.set(&cache_key, None);
                        None
                    }
                }
            }
        };
        let cached = cached.ok_or_else(|| DispatchError::CompileFailed {
            flow_id: flow_id.clone(),
            msg: "flow compile failed".to_string(),
        })?;
        if cached.flow.status != "active" {
            warn!(flow_id, status = %cached.flow.status, "flow nieaktywny - pomijam");
            return Err(DispatchError::CompileFailed {
                flow_id,
                msg: format!("flow status='{}' (nie active)", cached.flow.status),
            });
        }
        if !self.acl_allow(&flow_id, &meta) {
            return Err(DispatchError::Denied { flow_id });
        }
        // The caller named a flow outright, so no model, service type or
        // modality was resolved for this run; `run_blocking` fills in the flow
        // that executes and the rest stays empty rather than guessed.
        self.run_blocking(
            cached.compiled.clone(),
            initial,
            meta,
            RunDescriptor::default(),
            None,
        )
        .await
    }

    /// The stored status of a flow (`None` when no such flow exists), so a
    /// publication can tell a flow that is gone from one it may not use.
    pub fn process_flow_status(
        &self,
        flow_id: &str,
    ) -> std::result::Result<Option<String>, DispatchError> {
        repository::get_flow(&self.db, flow_id)
            .map(|flow| flow.map(|flow| flow.status))
            .map_err(|e| DispatchError::Internal(e.to_string()))
    }

    pub fn authorize_process_flow(
        &self,
        flow_id: &str,
        user_id: &str,
        org_id: &str,
    ) -> std::result::Result<FlowRequestMeta, DispatchError> {
        let denied = || DispatchError::Denied {
            flow_id: flow_id.to_owned(),
        };
        let account = repository::get_user_account_by_id(&self.db, user_id)
            .map_err(|e| DispatchError::Internal(e.to_string()))?
            .filter(|user| user.is_active)
            .ok_or_else(denied)?;
        crate::services::rbac::resolve_org_context(&self.db, user_id, Some(org_id)).map_err(
            |error| match error {
                crate::services::rbac::OrgContextError::Db(message) => {
                    DispatchError::Internal(message)
                }
                _ => denied(),
            },
        )?;
        let flow = repository::get_flow(&self.db, flow_id)
            .map_err(|e| DispatchError::Internal(e.to_string()))?
            .filter(|flow| flow.status == "active")
            .ok_or_else(denied)?;
        if !acl::check_access(&self.db, "flow", &flow.id, user_id, &account.role)
            .map_err(|e| DispatchError::Internal(e.to_string()))?
        {
            return Err(denied());
        }
        let mut meta = FlowRequestMeta::new(
            uuid::Uuid::new_v4().to_string(),
            FlowOrigin::Dashboard,
            FlowActor::user(user_id),
        );
        meta.user_id = Some(account.id);
        meta.user_role = Some(account.role);
        meta.org_id = Some(org_id.to_owned());
        // A process step is an AI run like any other: it goes on the Events log
        // under its own run id and the process's organisation.
        crate::routing::start_recording(&mut meta, Some(&self.db), Some(org_id));
        Ok(meta)
    }

    pub fn snapshot_flow(
        &self,
        flow_id: &str,
        meta: &FlowRequestMeta,
    ) -> std::result::Result<PinnedFlowSnapshot, DispatchError> {
        use sha2::{Digest, Sha256};

        let (Some(user_id), Some(org_id)) = (&meta.user_id, &meta.org_id) else {
            return Err(DispatchError::Denied {
                flow_id: flow_id.to_owned(),
            });
        };
        self.authorize_process_flow(flow_id, user_id, org_id)?;
        let flow = repository::get_flow(&self.db, flow_id)
            .map_err(|e| DispatchError::Internal(e.to_string()))?
            .filter(|flow| flow.status == "active")
            .ok_or_else(|| DispatchError::Denied {
                flow_id: flow_id.to_owned(),
            })?;
        self.validate_process_snapshot(flow_id, &flow.flow_json)?;
        CompiledFlow::from_json(&flow.id, &flow.flow_json, &self.registry).map_err(|e| {
            DispatchError::CompileFailed {
                flow_id: flow_id.to_owned(),
                msg: e.to_string(),
            }
        })?;
        Ok(PinnedFlowSnapshot {
            flow_id: flow.id,
            source_version: u32::try_from(flow.version)
                .map_err(|e| DispatchError::Internal(e.to_string()))?,
            graph_sha256: hex::encode(Sha256::digest(flow.flow_json.as_bytes())),
            graph_json: flow.flow_json,
        })
    }

    fn validate_process_snapshot(
        &self,
        flow_id: &str,
        graph_json: &str,
    ) -> std::result::Result<(), DispatchError> {
        let definition: FlowDefinition =
            serde_json::from_str(graph_json).map_err(|error| DispatchError::CompileFailed {
                flow_id: flow_id.to_owned(),
                msg: error.to_string(),
            })?;
        for node in &definition.nodes {
            if matches!(
                node.node_type.as_str(),
                "subflow" | "map" | "agent" | "agent_router" | "spawn" | "await_subagents"
            ) {
                return Err(DispatchError::CompileFailed {
                    flow_id: flow_id.to_owned(),
                    msg: format!(
                        "B1 cannot pin the mutable flow dependency of node '{}' ({})",
                        node.id, node.node_type
                    ),
                });
            }
        }
        self.validate_flow(&definition)
            .map_err(|error| DispatchError::CompileFailed {
                flow_id: flow_id.to_owned(),
                msg: error.to_string(),
            })
    }

    pub async fn dispatch_pinned_flow(
        &self,
        snapshot: &PinnedFlowSnapshot,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        self.dispatch_pinned_flow_with(snapshot, initial, meta, None)
            .await
    }

    pub async fn dispatch_pinned_flow_admitted(
        &self,
        snapshot: &PinnedFlowSnapshot,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
        admission: SlaAdmission,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        self.dispatch_pinned_flow_with(snapshot, initial, meta, Some(admission))
            .await
    }

    /// `admission` is the permit of a caller that took it already; `None` takes
    /// one in `run_blocking`. An admission taken for another flow is given back
    /// and refused.
    async fn dispatch_pinned_flow_with(
        &self,
        snapshot: &PinnedFlowSnapshot,
        initial: FlowEnvelope,
        mut meta: FlowRequestMeta,
        admission: Option<SlaAdmission>,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        use sha2::{Digest, Sha256};

        if let Some(held) = &admission {
            if held.flow_id() != snapshot.flow_id {
                let message = format!(
                    "admission taken for flow {} was used for pinned flow {}",
                    held.flow_id(),
                    snapshot.flow_id
                );
                if let Some(held) = admission {
                    held.forgo();
                }
                return Err(DispatchError::Internal(message));
            }
        }
        // Everything up to the run itself may refuse the call; a refusal must
        // not cost the service a slot or a call of its window.
        let prepared = (|| {
            let (Some(user_id), Some(org_id)) = (&meta.user_id, &meta.org_id) else {
                return Err(DispatchError::Denied {
                    flow_id: snapshot.flow_id.clone(),
                });
            };
            let user_id = user_id.clone();
            let org_id = org_id.clone();
            let current = self.authorize_process_flow(&snapshot.flow_id, &user_id, &org_id)?;
            if meta.actor_user_id.as_deref() != Some(user_id.as_str())
                || hex::encode(Sha256::digest(snapshot.graph_json.as_bytes()))
                    != snapshot.graph_sha256
            {
                return Err(DispatchError::Denied {
                    flow_id: snapshot.flow_id.clone(),
                });
            }
            self.validate_process_snapshot(&snapshot.flow_id, &snapshot.graph_json)?;
            let compiled = Arc::new(
                CompiledFlow::from_json(&snapshot.flow_id, &snapshot.graph_json, &self.registry)
                    .map_err(|e| DispatchError::CompileFailed {
                        flow_id: snapshot.flow_id.clone(),
                        msg: e.to_string(),
                    })?,
            );
            Ok((user_id, org_id, current.user_role, compiled))
        })();
        let (user_id, org_id, user_role, compiled) = match prepared {
            Ok(prepared) => prepared,
            Err(e) => {
                if let Some(held) = admission {
                    held.forgo();
                }
                return Err(e);
            }
        };
        meta.user_role = user_role;
        let outcome = self
            .run_blocking(compiled, initial, meta, RunDescriptor::default(), admission)
            .await?;
        self.authorize_process_flow(&snapshot.flow_id, &user_id, &org_id)?;
        Ok(outcome)
    }

    /// Background-run variant (Harness §3.6/§3.7): runs the agent harness flow
    /// for an `AgentRunManager` task. Unlike `dispatch_by_flow_id` it does NOT
    /// impose the `FLOW_BACKSTOP_SECS` cap - a long agent run is governed
    /// solely by `meta.deadline` (the agent's own budget) and `meta.cancel_token`,
    /// both already enforced between nodes by the executor. ACL is skipped: the
    /// manager already verified the spawning principal and the harness flows are
    /// resolver-unreachable system flows (no per-user ACL rows).
    ///
    /// A flow under an SLA policy is admitted like any top-level run, and the
    /// policy's timeout bounds it; a run whose caller holds the permit takes no
    /// slot of its own (see [`Self::admit_run`]).
    pub async fn dispatch_by_flow_id_background(
        &self,
        target: FlowRef,
        initial: FlowEnvelope,
        mut meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        let pool = self.db.clone();
        let lookup = target.clone();
        let (flow_opt, version_json) = tokio::task::spawn_blocking(move || {
            let flow = repository::get_flow(&pool, &lookup.flow_id)?;
            let version_json = match &lookup.version_id {
                Some(version_id) => Some(
                    repository::get_flow_version(&pool, &lookup.flow_id, version_id)?
                        .and_then(|version| version.flow_json),
                ),
                None => None,
            };
            anyhow::Ok((flow, version_json))
        })
        .await
        .map_err(|e| DispatchError::Internal(e.to_string()))?
        .map_err(|e| DispatchError::Internal(e.to_string()))?;
        let flow_id = target.flow_id;
        let flow = flow_opt.ok_or_else(|| DispatchError::CompileFailed {
            flow_id: flow_id.clone(),
            msg: "flow id does not exist in DB".to_string(),
        })?;
        if flow.status != "active" {
            return Err(DispatchError::CompileFailed {
                flow_id,
                msg: format!("flow status='{}' (not active)", flow.status),
            });
        }
        let flow_json = match version_json {
            None => flow.flow_json,
            Some(Some(json)) => json,
            Some(None) => {
                return Err(DispatchError::CompileFailed {
                    flow_id,
                    msg: format!(
                        "pinned version '{}' does not exist",
                        target.version_id.unwrap_or_default()
                    ),
                });
            }
        };
        let compiled = match CompiledFlow::from_json(&flow.id, &flow_json, &self.registry) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                return Err(DispatchError::CompileFailed {
                    flow_id,
                    msg: e.to_string(),
                });
            }
        };
        let admission = self
            .admit_run(&compiled.flow_id, &mut meta, AdmitOrigin::Background)
            .await?;
        // A harness flow is named outright by the run manager, so the only
        // descriptor fact this run has is the flow that executes.
        let ctx = self
            .ctx_factory
            .make_context(&meta, RunDescriptor::default().with_flow(&compiled.flow_id));
        let flow_id = compiled.flow_id.clone();
        let run = execute_blocking(
            self.db.clone(),
            compiled,
            initial,
            ctx,
            self.registry.clone(),
        );
        // No backstop here by design; only a policy's timeout bounds the run.
        match admission.run_within_policy(run).await {
            Bounded::Done(Ok(outcome)) if !admission.outcome_is_timeout(&outcome) => {
                admission.finish_outcome(&outcome);
                Ok(outcome)
            }
            // The run stopped inside the grace period: a real result only if it
            // did not fail on the way.
            Bounded::TimedOut(Some(Ok(outcome))) if outcome.error.is_none() => {
                admission.finish_outcome(&outcome);
                Ok(outcome)
            }
            Bounded::Done(Err(e)) if !admission.error_is_timeout(&e) => {
                admission.finish_failed();
                Err(DispatchError::from(e))
            }
            Bounded::Done(_) | Bounded::TimedOut(_) => {
                let timeout_ms = admission.timeout_ms();
                warn!(flow_id, timeout_ms, "Flow przekroczyl timeout polityki SLA");
                admission.finish_timed_out().await;
                Err(DispatchError::TimedOut {
                    flow_id,
                    timeout_ms,
                })
            }
        }
    }

    /// Streaming wariant `dispatch_by_flow_id` - odpala KONKRETNY flow po ID
    /// (np. wybrany przez usera w trybie audio chatu), bez rozwiązywania przez
    /// model/service_type. Blocking-only flow opakowany w single-chunk stream.
    pub async fn dispatch_by_flow_id_streaming(
        &self,
        flow_id: String,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<StreamingExecution, DispatchError> {
        let pool = self.db.clone();
        let lookup_id = flow_id.clone();
        let flow_opt = tokio::task::spawn_blocking(move || repository::get_flow(&pool, &lookup_id))
            .await
            .map_err(|e| DispatchError::Internal(e.to_string()))?
            .map_err(|e| DispatchError::Internal(e.to_string()))?;
        let flow = flow_opt.ok_or_else(|| DispatchError::CompileFailed {
            flow_id: flow_id.clone(),
            msg: "flow id nie istnieje w DB".to_string(),
        })?;
        if flow.status != "active" {
            return Err(DispatchError::CompileFailed {
                flow_id,
                msg: format!("flow status='{}' (nie active)", flow.status),
            });
        }
        if !self.acl_allow(&flow_id, &meta) {
            return Err(DispatchError::Denied { flow_id });
        }
        let compiled = match CompiledFlow::from_json(&flow.id, &flow.flow_json, &self.registry) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                return Err(DispatchError::CompileFailed {
                    flow_id,
                    msg: e.to_string(),
                });
            }
        };
        if !compiled.is_streaming {
            let outcome = self
                .run_blocking(compiled, initial, meta, RunDescriptor::default(), None)
                .await?;
            return Ok(wrap_blocking_as_stream(outcome, self.blobs()));
        }
        // Dispatched by flow id: no model routing key was resolved, so the flow
        // is the whole descriptor.
        self.start_streaming(compiled, initial, meta, RunDescriptor::default())
            .await
    }

    pub async fn try_dispatch_streaming(
        &self,
        model_name: &str,
        service_type: &str,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<StreamingExecution, DispatchError> {
        let modality = derive_modality(&initial);
        let cache_key = format!("{}:{}:{}", model_name, service_type, modality);
        let compiled = match self
            .resolve_cached(&cache_key, model_name, service_type, modality)
            .await
            .map_err(DispatchError::from)?
        {
            ResolvedFlow::Found(cached) => {
                if !self.acl_allow(&cached.flow.id, &meta) {
                    return Err(DispatchError::Denied {
                        flow_id: cached.flow.id.clone(),
                    });
                }
                if !cached.compiled.is_streaming {
                    // User-defined blocking-only flow - wykonaj blocking
                    // i opakuj outcome jako single-chunk stream.
                    let outcome = self
                        .run_blocking(
                            cached.compiled.clone(),
                            initial,
                            meta,
                            RunDescriptor::resolved(model_name, service_type, modality),
                            None,
                        )
                        .await?;
                    return Ok(wrap_blocking_as_stream(outcome, self.blobs()));
                }
                cached.compiled.clone()
            }
            ResolvedFlow::NotFound => {
                // Brak jawnego flow - model wykonywany BEZPOŚREDNIO. Tylko `llm`
                // (chat text) streamuje natywnie; vision/tts/stt/embeddings są
                // blocking-only, więc wykonują się blocking i opakowują w
                // single-chunk stream (parytet z user-defined blocking flow).
                let node = direct_node(service_type, model_name, modality)?;
                if node.node_type == "llm" {
                    // Direct capability streaming: no flow was resolved, so
                    // `flow_id` stays absent (same reason as
                    // `run_direct_blocking`).
                    let ctx = self.ctx_factory.make_context(
                        &meta,
                        RunDescriptor::resolved(model_name, service_type, modality),
                    );
                    return execute_direct_streaming(
                        self.db.clone(),
                        node,
                        initial,
                        ctx,
                        self.registry.clone(),
                    )
                    .await
                    .map_err(DispatchError::from);
                }
                // Blocking-only capability: idź przez `run_direct_blocking` żeby
                // objąć backstop (FLOW_BACKSTOP_SECS) + cancel_token - goły
                // `execute_direct_blocking` mógłby zawisnąć w nieskończoność, gdy
                // backend stalluje przed wyprodukowaniem single-chunku (i trzymać
                // otwarty top-level stream compliance event do końca awaita).
                let outcome = self
                    .run_direct_blocking(service_type, model_name, modality, initial, meta)
                    .await?;
                return Ok(wrap_blocking_as_stream(outcome, self.blobs()));
            }
            ResolvedFlow::CompileFailed => {
                return Err(DispatchError::CompileFailed {
                    flow_id: String::new(),
                    msg: format!("user-defined streaming flow for '{model_name}/{service_type}'"),
                });
            }
        };
        self.start_streaming(
            compiled,
            initial,
            meta,
            RunDescriptor::resolved(model_name, service_type, modality),
        )
        .await
    }

    /// The one admission point of a streaming flow run. The admission moves
    /// into the returned stream (see [`SlaAdmission::attach`]), so the slot is
    /// held until the stream ends or is dropped, not until this call returns.
    async fn start_streaming(
        &self,
        compiled: Arc<CompiledFlow>,
        initial: FlowEnvelope,
        mut meta: FlowRequestMeta,
        descriptor: RunDescriptor,
    ) -> std::result::Result<StreamingExecution, DispatchError> {
        let admission = self
            .admit_run(&compiled.flow_id, &mut meta, AdmitOrigin::Request)
            .await?;
        let flow_id = compiled.flow_id.clone();
        let ctx = self
            .ctx_factory
            .make_context(&meta, descriptor.with_flow(&flow_id));
        // The pre-producer nodes run before this returns, so the policy's
        // timeout bounds them too.
        let started = execute_streaming(
            self.db.clone(),
            compiled,
            initial,
            ctx,
            self.registry.clone(),
        );
        let started = admission.run_within_policy(started).await;
        match started {
            Bounded::Done(Ok(exec)) => Ok(admission.attach(exec)),
            Bounded::Done(Err(e)) if admission.error_is_timeout(&e) => {
                let timeout_ms = admission.timeout_ms();
                admission.finish_timed_out().await;
                Err(DispatchError::TimedOut {
                    flow_id,
                    timeout_ms,
                })
            }
            Bounded::Done(Err(e)) => {
                admission.finish_failed();
                Err(DispatchError::from(e))
            }
            Bounded::TimedOut(_) => {
                let timeout_ms = admission.timeout_ms();
                warn!(flow_id, timeout_ms, "Flow przekroczyl timeout polityki SLA");
                admission.finish_timed_out().await;
                Err(DispatchError::TimedOut {
                    flow_id,
                    timeout_ms,
                })
            }
        }
    }

    /// Points this dispatcher at gates of its own, so a test is not reloaded
    /// out from under by the policies of another test's database.
    #[cfg(test)]
    pub(crate) fn use_sla_registry(&self, sla: &'static SlaRegistry) {
        *self.sla.write() = sla;
    }

    /// Admits a top-level run of `flow_id` under its SLA policy and applies the
    /// policy's timeout to `meta.deadline` (the stricter of the two wins). A
    /// caller that is refused may wait in the policy's queue.
    ///
    /// Only a top-level call takes a slot. A call made from inside a running
    /// flow (`meta.nested_in_run`: a node of that flow resolved a model onto a
    /// flow) could otherwise wait for the slot its own caller holds. That
    /// marker comes from the run's provenance, not from the nesting depth: the
    /// depth the capability dispatchers keep counts how deep the recursion
    /// guard is, which is not the same thing (a top-level embeddings call is
    /// already one deep, a nested chat call is zero deep). A flow without a
    /// policy gets an untracked admission and runs exactly as before.
    ///
    /// A run whose caller already holds the permit (`meta.slot_held_by_caller`)
    /// takes no second slot, so the call is counted once, and still gets the
    /// policy's timeout as a backstop. The bus reactor is that caller: it takes
    /// the permit around each unit of records it dispatches, owns the call
    /// window, the concurrency count and the pause after a refusal, and records
    /// the unit's outcome (including a timeout) on its own permit.
    pub async fn admit_run(
        &self,
        flow_id: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        self.admit(flow_id, meta, origin, true).await
    }

    /// [`Self::admit_run`] that never waits for a slot: a full gate refuses at
    /// once. For a caller that can put the work off instead.
    pub async fn try_admit_run(
        &self,
        flow_id: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        self.admit(flow_id, meta, origin, false).await
    }

    async fn admit(
        &self,
        flow_id: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
        may_wait: bool,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        if meta.nested_in_run {
            return Ok(SlaAdmission::untracked(flow_id));
        }
        // A failed load is logged and rate limited by the registry, which keeps
        // serving the last good gates.
        let sla = *self.sla.read();
        let _ = sla.refresh_if_stale(&self.db);
        let Some(gate) = sla.gate(flow_id) else {
            return Ok(SlaAdmission::untracked(flow_id));
        };
        let permit = if meta.slot_held_by_caller {
            crate::sla::SlaPermit::untracked()
        } else if may_wait {
            gate.admit(origin).await?
        } else {
            gate.try_admit(origin).await?
        };
        // The run gets a token of its own, a child of the caller's: the policy
        // timeout stops the run through it without cancelling something the
        // caller owns (a BPMN job's token, an agent run's handle), and the
        // caller's own cancellation still reaches the run.
        let run_cancel = meta.cancel_token.child_token();
        meta.cancel_token = run_cancel.clone();
        let admission = SlaAdmission::governed(
            flow_id,
            permit,
            gate.config().limits.timeout,
            &self.db,
            meta.settle.clone(),
            run_cancel,
        );
        if let Some(policy_deadline) = admission.deadline() {
            meta.deadline = Some(
                meta.deadline
                    .map_or(policy_deadline, |existing| existing.min(policy_deadline)),
            );
        }
        Ok(admission)
    }

    /// Admits a pinned process flow without waiting, before the caller commits
    /// its dispatch boundary, so a refusal can still put the BPMN task off
    /// instead of failing it. Pass the result to
    /// [`Self::dispatch_pinned_flow_admitted`].
    pub async fn admit_pinned_flow(
        &self,
        snapshot: &PinnedFlowSnapshot,
        meta: &mut FlowRequestMeta,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        self.try_admit_run(&snapshot.flow_id, meta, AdmitOrigin::Request)
            .await
    }

    /// `admission` is the permit of a caller that took it already; `None` takes
    /// one here. An admission that was taken for another flow is refused: it
    /// would let a run spend a slot of a gate that does not govern it.
    async fn run_blocking(
        &self,
        compiled: Arc<CompiledFlow>,
        initial: FlowEnvelope,
        mut meta: FlowRequestMeta,
        descriptor: RunDescriptor,
        admission: Option<SlaAdmission>,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        let admission = match admission {
            Some(admission) if admission.flow_id() != compiled.flow_id => {
                let message = format!(
                    "admission taken for flow {} was used for flow {}",
                    admission.flow_id(),
                    compiled.flow_id
                );
                admission.forgo();
                return Err(DispatchError::Internal(message));
            }
            Some(admission) => admission,
            None => {
                self.admit_run(&compiled.flow_id, &mut meta, AdmitOrigin::Request)
                    .await?
            }
        };
        // The flow id is taken from the flow about to execute, not from the id
        // a caller asked for: the record names what ran. The rest of the
        // descriptor is whatever the caller resolved on - empty for a dispatch
        // by flow id, which went through no model routing key at all.
        let ctx = self
            .ctx_factory
            .make_context(&meta, descriptor.with_flow(&compiled.flow_id));
        let flow_id = compiled.flow_id.clone();
        let backstop = flow_backstop(&compiled.definition);
        // Per-node 600 s (w executorze) + `max_iterations` w pętlach domykają
        // czas wykonania. Ten globalny `timeout` to wyłącznie backstop na
        // faktycznie zawieszony flow - celowo hojny, żeby nie ucinał
        // normalnego multi-hop RAG ani per-chunk extraction. `cancel_token`
        // (klient disconnect) działa niezależnie, między nodami w executorze.
        // The policy's timeout is the stricter bound when there is one.
        let run = timeout(
            backstop,
            execute_blocking(
                self.db.clone(),
                compiled,
                initial,
                ctx,
                self.registry.clone(),
            ),
        );
        match admission.run_within_policy(run).await {
            Bounded::Done(Ok(Ok(outcome))) if admission.outcome_is_timeout(&outcome) => {
                let timeout_ms = admission.timeout_ms();
                admission.finish_timed_out().await;
                Err(DispatchError::TimedOut {
                    flow_id,
                    timeout_ms,
                })
            }
            Bounded::Done(Ok(Ok(outcome))) => {
                admission.finish_outcome(&outcome);
                Ok(outcome)
            }
            Bounded::Done(Ok(Err(e))) if admission.error_is_timeout(&e) => {
                let timeout_ms = admission.timeout_ms();
                admission.finish_timed_out().await;
                Err(DispatchError::TimedOut {
                    flow_id,
                    timeout_ms,
                })
            }
            Bounded::Done(Ok(Err(e))) => {
                warn!(flow_id, "Blad wykonania flow: {e}");
                admission.finish_failed();
                Err(DispatchError::from(e))
            }
            Bounded::Done(Err(_)) => {
                let secs = backstop.as_secs();
                warn!(flow_id, "Backstop flow po {secs}s (zawieszony flow)");
                admission.finish_failed();
                Err(DispatchError::Internal(format!(
                    "flow {flow_id} backstop timeout after {secs}s"
                )))
            }
            // The run finished inside the grace period and did not fail: the
            // result is real, whichever side of the deadline it landed on.
            Bounded::TimedOut(Some(Ok(Ok(outcome)))) if outcome.error.is_none() => {
                admission.finish_outcome(&outcome);
                Ok(outcome)
            }
            Bounded::TimedOut(_) => {
                let timeout_ms = admission.timeout_ms();
                warn!(flow_id, timeout_ms, "Flow przekroczyl timeout polityki SLA");
                admission.finish_timed_out().await;
                Err(DispatchError::TimedOut {
                    flow_id,
                    timeout_ms,
                })
            }
        }
    }

    fn acl_allow(&self, flow_id: &str, meta: &FlowRequestMeta) -> bool {
        let Some(uid) = meta.user_id.as_deref() else {
            return true;
        };
        let role = meta.user_role.clone().unwrap_or_else(|| "user".into());
        let allowed = acl::check_access_safe(&self.db, "flow", flow_id, uid, &role);
        if !allowed {
            tracing::warn!(user_id = uid, flow_id, "ACL denied flow execution");
        }
        allowed
    }

    async fn resolve_cached(
        &self,
        cache_key: &str,
        model_name: &str,
        service_type: &str,
        request_modality: &'static str,
    ) -> Result<ResolvedFlow> {
        // Cache hit: Some(cached) = Found, None = CompileFailed (negative cache)
        if let Some(slot) = self.cache.get(cache_key) {
            return Ok(match slot {
                Some(cached) => ResolvedFlow::Found(cached),
                None => ResolvedFlow::CompileFailed,
            });
        }
        let pool = self.db.clone();
        let model_owned = model_name.to_string();
        let service_owned = service_type.to_string();
        let resolved = tokio::task::spawn_blocking(move || {
            resolver::resolve_flow(&pool, &model_owned, &service_owned, request_modality)
        })
        .await??;
        match resolved {
            Some(flow) => {
                let compiled =
                    match CompiledFlow::from_json(&flow.id, &flow.flow_json, &self.registry) {
                        Ok(c) => Arc::new(c),
                        Err(e) => {
                            warn!(cache_key, "compile failed for flow id={}: {e}", flow.id);
                            // Negative cache TYLKO dla compile failure. Admin musi
                            // naprawić flow_json - synthetic fallback NIE aktywuje
                            // tutaj (admin chciał konkretny flow).
                            self.cache.set(cache_key, None);
                            return Ok(ResolvedFlow::CompileFailed);
                        }
                    };
                let cached = Arc::new(CachedFlow { flow, compiled });
                self.cache.set(cache_key, Some(cached.clone()));
                Ok(ResolvedFlow::Found(cached))
            }
            None => {
                // Brak negative cache dla resolver=None - synthetic ma odpalić
                // za każdym razem (z cache w synthetic slot, LRU).
                Ok(ResolvedFlow::NotFound)
            }
        }
    }

    /// Direct (flow-less) blocking execution dla pary (service_type, model):
    /// model uruchamiany BEZPOŚREDNIO na executorze przez pojedynczą capability
    /// (llm/vision_llm/tts/stt/embeddings) - bez trigger/output wrappera, bez
    /// pii_filter. Backstop timeout jak w `run_blocking` łapie zawieszony
    /// backend; `meta.deadline`/`cancel_token` działają niezależnie w dispatcherze
    /// capability.
    async fn run_direct_blocking(
        &self,
        service_type: &str,
        model: &str,
        modality: &str,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        let node = direct_node(service_type, model, modality)?;
        let node_type = node.node_type.clone();
        // No `flow_id`: this path runs ONE capability node straight on the
        // executor because the resolver found no user-defined flow. There is no
        // flow to name, and naming the synthetic node type instead would put a
        // value in the audit row that matches no row in `flows`.
        let ctx = self.ctx_factory.make_context(
            &meta,
            RunDescriptor::resolved(model, service_type, modality),
        );
        match timeout(
            Duration::from_secs(FLOW_BACKSTOP_SECS),
            execute_direct_blocking(node, initial, ctx, self.registry.clone()),
        )
        .await
        {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(e)) => {
                warn!(model, node_type, "Blad direct execution: {e}");
                Err(DispatchError::from(e))
            }
            Err(_) => {
                warn!(
                    model,
                    node_type, "Backstop direct execution po {FLOW_BACKSTOP_SECS}s"
                );
                Err(DispatchError::Internal(format!(
                    "direct '{node_type}' backstop timeout after {FLOW_BACKSTOP_SECS}s"
                )))
            }
        }
    }
}

/// Buduje węzeł capability dla direct (flow-less) wykonania pary
/// `model:service_type:modality`. Odwzorowuje capability którą wykonywał usunięty
/// synthetic flow (llm / vision_llm / tts / stt / embeddings), ale węzeł jest
/// uruchamiany bezpośrednio na executorze - bez trigger/output i bez pii_filter.
/// Nieznany `service_type` → `Unsupported`.
fn direct_node(
    service_type: &str,
    model: &str,
    modality: &str,
) -> std::result::Result<FlowNode, DispatchError> {
    // Image-modality chat: vision_llm konsumuje obraz i zwraca tekst (blocking).
    let is_vision = service_type == "chat" && modality == "image";
    let node_type = match service_type {
        "chat" if is_vision => "vision_llm",
        "chat" => "llm",
        "tts" => "tts",
        "stt" => "stt",
        "embeddings" => "embeddings",
        _ => {
            return Err(DispatchError::Unsupported {
                service_type: service_type.to_string(),
                model: model.to_string(),
            });
        }
    };
    Ok(FlowNode {
        id: format!("direct_{node_type}"),
        node_type: node_type.to_string(),
        config: serde_json::json!({ "model": model }),
        position: None,
        label: None,
        region: None,
    })
}

/// Etap 3b: derive request modality z initial envelope payload - vision
/// flows MUSZĄ być explicit bound, default flow działa tylko dla text.
/// `Image` payload → "image", reszta (Text/Empty/Json/...) → "text".
fn derive_modality(envelope: &FlowEnvelope) -> &'static str {
    match envelope.payload {
        FlowValue::Image { .. } => "image",
        _ => "text",
    }
}

/// Stage 3d-0a-5: opakowuje blocking `FlowExecutionOutcome` w `StreamingExecution`
/// żeby user-defined blocking-only flow miał ten sam wire shape co native
/// streaming flow. Klient SSE konsumuje jednolicie - single chunk z całością
/// payloadu + finish_reason ze stop. Outcome `oneshot` channel jest natychmiast
/// rozwiązany - wrapper nie czeka na EOF, blocking już skończył.
///
/// Dla `FlowValue::Audio { blob_ref, mime, .. }` (np. blocking TTS-as-flow przez
/// `/v1/audio/speech/flow-stream`) wrapper fetchuje bytes z `BlobStore` i emit'uje
/// `EnvelopeDelta::Audio` zamiast Llm-z-JSON-em - żeby audio sink endpoint dostał
/// realne ramki.
fn wrap_blocking_as_stream(
    outcome: FlowExecutionOutcome,
    blobs: Arc<dyn BlobStore>,
) -> StreamingExecution {
    use futures::stream::StreamExt;
    let payload_for_stream = outcome.final_envelope.payload.clone();
    let usage = outcome.usage.clone();
    let perf = outcome.perf;
    let finish = outcome.finish_reason.clone();
    let err = outcome.error.clone();
    let stream = futures::stream::once(async move {
        match payload_for_stream {
            FlowValue::Audio {
                blob_ref,
                mime,
                sample_rate,
            } => {
                let bytes = blobs
                    .get(&blob_ref)
                    .await
                    .map_err(|e| anyhow::anyhow!("audio blob fetch: {e}"))?;
                Ok(EnvelopeDelta::Audio(AudioStreamChunk {
                    choice_index: 0,
                    bytes_delta: bytes,
                    mime,
                    sample_rate,
                    finish_reason: Some(finish),
                }))
            }
            other => {
                let text_delta = match &other {
                    FlowValue::Text(t) => t.clone(),
                    FlowValue::Empty => String::new(),
                    v => serde_json::to_string(&crate::flow_engine::converter::payload_to_json(v))
                        .unwrap_or_default(),
                };
                Ok(EnvelopeDelta::Llm(LlmStreamChunk {
                    choice_index: 0,
                    text_delta,
                    reasoning_delta: None,
                    tool_calls: Vec::new(),
                    usage: Some(usage),
                    perf,
                    finish_reason: Some(finish),
                    model: None,
                    error: err,
                }))
            }
        }
    })
    .boxed();
    // No producer ran here - the final envelope is the closest equivalent, it
    // carries the meta every node wrote on the way.
    let producer_input = Arc::new(outcome.final_envelope.clone());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _ = tx.send(outcome);
    StreamingExecution {
        stream,
        outcome: rx,
        producer_input,
    }
}

/// Buduje AdapterRegistry z wszystkimi 14 adapterami (13 stage 1c +
/// tts_stream_bridge stage 3d Krok 2b). Side effect-free.
///
/// Streaming-aware adaptery (`pii_filter`, `tts_stream_bridge`)
/// rejestrowane przez `register_streaming<T>` - landują w obu slotach
/// (blocking + streaming). Czysta NodeAdapter rejestracja przez
/// `register` dla nodów które nie mają stream variant'a.
fn build_registry(
    agent_service: crate::agents::AgentServiceSlot,
    subflow_runner: SubflowRunnerSlot,
) -> AdapterRegistry {
    use crate::flow_engine::node_adapters::SentenceBufferNodeAdapter;

    let mut r = AdapterRegistry::new();
    let arcs: Vec<Arc<dyn NodeAdapter>> = vec![
        Arc::new(TriggerNodeAdapter::new()),
        // Reactive entry: a flow keyed on a sub-agent completion event. Same
        // entry shape as `trigger`; the reactor seeds its initial envelope.
        Arc::new(OnSubagentCompleteNodeAdapter::new()),
        // M3a (PLAN §6.3): TentaBus flow blocks. `bus_consume` is the third
        // R5 entry kind - same no-slot shape as `on_subagent_complete`, seeded
        // by `bus::reactor` reaching the process-global `bus::global()`
        // directly, not through a registry dependency slot. `bus_publish`/
        // `bus_transform` are mid-flow and also reach `bus::global()` on
        // their own.
        Arc::new(crate::flow_engine::node_adapters::BusConsumeNodeAdapter::new()),
        Arc::new(crate::flow_engine::node_adapters::BusPublishNodeAdapter::new()),
        Arc::new(crate::flow_engine::node_adapters::BusTransformNodeAdapter::new()),
        Arc::new(OutputNodeAdapter::new()),
        Arc::new(crate::flow_engine::node_adapters::ActivityResultNodeAdapter::new()),
        Arc::new(ConditionNodeAdapter::new()),
        Arc::new(CombineNodeAdapter::new()),
        Arc::new(SttNodeAdapter::new()),
        Arc::new(EmbeddingsNodeAdapter::new()),
        Arc::new(RerankerNodeAdapter::new()),
        // RAG E2.2 - węzły pętli multi-hop: seed pod-pytania, akumulacja+dedup
        // pasaży, parsowanie werdyktu sędziego LLM.
        Arc::new(RagQuerySeedNodeAdapter::new()),
        Arc::new(RagAccumulateNodeAdapter::new()),
        Arc::new(RagJudgeNodeAdapter::new()),
        Arc::new(RagOverviewNodeAdapter::new()),
        Arc::new(RagFinalizeNodeAdapter::new()),
        Arc::new(RagAnswerCheckNodeAdapter::new()),
        Arc::new(RagAnswerVerdictNodeAdapter::new()),
        Arc::new(RagPlanNodeAdapter::new()),
        // RAG E3.2 - hop grafowy (GraphRAG): identyfikacja encji zapytania ->
        // seedy PPR, oraz PPR/neighbors -> fakty grafowe fuzowane z pasazami.
        // Best-effort: bez feature `graph` / bez encji w grafie -> pass-through.
        Arc::new(RagGraphSeedNodeAdapter::new()),
        Arc::new(RagGraphFactsNodeAdapter::new()),
        // RAG E1.0 - węzeł retrievalu scoped do (org, addon_instance, namespace).
        Arc::new(VectorNodeAdapter::new()),
        // Project Studio knowledge base as a flow block: per-member ACL search
        // over a project's `passages` namespace + source catalog listing.
        Arc::new(ProjectKnowledgeNodeAdapter::new()),
        // PARTIA 1 (flow-ingest RAG) - czysto-rustowe węzły ingestu bez modeli:
        // klasyfikacja+routing pliku, rasteryzacja PDF, ekstrakcja office,
        // chunking, scalanie stron i zapis chunków do przestrzeni wektorowej.
        Arc::new(DocumentRouterNodeAdapter::new()),
        // Jawny switch platformy - jedno wejście (Any), 5 wyjść (android/ios/
        // macos/windows/linux); aktywuje port = bieżący target_os. Widoczny na
        // diagramie router gałęzi per-urządzenie (uniwersalny flow).
        Arc::new(PlatformSwitchNodeAdapter::new()),
        Arc::new(TextExtractNodeAdapter::new()),
        Arc::new(PdfRasterizeNodeAdapter::new()),
        Arc::new(ExcelExtractNodeAdapter::new()),
        Arc::new(WordExtractNodeAdapter::new()),
        Arc::new(PptxExtractNodeAdapter::new()),
        Arc::new(ChunkNodeAdapter::new()),
        Arc::new(DocumentMergeNodeAdapter::new()),
        // Mostek chunk→store: wektoryzuje listę chunków i dokłada `embedding` do
        // każdego, dając kształt wprost konsumowalny przez `store`.
        Arc::new(EmbedChunksNodeAdapter::new()),
        // PARTIA 2 (flow-ingest RAG) - węzły zależne od modeli: parsowanie strony
        // na markdown przez VLM (vision-chat) oraz detektory struktury dokumentu
        // (layout / tabele / grafika / OCR) przez typed surface Documents.
        Arc::new(VisionParseNodeAdapter::new()),
        // Jawny blok parse na powierzchni document-parse (ctx.documents.parse).
        // Model widoczny w configu (paddle-ocr-mlx / nemotron-parse / ...);
        // resolver dobiera backend per-urządzenie (embedded MLX / docker / mesh).
        Arc::new(DocumentParseNodeAdapter::new()),
        Arc::new(PageDetectNodeAdapter::new()),
        Arc::new(TableStructureNodeAdapter::new()),
        Arc::new(GraphicElementsNodeAdapter::new()),
        Arc::new(OcrNodeAdapter::new()),
        // Batch-owe warianty gałęzi PDF (cardinality 1:1): cała lista stron
        // (Json{pages:[blob_refs]}) jako JEDEN envelope → wzbogacona lista stron
        // konsumowalna przez `document_merge`. Reużywają ścieżki single-image.
        Arc::new(VisionParsePagesNodeAdapter::new()),
        Arc::new(PageDetectPagesNodeAdapter::new()),
        Arc::new(OcrPagesNodeAdapter::new()),
        Arc::new(StoreNodeAdapter::new()),
        Arc::new(MemoryNodeAdapter::new()),
        Arc::new(ConversationHistoryNodeAdapter::new()),
        Arc::new(PersistTurnNodeAdapter::new()),
        Arc::new(SessionContextNodeAdapter::new()),
        Arc::new(SpeakerContextNodeAdapter::new()),
        Arc::new(VisionNodeAdapter::new()),
        Arc::new(VisionOcrNodeAdapter::new()),
        Arc::new(VisionClassifyNodeAdapter::new()),
        Arc::new(CameraVerdictNodeAdapter::new()),
        Arc::new(CameraAlertNodeAdapter::new()),
        // ask_user (§3.13 C) - BPMN User Task: no dependency slot, it uses the
        // process-global interaction registry + run manager.
        Arc::new(AskUserNodeAdapter::new()),
        // Deterministic background blocks (§3.3–3.5): await_subagents + subagent_
        // status + interval reach the process-global AgentRunManager directly (no
        // slot); only `spawn` needs the AgentService slot to resolve agent_id→name.
        Arc::new(AwaitSubagentsNodeAdapter::new()),
        Arc::new(SubagentStatusNodeAdapter::new()),
        Arc::new(IntervalNodeAdapter::new()),
        // The block that ends a review loop on a VERDICT rather than on the
        // absence of tool calls.
        Arc::new(CriticGateNodeAdapter::new()),
        // Knowledge-graph write side of an ingest. Registered UNCONDITIONALLY,
        // unlike `graph_search` below: a flow seeded with this node has to pass
        // adapter validation on a default-features build too, and the node
        // degrades to a passthrough there instead of failing to resolve.
        Arc::new(GraphExtractNodeAdapter::new()),
        // Same rule as `graph_extract`, which it follows in the ingest flow.
        Arc::new(crate::flow_engine::node_adapters::FlowResultNodeAdapter::new()),
        Arc::new(GraphConflictsNodeAdapter::new()),
        Arc::new(GraphFactVectorsNodeAdapter::new()),
    ];
    for a in arcs {
        r.register(a);
    }
    // RAG E1.1 - węzeł graph-retrievalu scoped do (org, addon_instance, collection).
    // Pod `feature = "graph"` (cozo opt-in), obok `vector`.
    #[cfg(feature = "graph")]
    r.register(Arc::new(
        crate::flow_engine::node_adapters::GraphSearchNodeAdapter::new(),
    ));
    // Harness §3.5: agent_context + tool_exec + agent_router + compact_context
    // share the late-bound AgentServiceSlot (filled by main.rs after the
    // AddonManager exists). agent_router/compact_context also issue audited LLM
    // calls via ctx.llm; they need only the registry/service.
    r.register(Arc::new(AgentContextNodeAdapter::new(
        agent_service.clone(),
    )));
    r.register(Arc::new(
        ToolExecNodeAdapter::new(agent_service.clone()).with_flows(subflow_runner.clone()),
    ));
    // `workspace_context` reads the running agent's allowlist to publish
    // `harness_tools`, so it shares the same late-bound service slot.
    r.register(Arc::new(WorkspaceContextNodeAdapter::new(
        agent_service.clone(),
    )));
    // The plan gate reads the session's task rows, so it needs the same slot to
    // reach the registry database that names the workspace.
    r.register(Arc::new(TaskGateNodeAdapter::new(agent_service.clone())));
    // Code Studio (§16.4). `patch_review`, `exec_command` and `delegate_cli`
    // reach the process-global interaction registry and run manager directly,
    // like `ask_user` - and the SAME service slot: `exec_command` needs it for
    // the agent's allowlist (§10), `delegate_cli` for the registry database and
    // the node's settings key, which is what opens the provider credential in
    // the node-local vault (§5.2).
    r.register(Arc::new(PatchReviewNodeAdapter::new(agent_service.clone())));
    r.register(Arc::new(ExecCommandNodeAdapter::new(agent_service.clone())));
    r.register(Arc::new(DelegateCliNodeAdapter::new(agent_service.clone())));
    r.register(Arc::new(AgentRouterNodeAdapter::new(agent_service.clone())));
    // `spawn` resolves an agent_id config to the agent's name through the service
    // before delegating in the background (§3.3).
    r.register(Arc::new(SpawnNodeAdapter::new(agent_service.clone())));
    r.register(Arc::new(CompactContextNodeAdapter::new()));
    // Harness §3.5 blocks 1/2/6/8: subflow + loop + map + agent all share the
    // SubflowRunnerSlot (filled by FlowDispatcher::new) - each runs another flow
    // as its body. `agent` additionally needs the AgentServiceSlot to resolve
    // the agent's harness flow id.
    //
    // §3.11 B: subflow / loop / agent register as stream producers too (dual
    // NodeAdapter + StreamProducerAdapter) - a flow wiring their `stream` output
    // port forwards the inner final unit's token stream (subflow → child flow,
    // loop → final iteration, agent → harness flow's loop). `map` stays blocking
    // (its result is an aggregated array, not a single streamable unit).
    r.register_stream_producer(Arc::new(SubflowNodeAdapter::new(subflow_runner.clone())));
    r.register_stream_producer(Arc::new(LoopNodeAdapter::new(subflow_runner.clone())));
    r.register(Arc::new(MapNodeAdapter::new(subflow_runner.clone())));
    r.register_stream_producer(Arc::new(AgentNodeAdapter::new(
        agent_service,
        subflow_runner,
    )));
    r.register_llm(Arc::new(LlmNodeAdapter::new()));
    // Streaming-aware adaptery (dual-trait NodeAdapter + StreamingNodeAdapter)
    // trafiają do obu slotów. `tts` jest dual: blocking (całość) + streaming
    // (buforowanie zdań + synteza per zdanie) - jeden node na oba tryby.
    r.register_streaming(Arc::new(PiiFilterNodeAdapter::new()));
    r.register_streaming(Arc::new(TtsNodeAdapter::new()));
    r.register_streaming(Arc::new(TtsCleanNodeAdapter::new()));
    r.register_streaming(Arc::new(SentenceBufferNodeAdapter::new()));
    r
}

/// Builds an AdapterRegistry with empty dependency slots - for tests that need
/// the full builtin adapter set (e.g. compiling a flow body for the
/// SubflowRunner) without a live AgentService or SubflowRunner. The subflow
/// adapter's own slot is filled by the caller after the registry Arc exists.
#[cfg(any(test, feature = "test-support"))]
pub fn build_registry_for_test() -> AdapterRegistry {
    build_registry(
        Arc::new(parking_lot::RwLock::new(None)),
        Arc::new(parking_lot::RwLock::new(None)),
    )
}

/// Like `build_registry_for_test` but wires the given `SubflowRunnerSlot` into
/// the subflow / loop / map / agent adapters - for tests that drive these
/// blocks through a live `SubflowRunner` (e.g. end-to-end harness streaming).
/// The caller fills the slot with a runner whose registry `Weak` points at the
/// returned registry once it is `Arc`-wrapped.
#[cfg(any(test, feature = "test-support"))]
pub fn build_registry_with_runner(subflow_runner: SubflowRunnerSlot) -> AdapterRegistry {
    build_registry(Arc::new(parking_lot::RwLock::new(None)), subflow_runner)
}

/// Minimal `ContextFactory` over the `test_support` stubs - for tests that need
/// the REAL `FlowRequestMeta` → `ExecutionContext` copy without a live
/// `FlowDispatcher`. That copy is the last link of the identity chain: caller
/// (`service_call`) → executor (`FlowRequestMeta` for a flow target) →
/// `make_context` → the `ExecutionContext` the nodes run under.
#[cfg(any(test, feature = "test-support"))]
fn stub_context_factory() -> ContextFactory {
    use crate::flow_engine::dispatchers::clock::SystemClock;
    use crate::flow_engine::dispatchers::metrics::NoopMetrics;
    use crate::flow_engine::node_adapter::test_support::{
        stub_vectors, StubAudit, StubDocuments, StubEmbeddings, StubHistory, StubLlm, StubMemory,
        StubPiiRules, StubPrompts, StubReranker, StubStt, StubTts, StubTtsCleaning,
    };
    ContextFactory {
        clock: Arc::new(SystemClock),
        blobs: Arc::new(crate::flow_engine::blob_store::InMemoryBlobStore::new()),
        vectors: stub_vectors(),
        #[cfg(feature = "graph")]
        graph: crate::flow_engine::node_adapter::test_support::stub_graph(),
        llm: Arc::new(StubLlm),
        embeddings: Arc::new(StubEmbeddings),
        reranker: Arc::new(StubReranker),
        documents: Arc::new(StubDocuments),
        stt: Arc::new(StubStt),
        tts: Arc::new(StubTts),
        // Pusty slot executora - stub factory testów idzie ścieżką fallback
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
    }
}

/// Builds a flow `ExecutionContext` on stub dispatchers from a `FlowRequestMeta`
/// - for tests in other modules (the subflow runner) that need the REAL
/// meta → context copy without a live `FlowDispatcher`.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn make_test_context(
    meta: &FlowRequestMeta,
) -> crate::flow_engine::node_adapter::ExecutionContext {
    stub_context_factory().make_context(meta, RunDescriptor::default())
}

/// Walks a closed cycle over the variants of a fieldless enum, returning every
/// variant it visits.
///
/// The point is what the CALLER has to write to use it: `after` is an
/// exhaustive, wildcard-free match, so a variant added to the enum stops this
/// crate's tests compiling until it is linked into the cycle. `index` is the
/// variant's own discriminant, and variants of a fieldless enum are numbered
/// from zero - a variant left dangling instead of linked in therefore leaves the
/// walk shorter than the highest discriminant it saw, which is the second net.
#[cfg(test)]
fn walk_variant_cycle<T>(start: T, after: fn(T) -> T, index: fn(T) -> usize) -> Vec<T>
where
    T: Copy + PartialEq + std::fmt::Debug,
{
    let mut walk = vec![start];
    let mut current = after(start);
    while current != start {
        assert!(
            walk.len() < 256,
            "the successor match never leads back to {start:?}"
        );
        walk.push(current);
        current = after(current);
    }
    let highest = walk
        .iter()
        .map(|variant| index(*variant))
        .max()
        .expect("the walk always holds at least `start`");
    assert_eq!(
        walk.len(),
        highest + 1,
        "a variant is missing from the cycle; walked {walk:?}"
    );
    walk
}

/// Every [`FlowOrigin`], enumerated by the compiler rather than by memory.
///
/// A hand-written list is what let `Dashboard` and `Meeting` sit outside the
/// round-trip guard while their `parse` arms were, in `Meeting`'s case, the only
/// thing keeping meeting-bot rows readable.
#[cfg(test)]
pub(crate) fn all_flow_origins() -> Vec<FlowOrigin> {
    fn after(origin: FlowOrigin) -> FlowOrigin {
        match origin {
            FlowOrigin::Chat => FlowOrigin::Dashboard,
            FlowOrigin::Dashboard => FlowOrigin::Project,
            FlowOrigin::Project => FlowOrigin::CodeStudio,
            FlowOrigin::CodeStudio => FlowOrigin::Api,
            FlowOrigin::Api => FlowOrigin::Addon,
            FlowOrigin::Addon => FlowOrigin::Camera,
            FlowOrigin::Camera => FlowOrigin::Meeting,
            FlowOrigin::Meeting => FlowOrigin::Scheduler,
            FlowOrigin::Scheduler => FlowOrigin::Mesh,
            FlowOrigin::Mesh => FlowOrigin::Agent,
            FlowOrigin::Agent => FlowOrigin::System,
            FlowOrigin::System => FlowOrigin::Bus,
            FlowOrigin::Bus => FlowOrigin::Process,
            FlowOrigin::Process => FlowOrigin::Chat,
        }
    }
    walk_variant_cycle(FlowOrigin::Chat, after, |origin| origin as usize)
}

/// Every [`ActorKind`] - same construction, same reason.
#[cfg(test)]
pub(crate) fn all_actor_kinds() -> Vec<ActorKind> {
    fn after(kind: ActorKind) -> ActorKind {
        match kind {
            ActorKind::User => ActorKind::ApiKey,
            ActorKind::ApiKey => ActorKind::Addon,
            ActorKind::Addon => ActorKind::System,
            ActorKind::System => ActorKind::User,
        }
    }
    walk_variant_cycle(ActorKind::User, after, |kind| kind as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_context_propagates_addon_identity_from_meta() {
        let factory = stub_context_factory();
        let mut meta = FlowRequestMeta::new("req-1", FlowOrigin::Api, FlowActor::system());
        meta.addon_id = Some("inst-rag-1".to_string());
        meta.org_id = Some("org-7".to_string());
        let ctx = factory.make_context(&meta, RunDescriptor::default());
        assert_eq!(ctx.addon_id.as_deref(), Some("inst-rag-1"));
        assert_eq!(ctx.org_id.as_deref(), Some("org-7"));
    }

    #[test]
    fn make_context_non_addon_call_leaves_identity_none() {
        let factory = stub_context_factory();
        // Domyślne meta (np. routing /v1 user / kamera / agent) - bez tożsamości.
        let meta = FlowRequestMeta::new("req-2", FlowOrigin::Api, FlowActor::system());
        let ctx = factory.make_context(&meta, RunDescriptor::default());
        assert!(ctx.addon_id.is_none());
        assert!(ctx.org_id.is_none());
    }

    /// Records the provenance the ENGINE ran a node under. Registered into a
    /// real `AdapterRegistry` and driven through `execute_blocking`, so the
    /// hostile envelope actually reaches a node instead of being assigned to a
    /// context after the fact.
    struct ProvenanceRecorder {
        seen: Arc<
            std::sync::Mutex<
                Option<(
                    FlowOrigin,
                    ActorKind,
                    Option<String>,
                    Option<String>,
                    Option<String>,
                )>,
            >,
        >,
    }

    #[async_trait::async_trait]
    impl crate::flow_engine::node_adapter::NodeAdapter for ProvenanceRecorder {
        fn node_type(&self) -> &str {
            "provenance_recorder"
        }
        fn input_ports(&self) -> Vec<crate::flow_engine::node_adapter::PortSpec> {
            vec![crate::flow_engine::node_adapter::PortSpec {
                name: "text".to_string(),
                data_type: crate::flow_engine::types::FlowDataType::Any,
            }]
        }
        fn output_ports(&self) -> Vec<crate::flow_engine::node_adapter::PortSpec> {
            vec![crate::flow_engine::node_adapter::PortSpec {
                name: "text".to_string(),
                data_type: crate::flow_engine::types::FlowDataType::Any,
            }]
        }
        async fn execute(
            &self,
            _node: &crate::flow_engine::types::FlowNode,
            inputs: &[crate::flow_engine::envelope::NodeInput],
            ctx: &crate::flow_engine::node_adapter::ExecutionContext,
        ) -> Result<FlowEnvelope, anyhow::Error> {
            *self.seen.lock().unwrap() = Some((
                ctx.origin,
                ctx.actor_kind,
                ctx.actor_id.clone(),
                ctx.actor_user_id.clone(),
                ctx.correlation_id.clone(),
            ));
            Ok(inputs
                .first()
                .map(|i| (*i.envelope).clone())
                .unwrap_or_else(|| (*ctx.initial_envelope).clone()))
        }
    }

    fn forgery_test_db() -> DbPool {
        let pool = crate::db::init(std::path::Path::new(":memory:")).expect("in-memory db");
        {
            let conn = pool.write().expect("db lock");
            conn.execute(
                "INSERT INTO flows (id, name, flow_json, status) VALUES ('0', 'forge', '{}', 'active')",
                [],
            )
            .expect("seed flow");
        }
        pool
    }

    /// §3 invariant 1 - `origin` / `actor*` / `correlation_id` are minted by the
    /// server and are NOT derivable from model output. `envelope.meta` is
    /// writable by every node (a WASM addon block deserializes a whole envelope
    /// from the guest's answer), so an envelope carrying its own
    /// `origin`/`actor_kind`/`actor_id` must change NOTHING about what a node
    /// sees.
    ///
    /// This drives the REAL path: the hostile envelope is the one
    /// `execute_blocking` seeds as `ctx.initial_envelope` and hands to the
    /// nodes, and a recording adapter reports what the engine actually ran
    /// under. Asserting on a context built by `make_context(&meta)` - which
    /// takes no envelope - and assigning the envelope afterwards would prove
    /// nothing, because the forged values never reach anything.
    #[tokio::test]
    async fn envelope_meta_cannot_forge_server_minted_provenance() {
        let seen = Arc::new(std::sync::Mutex::new(None));
        let mut registry = AdapterRegistry::new();
        registry.register(Arc::new(
            crate::flow_engine::node_adapters::TriggerNodeAdapter::new(),
        ));
        registry.register(Arc::new(
            crate::flow_engine::node_adapters::OutputNodeAdapter::new(),
        ));
        registry.register(Arc::new(ProvenanceRecorder { seen: seen.clone() }));
        let registry = Arc::new(registry);

        let flow_json = r#"{
            "nodes":[
                {"id":"t1","type":"trigger","config":{}},
                {"id":"r1","type":"provenance_recorder","config":{}},
                {"id":"o1","type":"output","config":{}}
            ],
            "edges":[
                {"from":"t1","to":"r1","from_port":"text","to_port":"text"},
                {"from":"r1","to":"o1","from_port":"text","to_port":"text"}
            ]
        }"#;
        let compiled = Arc::new(
            crate::flow_engine::cache::CompiledFlow::from_json("0", flow_json, &registry)
                .expect("compile"),
        );

        // What a compromised node / model output would try to inject.
        let mut forged = FlowEnvelope::empty();
        forged.payload = crate::flow_engine::envelope::FlowValue::Text("hi".into());
        for (k, v) in [
            ("origin", "chat"),
            ("actor_kind", "user"),
            ("actor_id", "root"),
            ("actor_user_id", "root"),
            ("correlation_id", "forged-corr"),
        ] {
            forged
                .meta
                .insert(k.into(), serde_json::Value::String(v.into()));
        }

        let mut meta = FlowRequestMeta::new(
            "req-forge",
            FlowOrigin::Camera,
            FlowActor::system_component("cam-hall"),
        );
        meta.correlation_id = Some("server-corr".into());
        let ctx = stub_context_factory().make_context(&meta, RunDescriptor::default());

        crate::flow_engine::executor::execute_blocking(
            forgery_test_db(),
            compiled,
            forged,
            ctx,
            registry,
        )
        .await
        .expect("flow runs");

        let (origin, actor_kind, actor_id, actor_user_id, correlation_id) =
            seen.lock().unwrap().clone().expect("recorder ran");
        assert_eq!(origin, FlowOrigin::Camera);
        assert_eq!(actor_kind, ActorKind::System);
        assert_eq!(actor_id.as_deref(), Some("cam-hall"));
        assert_eq!(actor_user_id, None);
        assert_eq!(correlation_id.as_deref(), Some("server-corr"));
    }

    /// §2.10.3 - `correlation_id` is the DEEP LINK between an accountability
    /// entry in `audit_log` and the point on the timeline that produced it, and
    /// a link is only a link while both ends say the same thing. The two ends
    /// are written by two different copies of the same value: the run row takes
    /// it off the `ExecutionContext`, the audit mirror takes it off the
    /// provenance `begin_run` bound for the run. Checking either end against a
    /// literal the test itself wrote cannot see them drift apart, so this runs
    /// ONE execution and compares the two OBSERVED values.
    #[tokio::test]
    async fn one_run_stamps_one_correlation_id_on_its_row_and_its_audit_entry() {
        use rusqlite::OptionalExtension;

        let main_db = forgery_test_db();
        let events_dir = tempfile::tempdir().expect("tempdir");
        let events_pool =
            crate::events::db::open_pool_at(&events_dir.path().join("events.db")).expect("events");
        // `begin_run` keeps the provenance binding only while something is
        // watching the scope; without the process-wide log there is no
        // subscriber, no timeline row and therefore no audit mirror to compare.
        crate::events::progress_log::start(events_pool.clone());

        let run_id = format!("req-{}", uuid::Uuid::new_v4());
        let mut meta = FlowRequestMeta::new(
            run_id.clone(),
            FlowOrigin::Api,
            FlowActor::api_key("key-77", Some("u-5".into())),
        );
        meta.correlation_id = Some(format!("corr-{}", uuid::Uuid::new_v4()));
        meta.progress_sink = Some(Arc::new(
            crate::flow_engine::progress_broker::BrokerProgressSink::new(
                crate::flow_engine::progress_broker::global_broker(),
            ),
        ));
        let ctx = stub_context_factory().make_context(&meta, RunDescriptor::default());

        let mut registry = AdapterRegistry::new();
        registry.register(Arc::new(
            crate::flow_engine::node_adapters::TriggerNodeAdapter::new(),
        ));
        registry.register(Arc::new(
            crate::flow_engine::node_adapters::OutputNodeAdapter::new(),
        ));
        let registry = Arc::new(registry);
        let flow_json = r#"{
            "nodes":[
                {"id":"t1","type":"trigger","config":{}},
                {"id":"o1","type":"output","config":{}}
            ],
            "edges":[
                {"from":"t1","to":"o1","from_port":"text","to_port":"text"}
            ]
        }"#;
        let compiled = Arc::new(
            crate::flow_engine::cache::CompiledFlow::from_json("0", flow_json, &registry)
                .expect("compile"),
        );
        crate::flow_engine::executor::execute_blocking(
            main_db.clone(),
            compiled,
            FlowEnvelope::empty(),
            ctx,
            registry,
        )
        .await
        .expect("flow runs");

        // The timeline writer is a task and the audit copy crosses databases
        // through the outbox, so both are polled rather than slept on.
        let mut audit_correlation = None;
        for _ in 0..300 {
            crate::events::audit_outbox::deliver_pending(&main_db, &events_pool, 16)
                .expect("audit delivery");
            let conn = main_db.read().expect("db lock");
            audit_correlation = conn
                .query_row(
                    "SELECT correlation_id FROM audit_log \
                     WHERE resource_type = 'flow_run' AND resource_id = ?1",
                    rusqlite::params![run_id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
                .expect("read audit_log");
            drop(conn);
            if audit_correlation.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let audit_correlation =
            audit_correlation.expect("the run's audit entry reached the main database");

        let run_row = {
            let conn = main_db.read().expect("db lock");
            conn.query_row(
                "SELECT correlation_id FROM flow_executions WHERE request_id = ?1",
                rusqlite::params![run_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .expect("the run wrote a flow_executions row")
        };

        assert!(
            run_row.is_some(),
            "the run row must carry the correlation id, not NULL"
        );
        assert_eq!(
            run_row, audit_correlation,
            "the audit entry and the run row of ONE execution must carry the \
             same correlation id - otherwise the audit entry links to nothing"
        );

        // `start` publishes a PROCESS-WIDE log that outlives this test, and the
        // events database goes away with `events_dir` at the end of it. Stopping
        // the subscribers puts the process back where it was: `attach_scope`
        // answers `false`, `begin_run` hands its binding straight back, and no
        // later test's run writes into a directory that no longer exists.
        crate::events::progress_log::stop();
        drop(events_dir);
    }

    /// The copy site in `make_context` - all five provenance fields reach the
    /// context the adapters see.
    #[test]
    fn make_context_propagates_provenance_from_meta() {
        let factory = stub_context_factory();
        let mut meta = FlowRequestMeta::new(
            "req-prov",
            FlowOrigin::Api,
            FlowActor::api_key("key-42", Some("user-7".to_string())),
        );
        meta.correlation_id = Some("corr-9".into());
        let ctx = factory.make_context(&meta, RunDescriptor::default());
        assert_eq!(ctx.origin, FlowOrigin::Api);
        assert_eq!(ctx.actor_kind, ActorKind::ApiKey);
        assert_eq!(ctx.actor_id.as_deref(), Some("key-42"));
        assert_eq!(ctx.actor_user_id.as_deref(), Some("user-7"));
        assert_eq!(ctx.correlation_id.as_deref(), Some("corr-9"));
        // A service key stays a service key: `actor_user_id` is the binding the
        // server resolved while verifying the key, and nothing downstream may
        // invent one. Sub-flow inheritance of these values is covered by
        // `subflow_runner::tests` against the real `SubflowRunner::prepare`.
        assert_eq!(
            ctx.actor(),
            FlowActor::api_key("key-42", Some("user-7".to_string()))
        );
    }

    /// The slugs are a wire contract: the event log stores them and the UI
    /// filters on them, so a rename silently breaks stored history.
    ///
    /// Driven by [`all_flow_origins`] / [`all_actor_kinds`] and asserted through
    /// exhaustive, wildcard-free matches, so a variant cannot reach the wire
    /// without its spelling being written down HERE, where changing it is
    /// visibly a wire change. The list this test used to carry silently omitted
    /// `Dashboard` and `Meeting`.
    #[test]
    fn provenance_slugs_are_stable_wire_spellings() {
        for origin in all_flow_origins() {
            let slug = match origin {
                FlowOrigin::Chat => "chat",
                FlowOrigin::Dashboard => "dashboard",
                FlowOrigin::Project => "project",
                FlowOrigin::CodeStudio => "code_studio",
                FlowOrigin::Api => "api",
                FlowOrigin::Addon => "addon",
                FlowOrigin::Camera => "camera",
                FlowOrigin::Meeting => "meeting",
                FlowOrigin::Scheduler => "scheduler",
                FlowOrigin::Mesh => "mesh",
                FlowOrigin::Agent => "agent",
                FlowOrigin::System => "system",
                FlowOrigin::Bus => "bus",
                FlowOrigin::Process => "process",
            };
            assert_eq!(origin.as_str(), slug);
        }
        for kind in all_actor_kinds() {
            let slug = match kind {
                ActorKind::User => "user",
                ActorKind::ApiKey => "api_key",
                ActorKind::Addon => "addon",
                ActorKind::System => "system",
            };
            assert_eq!(kind.as_str(), slug);
        }
    }

    #[test]
    fn registry_includes_all_node_types() {
        let r = build_registry(
            Arc::new(parking_lot::RwLock::new(None)),
            Arc::new(parking_lot::RwLock::new(None)),
        );
        let types: std::collections::BTreeSet<&str> = r.registered_types().into_iter().collect();
        for expected in [
            "trigger",
            "output",
            "condition",
            "pii_filter",
            "tts_clean",
            "stt",
            "tts",
            "embeddings",
            "vector",
            "memory",
            "conversation_history",
            "persist_turn",
            "session_context",
            "speaker_context",
            "llm",
            "sentence_buffer",
            "agent_context",
            "tool_exec",
            "agent_router",
            "compact_context",
            "subflow",
            "loop",
            "map",
            "agent",
            "ask_user",
            "spawn",
            "await_subagents",
            "subagent_status",
            "interval",
            "critic_gate",
            "task_gate",
            // Registered without the `graph` feature as well - the seeded RAG
            // ingest flow names it, so its adapter must resolve in every build.
            "graph_extract",
            "graph_conflicts",
            "graph_fact_vectors",
            "flow_result",
            // Code Studio (§16.4).
            "workspace_context",
            "patch_review",
            "exec_command",
            "delegate_cli",
        ] {
            assert!(types.contains(expected), "missing adapter '{expected}'");
        }
        assert!(r.llm().is_some(), "LLM typed accessor must be wired");
        // Streaming-aware adaptery dostępne też w streaming slot rejestru.
        for streaming in ["pii_filter", "tts", "tts_clean", "sentence_buffer"] {
            assert!(
                r.streaming_adapter(streaming).is_some(),
                "{streaming} must be registered in streaming slot"
            );
        }
    }

    #[test]
    fn wrap_blocking_as_stream_emits_text_payload() {
        use crate::flow_engine::envelope::{FinishReason, FlowEnvelope, FlowValue, TokenUsage};
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Text("hello world".into());
        let outcome = FlowExecutionOutcome {
            final_envelope: env,
            trace: Vec::new(),
            usage: TokenUsage {
                prompt_tokens: 5,
                completion_tokens: 7,
                total_tokens: 12,
            },
            model: None,
            perf: None,
            finish_reason: FinishReason::Stop,
            total_latency_ms: 42,
            error: None,
        };
        let blobs: Arc<dyn BlobStore> =
            Arc::new(crate::flow_engine::blob_store::InMemoryBlobStore::new());
        let exec = wrap_blocking_as_stream(outcome, blobs);
        let collected: Vec<EnvelopeDelta> = futures::executor::block_on(async {
            use futures::StreamExt;
            exec.stream
                .filter_map(|r| async move { r.ok() })
                .collect()
                .await
        });
        assert_eq!(collected.len(), 1);
        let EnvelopeDelta::Llm(chunk) = &collected[0] else {
            panic!("expected Llm variant");
        };
        assert_eq!(chunk.text_delta, "hello world");
        assert_eq!(chunk.finish_reason, Some(FinishReason::Stop));
        assert_eq!(chunk.usage.as_ref().unwrap().total_tokens, 12);
    }

    #[test]
    fn wrap_blocking_as_stream_serializes_non_text_payload_as_json() {
        use crate::flow_engine::envelope::{FinishReason, FlowEnvelope, FlowValue, TokenUsage};
        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Embedding(vec![0.5, 0.25]);
        let outcome = FlowExecutionOutcome {
            final_envelope: env,
            trace: Vec::new(),
            usage: TokenUsage::default(),
            model: None,
            perf: None,
            finish_reason: FinishReason::Stop,
            total_latency_ms: 0,
            error: None,
        };
        let blobs: Arc<dyn BlobStore> =
            Arc::new(crate::flow_engine::blob_store::InMemoryBlobStore::new());
        let exec = wrap_blocking_as_stream(outcome, blobs);
        let collected: Vec<EnvelopeDelta> = futures::executor::block_on(async {
            use futures::StreamExt;
            exec.stream
                .filter_map(|r| async move { r.ok() })
                .collect()
                .await
        });
        assert_eq!(collected.len(), 1);
        let EnvelopeDelta::Llm(chunk) = &collected[0] else {
            panic!("expected Llm variant");
        };
        // Parytet z flow_outcome_to_chat_response - Embedding leci jako JSON
        assert!(
            chunk.text_delta.contains("0.5"),
            "expected JSON serialization, got: {}",
            chunk.text_delta
        );
    }

    /// Krok 5: blocking flow który zwraca FlowValue::Audio (np. synthetic
    /// TTS) musi wyjść jako EnvelopeDelta::Audio z prawdziwymi bajtami,
    /// nie jako JSON-z-blob_ref. Wrapper fetchuje BlobStore przed emitem.
    #[test]
    fn wrap_blocking_as_stream_fetches_audio_blob() {
        use crate::flow_engine::blob_store::InMemoryBlobStore;
        use crate::flow_engine::envelope::{FinishReason, FlowEnvelope, FlowValue, TokenUsage};

        let blobs = Arc::new(InMemoryBlobStore::new());
        let bytes = vec![0xDE, 0xAD, 0xBE, 0xEF];
        let blob_ref =
            futures::executor::block_on(blobs.put(bytes.clone(), "audio/wav")).expect("put");

        let mut env = FlowEnvelope::empty();
        env.payload = FlowValue::Audio {
            blob_ref,
            mime: "audio/wav".into(),
            sample_rate: Some(22_050),
        };
        let outcome = FlowExecutionOutcome {
            final_envelope: env,
            trace: Vec::new(),
            usage: TokenUsage::default(),
            model: None,
            perf: None,
            finish_reason: FinishReason::Stop,
            total_latency_ms: 0,
            error: None,
        };
        let blobs_dyn: Arc<dyn BlobStore> = blobs;
        let exec = wrap_blocking_as_stream(outcome, blobs_dyn);
        let collected: Vec<EnvelopeDelta> = futures::executor::block_on(async {
            use futures::StreamExt;
            exec.stream
                .filter_map(|r| async move { r.ok() })
                .collect()
                .await
        });
        assert_eq!(collected.len(), 1);
        let EnvelopeDelta::Audio(chunk) = &collected[0] else {
            panic!("expected Audio variant, got {:?}", collected[0].kind());
        };
        assert_eq!(chunk.bytes_delta, bytes);
        assert_eq!(chunk.mime, "audio/wav");
        assert_eq!(chunk.sample_rate, Some(22_050));
        assert_eq!(chunk.finish_reason, Some(FinishReason::Stop));
    }

    // -------------------------------------------------------------------
    // Save-path `bus_consume` config validation (PLAN §6.3)
    // -------------------------------------------------------------------

    const TEST_BUS_INSTANCE: &str = "tentabus-aaaaaaaa";

    /// The REAL save-path object, built the way `dispatch::handlers`' own
    /// save-validation tests build it: `AppState::for_test` wires a `Router`
    /// WITH a DB, so `flow_dispatcher()` is `Some` and `validate_flow` can run
    /// its DB-backed instance lookup instead of being skipped.
    fn save_validation_fixture() -> (Arc<crate::dispatch::state::AppState>, Arc<FlowDispatcher>) {
        let state = crate::dispatch::state::AppState::for_test();
        let dispatcher = state
            .router
            .flow_dispatcher()
            .expect("AppState::for_test builds a Router with a DB")
            .clone();
        (state, dispatcher)
    }

    /// Minimal `addons` row for an installed TentaBus instance - the shape
    /// `repository::list_package_instances` reads. Without it
    /// `validate_bus_instances` rejects the flow first and the config check
    /// under test is never reached.
    fn install_bus_instance(state: &Arc<crate::dispatch::state::AppState>) {
        let conn = state.db.write().expect("db lock");
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, package_id, is_enabled) \
             VALUES (?1, ?1, '1.0.0', 'tentabus', 1)",
            rusqlite::params![TEST_BUS_INSTANCE],
        )
        .expect("seed bus instance row");
    }

    /// `bus_consume` -> `bus_transform` (not `output`): `bus_consume`'s
    /// `message` port is `FlowDataType::Json` and `bus_transform`'s `in` port
    /// is `Any`, while every `output` input port is typed for a specific
    /// modality - an edge into `output` would fail R8 port-type validation
    /// before any bus-specific check ran.
    /// A document whose graph branch runs for hours against a remote model
    /// was failed by the flat 1 h backstop while each of its blocks was still
    /// inside the budget it declares.
    #[test]
    fn the_backstop_covers_the_budgets_the_blocks_declare() {
        let flow = |nodes: serde_json::Value| -> FlowDefinition {
            serde_json::from_value(serde_json::json!({"nodes": nodes, "edges": []}))
                .expect("fixture parses as a FlowDefinition")
        };
        let plain = flow(serde_json::json!([
            {"id": "a", "type": "llm", "config": {}},
            {"id": "b", "type": "llm", "config": {}}
        ]));
        assert_eq!(flow_backstop(&plain).as_secs(), FLOW_BACKSTOP_SECS);

        let ingest = flow(serde_json::json!([
            {"id": "g", "type": "graph_extract", "config": {"timeout_secs": 21600}},
            {"id": "c", "type": "graph_conflicts", "config": {"timeout_secs": 7200}},
            {"id": "v", "type": "graph_fact_vectors", "config": {"timeout_secs": 3600}},
            {"id": "e", "type": "embeddings", "config": {}}
        ]));
        assert_eq!(
            flow_backstop(&ingest).as_secs(),
            2 * 86_400 + 3600,
            "the graph blocks bound each model call, so only the ceiling counts for them"
        );

        let small = flow(serde_json::json!([
            {"id": "x", "type": "exec_command", "config": {"timeout_secs": 30}}
        ]));
        assert_eq!(
            flow_backstop(&small).as_secs(),
            FLOW_BACKSTOP_SECS,
            "a short declared budget never shortens the backstop"
        );
    }

    fn bus_consume_flow(consume_config: serde_json::Value) -> FlowDefinition {
        let json = serde_json::json!({
            "nodes": [
                {"id": "c", "type": "bus_consume", "config": consume_config},
                {"id": "t", "type": "bus_transform", "config": {
                    "instance_id": TEST_BUS_INSTANCE, "expression": "payload"
                }}
            ],
            "edges": [
                {"from": "c", "to": "t", "from_port": "message", "to_port": "in"}
            ]
        });
        serde_json::from_value(json).expect("fixture parses as a FlowDefinition")
    }

    /// `commit_mode: "explicit"` has no commit path in a flow - no node
    /// commits offsets - so `bus::reactor::build_subscriptions` refuses to
    /// build the subscription. Rejecting it there ALONE would leave the flow
    /// stored and listed as active while never consuming anything, the only
    /// signal being one `tracing::warn` per reconcile cycle in the server
    /// log, so the save itself has to fail.
    #[test]
    fn save_validation_rejects_explicit_commit_mode_on_a_bus_consume_node() {
        let (state, dispatcher) = save_validation_fixture();
        install_bus_instance(&state);
        let def = bus_consume_flow(serde_json::json!({
            "instance_id": TEST_BUS_INSTANCE,
            "topic": "orders.raw",
            "group": "g1",
            "commit_mode": "explicit"
        }));
        let err = dispatcher
            .validate_flow(&def)
            .expect_err("commit_mode 'explicit' must not pass flow save validation");
        assert!(
            matches!(
                &err,
                FlowSaveValidationError::BusConsumeConfig { node_id, .. }
                    if node_id.as_str() == "c"
            ),
            "expected BusConsumeConfig on node 'c', got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("explicit"), "error must name the value: {msg}");
        assert!(
            msg.contains("auto_after_success") && msg.contains("at_most_once"),
            "error must name the supported modes: {msg}"
        );
    }

    /// The same save-path parse also catches the other `ConsumeConfig`
    /// mistakes the reactor would otherwise skip-and-warn on - this one is a
    /// subscription addressing no topic.
    #[test]
    fn save_validation_rejects_a_bus_consume_node_without_a_topic() {
        let (state, dispatcher) = save_validation_fixture();
        install_bus_instance(&state);
        let def = bus_consume_flow(serde_json::json!({
            "instance_id": TEST_BUS_INSTANCE,
            "group": "g1"
        }));
        let err = dispatcher
            .validate_flow(&def)
            .expect_err("a bus_consume node with no topic must not save");
        let msg = err.to_string();
        assert!(msg.contains("topic"), "error must name the field: {msg}");
    }

    /// The two modes the reactor can actually honour still save.
    #[test]
    fn save_validation_accepts_the_supported_commit_modes() {
        let (state, dispatcher) = save_validation_fixture();
        install_bus_instance(&state);
        for mode in ["auto_after_success", "at_most_once"] {
            let def = bus_consume_flow(serde_json::json!({
                "instance_id": TEST_BUS_INSTANCE,
                "topic": "orders.raw",
                "group": "g1",
                "commit_mode": mode
            }));
            dispatcher
                .validate_flow(&def)
                .unwrap_or_else(|e| panic!("commit_mode '{mode}' must save, got: {e}"));
        }
    }
}

#[cfg(test)]
mod sla_tests;
