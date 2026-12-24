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
use crate::error::CoreError;
use crate::external_services::{ExternalServices, ExternalServicesSlot};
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
use crate::flow_engine::envelope::{FlowEnvelope, FlowExecutionOutcome, FlowValue};
use crate::flow_engine::executor::{
    execute_blocking, execute_direct_blocking, execute_direct_streaming, execute_streaming,
    outcome_as_stream, StreamingExecution,
};
use crate::flow_engine::node_adapter::{AdapterRegistry, ExecutionContext, NodeAdapter, UsageSink};
use crate::flow_engine::node_adapters::{
    data_watch, external_service, fhir_resource, files, hl7_message, send_email, settings::SettingsError, AgentContextNodeAdapter, AgentNodeAdapter, AgentRouterNodeAdapter, AskUserNodeAdapter,
    AwaitSubagentsNodeAdapter, CameraAlertNodeAdapter, CameraVerdictNodeAdapter, ChunkNodeAdapter,
    CombineNodeAdapter, CompactContextNodeAdapter, ConditionNodeAdapter,
    ConversationHistoryNodeAdapter, CriticGateNodeAdapter, DelegateCliNodeAdapter,
    DocumentMergeNodeAdapter, DocumentParseNodeAdapter, DocumentRouterNodeAdapter,
    EmbedChunksNodeAdapter, EmbeddingsNodeAdapter, ExcelExtractNodeAdapter, ExecCommandNodeAdapter,
    ExternalServiceNodeAdapter, FhirResourceNodeAdapter, FileNodeAdapter,
    GraphicElementsNodeAdapter, Hl7MessageNodeAdapter, IntervalNodeAdapter, LlmNodeAdapter,
    LoopNodeAdapter, MapNodeAdapter, MemoryNodeAdapter, OcrNodeAdapter, OcrPagesNodeAdapter,
    OnSubagentCompleteNodeAdapter, OutputNodeAdapter, PageDetectNodeAdapter,
    PageDetectPagesNodeAdapter, PatchReviewNodeAdapter, PdfRasterizeNodeAdapter,
    PersistTurnNodeAdapter, PiiFilterNodeAdapter, PlatformSwitchNodeAdapter,
    PptxExtractNodeAdapter, KnowledgeSearchNodeAdapter, RagAccumulateNodeAdapter,
    RagFinalizeNodeAdapter, RagFollowupNodeAdapter, RagQuerySeedNodeAdapter, RerankerNodeAdapter, SessionContextNodeAdapter, SpawnNodeAdapter,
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
use crate::flow_engine::step_trial::{StepTrial, LONGEST_PAUSE};
use crate::flow_engine::subflow_runner::{SubflowRunner, SubflowRunnerSlot};
use crate::flow_engine::types::{FlowDefinition, FlowNode};
use crate::flow_engine::validation::{self, FlowValidationError};
use crate::metrics::traffic::{self, TrafficKind};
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
    #[error("data_protection.{0}")]
    Protection(&'static str),
    #[error("flow {flow_id} ACL denied for user")]
    Denied { flow_id: String },
    /// The database did not say whether the person may run this, so nothing
    /// was started. Not a refusal: the same request may pass later.
    #[error("{}", crate::error::CoreError::RightsUnreadable)]
    RightsUnreadable,
    #[error("flow {flow_id} compile failed: {msg}")]
    CompileFailed { flow_id: String, msg: String },
    /// The stored graph is not the one a person agreed to run, so nothing was
    /// started. The text starts with the stable code `flow.changed`.
    #[error("flow.changed: flow {flow_id} is not the saved graph that was confirmed")]
    GraphChanged { flow_id: String },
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
            Some(crate::error::CoreError::DataProtection { reason }) => {
                DispatchError::Protection(reason)
            }
            Some(crate::error::CoreError::SttServiceUnavailable) => {
                DispatchError::SttServiceUnavailable
            }
            Some(crate::error::CoreError::RightsUnreadable) => DispatchError::RightsUnreadable,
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
    /// A `condition` rule that can never decide: an operator the block does
    /// not know, a pattern that does not compile, an order against something
    /// that is neither a number nor a date.
    #[error("node '{node_id}': {error}")]
    ConditionRule {
        node_id: String,
        error: crate::flow_engine::node_adapters::condition::RuleError,
    },
    /// A CEL expression that cannot run: `unknown_name` is the name it reads
    /// that no flow has, otherwise the text does not parse.
    #[error("node '{node_id}': {key}: {detail}")]
    Expression {
        node_id: String,
        key: String,
        expression: String,
        unknown_name: Option<String>,
        detail: String,
    },
    #[error("node '{node_id}': {detail}")]
    ProtectionConfig { node_id:String,detail:String },
    /// A block whose settings no message could make work.
    #[error("node '{node_id}': {error}")]
    BlockSettings { node_id: String, error: SettingsError },
    /// A `combine` block whose inputs cannot become the fields of one document.
    #[error("node '{node_id}': {error}")]
    CombineFields {
        node_id: String,
        error: crate::flow_engine::node_adapters::combine::FieldsError,
    },
    /// A block points at a prompt, or a version of it, this server does not have.
    #[error("node '{node_id}': the {} does not exist", if *.version { "chosen version of its prompt" } else { "prompt it points at" })]
    PromptGone { node_id: String, version: bool },
    #[error("the prompts of the flow could not be read: {0}")]
    PromptsUnread(String),
}

/// Refuses a flow that would stop at its first run, because a prompt it points at
/// was deleted or never reached this server.
fn validate_prompts(db: &DbPool, def: &FlowDefinition) -> Result<(), FlowSaveValidationError> {
    for node in &def.nodes {
        for reference in crate::prompts::usage::references(&node.config) {
            let gone = |version| FlowSaveValidationError::PromptGone {
                node_id: node.id.clone(),
                version,
            };
            let unread = |e: anyhow::Error| FlowSaveValidationError::PromptsUnread(e.to_string());
            let prompt = crate::prompts::store::resolve(db, &reference.prompt)
                .map_err(unread)?
                .ok_or_else(|| gone(false))?;
            if let Some(version) = &reference.version_id {
                crate::prompts::store::version(db, &prompt.id, version)
                    .map_err(unread)?
                    .ok_or_else(|| gone(true))?;
            }
        }
    }
    Ok(())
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

/// The CEL expressions in a node's config, by config key, with the names each
/// one may read besides [`EXPRESSION_ROOTS`]. A key `input_mapping` computes
/// is left out: its stored text never runs.
fn node_expressions(node: &FlowNode) -> Vec<(String, &str, &'static [&'static str])> {
    let mut found: Vec<(String, &str, &'static [&'static str])> = Vec::new();
    let mapped = node.config.get("input_mapping").and_then(|v| v.as_object());
    let own: &[(&str, &'static [&'static str])] = match node.node_type.as_str() {
        "condition" | "bus_transform" => &[("expression", &[])],
        "bus_publish" => &[("key", &[]), ("headers", &[])],
        "external_service" => &[
            ("path_params", &[external_service::CALLBACK_URL]),
            ("query", &[external_service::CALLBACK_URL]),
            ("headers", &[external_service::CALLBACK_URL]),
            ("body_fields", &[external_service::CALLBACK_URL]),
        ],
        "loop" => &[("until", &["iteration"])],
        "map" => &[("items", &[])],
        _ => &[],
    };
    let computed = |key: &str| mapped.is_some_and(|mapping| mapping.contains_key(key));
    let sources = own
        .iter()
        .copied()
        .filter(|(key, _)| !computed(key))
        .chain([("input_mapping", &[] as &[&str]), ("output_mapping", &[])]);
    for (key, extra) in sources {
        match node.config.get(key) {
            Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                found.push((key.to_string(), text, extra));
            }
            Some(serde_json::Value::Object(entries)) => {
                found.extend(entries.iter().filter_map(|(name, text)| {
                    Some((format!("{key}.{name}"), text.as_str()?, extra))
                }));
            }
            _ => {}
        }
    }
    match node.node_type.as_str() {
        hl7_message::NODE_TYPE => found.extend(hl7_message::expressions(&node.config)),
        fhir_resource::NODE_TYPE => found.extend(fhir_resource::expressions(&node.config)),
        files::NODE_TYPE => found.extend(files::expressions(&node.config)),
        _ => {}
    }
    found
}

/// What every flow expression can read.
const EXPRESSION_ROOTS: [&str; 4] = ["payload", "vars", "meta", "artifacts"];

/// Refuses at SAVE a rule or an expression no message could ever satisfy, so
/// the author hears about it instead of the messages quietly going the wrong
/// way. Not part of `validation::validate` for the same reason as
/// [`validate_bus_consume_configs`]: a flow already stored must still load.
fn validate_rules_and_expressions(def: &FlowDefinition) -> Result<(), FlowSaveValidationError> {
    use crate::flow_engine::expr;
    use crate::flow_engine::node_adapters::combine;
    for node in &def.nodes {
        if node.node_type == "condition" {
            crate::flow_engine::node_adapters::condition::check_rule(&node.config).map_err(
                |error| FlowSaveValidationError::ConditionRule {
                    node_id: node.id.clone(),
                    error,
                },
            )?;
        }
        if node.node_type == combine::NODE_TYPE {
            combine::check_fields(def, node).map_err(|error| {
                FlowSaveValidationError::CombineFields {
                    node_id: node.id.clone(),
                    error,
                }
            })?;
        }
        for (key, expression, extra) in node_expressions(node) {
            let known: Vec<&str> = EXPRESSION_ROOTS.iter().chain(extra).copied().collect();
            let refusal = match expr::unknown_name(expression, &known) {
                Ok(None) => continue,
                Ok(Some(name)) => (format!("nothing is called '{name}' here"), Some(name)),
                Err(error) => (error.cause, None),
            };
            return Err(FlowSaveValidationError::Expression {
                node_id: node.id.clone(),
                key,
                expression: expression.to_string(),
                detail: refusal.0,
                unknown_name: refusal.1,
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
    pub(crate) lineage: Option<crate::compliance::governance::jobs::Lineage>,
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
    /// The call must be served by the model it names, through that model's
    /// own targets: no generic local fallback when it resolves to nothing
    /// live. Set by an entry point (dictation), never from request content.
    pub exact_model: bool,
    /// What the task register calls this one call when the kind of its request would mislead,
    /// as a chat request that builds a knowledge graph does. A flow it reaches names its own.
    pub(crate) task_kind: Option<&'static str>,
    /// Nested model calls retain the source run's payload restrictions.
    pub(crate) private_documents:
        Option<std::sync::Arc<crate::flow_engine::node_adapter::DocumentInput>>,
}

impl CallProvenance {
    pub fn new(origin: FlowOrigin, actor: FlowActor) -> Self {
        Self {
            origin,
            actor,
            org_id: None,
            nested_in_run: false,
            exact_model: false,
            task_kind: None,
            private_documents: None,
            lineage: None,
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
            exact_model: false,
            task_kind: None,
            private_documents: None,
            lineage: None,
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

/// What a run of a pinned graph counts its traffic under
/// (`FlowDefinition::stats_binding`); empty for a graph that does not parse,
/// which does not run either.
fn pinned_binding(snapshot: &PinnedFlowSnapshot) -> String {
    serde_json::from_str::<crate::flow_engine::types::FlowDefinition>(&snapshot.graph_json)
        .map(|definition| definition.stats_binding())
        .unwrap_or_default()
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
    /// See `UserContext::from_settings`.
    pub from_settings: bool,
    /// RAG E1.0 - tożsamość addona-callera (== instance_id) przeprowadzona z
    /// `CallerContext.addon_id` przez executor. `Some` tylko dla flow wyzwolonego
    /// przez addon JAKO MODEL; `None` dla /v1 user / kamera / agent. `make_context`
    /// kopiuje to do `ExecutionContext.addon_id`.
    pub addon_id: Option<String>,
    /// RAG E1.0 - organizacja-właściciel (`CallerContext.org_id`). `None` =>
    /// domyślny tenant rozwiązywany przy użyciu. Kopiowane do `ExecutionContext.org_id`.
    pub org_id: Option<String>,
    /// The knowledge source of this call - see `ExecutionContext::knowledge`.
    /// Only the entry point that checked access sets it; it is a field, not a
    /// key in `options`/meta, so neither a caller addon nor a node can name it.
    pub knowledge: Option<Arc<crate::services::knowledge::KnowledgeScope>>,
    /// §2.5 - where this request entered the system. Minted by the entry point
    /// after authorization. A separate field, not a `meta` key, for the same
    /// reason as `knowledge`: `envelope.meta` is writable by every node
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
    /// See `CallProvenance::exact_model`.
    pub exact_model: bool,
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
    /// Told the run's id once the run is on the Events log.
    pub run_recorded: Option<crate::flow_engine::progress_broker::RunRecorded>,
    /// See `ExecutionContext::trial`. Such a run always executes block by block,
    /// a flow that could stream its answer included.
    pub trial: Option<Arc<StepTrial>>,
}

/// Maps a refused block access to the dispatch error a caller already handles:
/// a definite refusal is `Denied`, "cannot tell" is `Internal`.
fn process_block_denial(flow_id: &str, error: BlockAccessError) -> DispatchError {
    match error {
        BlockAccessError::NotAllowed
        | BlockAccessError::ModelDenied
        | BlockAccessError::ServiceDenied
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
            from_settings: false,
            addon_id: None,
            knowledge: None,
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
            exact_model: false,
            settle: Arc::default(),
            bus_source: None,
            progress_scope_override: None,
            run_recorded: None,
            trial: None,
        }
    }

    /// The person the run is made for.
    pub fn act_for(&mut self, user: crate::auth::acl::UserContext) {
        self.user_id = Some(user.user_id);
        self.user_role = Some(user.role);
        self.org_id = user.org_id;
        self.from_settings = user.from_settings;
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
    /// The list of external services, shared with the `external_service` block.
    external_services: ExternalServicesSlot,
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
    /// node's global one.
    sla: parking_lot::RwLock<&'static SlaRegistry>,
}

/// Pre-zbudowane Arc'i wszystkich capability dispatcherów + clock + blobs.
/// `make_context` klonuje je do nowego `ExecutionContext` per request.
struct ContextFactory {
    evidence:Option<(DbPool,crate::services::runtime::resolver::LocalNodeIdProvider)>,
    clock: Arc<dyn Clock>,
    blobs: Arc<dyn BlobStore>,
    vectors: Arc<crate::services::vector::NamespaceManager>,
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
            passages: Default::default(),
            releases: Default::default(),
            evidence: self.evidence.as_ref().map(|(db,local)|(db.clone(),local())),
            request_id: meta.request_id.clone(),
            execution_id: 0,
            flow_id: String::new(),
            settle: meta.settle.clone(),
            parent_execution_id: None,
            light: false,
            session_id: meta.session_id.clone(),
            user_id: meta.user_id.clone(),
            user_role: meta.user_role.clone(),
            addon_id: meta.addon_id.clone(),
            org_id: meta.org_id.clone(),
            knowledge: meta.knowledge.clone(),
            // A set is bound only by an agent's knowledge tool to the flow it
            // runs; no entry point starts a run over several sources.
            knowledge_set: None,
            origin: meta.origin,
            actor_kind: meta.actor_kind,
            actor_id: meta.actor_id.clone(),
            actor_user_id: meta.actor_user_id.clone(),
            correlation_id: meta.correlation_id.clone(),
            deadline: meta.deadline,
            deadline_extension_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            cancel_token: meta.cancel_token.clone(),
            trial: meta.trial.clone(),
            subflow_depth: meta.flow_depth,
            subflow_visited: Arc::new(Vec::new()),
            nested_agent: false,
            asked_by_model: false,
            exact_model: meta.exact_model,
            initial_envelope: Arc::new(FlowEnvelope::empty()),
            clock: self.clock.clone(),
            blobs: self.blobs.clone(),
            vectors: self.vectors.clone(),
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
            progress: match &meta.progress_sink {
                Some(sink) => Arc::new(crate::flow_engine::dispatchers::progress::RunProgress {
                    sink: sink.clone(),
                    settle: meta.settle.clone(),
                }),
                None => Arc::new(NoopProgress),
            },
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

        let prompts: Arc<dyn PromptStore> = Arc::new(PromptsImpl::new(db.clone()));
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

        let ctx_factory = Arc::new(ContextFactory {
            evidence:Some((db.clone(),local_node_id.clone())),
            clock,
            blobs: ctx_blobs,
            vectors,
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
        let external_services = ExternalServicesSlot::default();
        let registry = Arc::new(build_registry(
            agent_service.clone(),
            subflow_runner.clone(),
            external_services.clone(),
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
            external_services,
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
        for node in &def.nodes {
            if node.node_type=="data_protection"{
                crate::flow_engine::node_adapters::data_protection::validate(node)
                    .map_err(|error|FlowSaveValidationError::ProtectionConfig{node_id:node.id.clone(),detail:error.to_string()})?;
            }
        }
        validate_bus_consume_configs(def)?;
        let sends_letters = def.nodes.iter().any(|node| node.node_type == send_email::NODE_TYPE);
        // Without a server, or when it cannot be read now, the run tells of it.
        let mail_server = sends_letters
            .then(|| crate::services::mail::server(&self.db).ok().flatten())
            .flatten();
        for node in &def.nodes {
            let checked = match node.node_type.as_str() {
                external_service::NODE_TYPE => {
                    external_service::Settings::parse(&node.config).map(|_| ())
                }
                hl7_message::NODE_TYPE => hl7_message::check_settings(&node.config),
                data_watch::NODE_TYPE => data_watch::check_settings(&node.config),
                fhir_resource::NODE_TYPE => fhir_resource::check_settings(&node.config),
                files::NODE_TYPE => files::check_settings(&node.config),
                send_email::NODE_TYPE => {
                    send_email::check_settings(&node.config, mail_server.as_ref())
                }
                _ => continue,
            };
            checked.map_err(|error| FlowSaveValidationError::BlockSettings {
                node_id: node.id.clone(),
                error,
            })?;
        }
        validate_prompts(&self.db, def)?;
        validate_rules_and_expressions(def)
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
            let asking = acl::UserContext::new(user_id, &account.role);
            match acl::admit_model(Some(&self.db), Some(&asking), model) {
                Ok(()) => {}
                Err(CoreError::NoRight { .. }) => return Err(BlockAccessError::ModelDenied),
                Err(_) => return Err(BlockAccessError::Unavailable),
            }
        }
        if node_type == external_service::NODE_TYPE {
            let services = self.external_services().ok_or(BlockAccessError::Unavailable)?;
            let service_id = config["service_id"].as_str().unwrap_or_default();
            let initiator =
                acl::Principal::User { user_id: account.id.clone(), role: account.role.clone() };
            match services.granted(service_id, &initiator) {
                Ok(true) => {}
                Ok(false) => return Err(BlockAccessError::ServiceDenied),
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
        let user = crate::auth::acl::UserContext::new(user_id, "");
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
                | BlockAccessError::ModelDenied
                | BlockAccessError::ServiceDenied),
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

    /// The services flows may call. Set once at startup: their secrets need the
    /// node's cipher, which the dispatcher does not have.
    pub fn set_external_services(&self, services: Arc<ExternalServices>) {
        *self.external_services.write() = Some(services);
    }

    pub fn external_services(&self) -> Option<Arc<ExternalServices>> {
        self.external_services.read().clone()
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
                self.admit_flow(&cached.flow.id, Some(model_name), &meta)?;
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
                self.admit_direct(model_name, &meta)?;
                self.run_direct_blocking(service_type, model_name, modality, initial, meta)
                    .await
            }
            ResolvedFlow::CompileFailed => Err(DispatchError::CompileFailed {
                flow_id: String::new(),
                msg: format!("user-defined flow for '{model_name}/{service_type}'"),
            }),
        }
    }

    /// Runs only the TentaGraf branch of the ingest flow of `model_name`
    /// (`CompiledFlow::graph_branch`) for a document whose fragments are in the
    /// index. `stored` stands in for the answer of the flow's `store`. A model
    /// without an ingest flow has no such branch, so there is nothing to fall
    /// back to.
    pub async fn dispatch_graph_branch(
        &self,
        model_name: &str,
        stored: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<FlowExecutionOutcome, DispatchError> {
        let failed = |flow_id: &str, msg: String| DispatchError::CompileFailed {
            flow_id: flow_id.to_string(),
            msg,
        };
        let cache_key = format!("{model_name}:ingest:document");
        let ResolvedFlow::Found(cached) = self
            .resolve_cached(&cache_key, model_name, "ingest", "document")
            .await
            .map_err(DispatchError::from)?
        else {
            return Err(failed("", format!("no usable ingest flow for '{model_name}'")));
        };
        self.admit_flow(&cached.flow.id, Some(model_name), &meta)?;
        let branch = cached
            .compiled
            .graph_branch()
            .map_err(|e| failed(&cached.flow.id, e.to_string()))?;
        self.run_blocking(
            Arc::new(branch),
            stored,
            meta,
            RunDescriptor::resolved(model_name, "ingest", "document"),
            None,
        )
        .await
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
        self.admit_flow(&flow_id, None, &meta)?;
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
        self.authorize_flow_run(flow_id, user_id, org_id, FlowOrigin::Dashboard)
    }

    /// A run nobody watches, with the rights `user_id` has at this moment. The
    /// user is also its actor: the blocks ask for the rights of the actor, and
    /// one of the system would have none, or too many.
    pub fn authorize_flow_run(
        &self,
        flow_id: &str,
        user_id: &str,
        org_id: &str,
        origin: FlowOrigin,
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
        let mut meta = FlowRequestMeta::new(
            uuid::Uuid::new_v4().to_string(),
            origin,
            FlowActor::user(user_id),
        );
        meta.user_id = Some(account.id);
        meta.user_role = Some(account.role);
        meta.org_id = Some(org_id.to_owned());
        self.admit_flow(&flow.id, None, &meta)?;
        // Such a run is an AI run like any other: it goes on the Events log
        // under its own run id and the organisation it works in.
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
            .admit_run(
                &compiled.flow_id,
                &compiled.stats_binding,
                &mut meta,
                AdmitOrigin::Background,
            )
            .await?;
        // A harness flow is named outright by the run manager, so the only
        // descriptor fact this run has is the flow that executes.
        let ctx = self.ctx_factory.make_context(
            &meta,
            RunDescriptor::default()
                .with_flow(&compiled.flow_id)
                .with_binding(compiled.stats_binding.clone()),
        );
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
    ///
    /// `confirmed_graph` is the SHA-256 of the graph a person agreed to run. It is
    /// compared with the very text compiled below, so a save made between the
    /// consent and the start cannot slip another graph in.
    pub async fn dispatch_by_flow_id_streaming(
        &self,
        flow_id: String,
        confirmed_graph: Option<&str>,
        initial: FlowEnvelope,
        meta: FlowRequestMeta,
    ) -> std::result::Result<StreamingExecution, DispatchError> {
        use sha2::{Digest, Sha256};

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
        self.admit_flow(&flow_id, None, &meta)?;
        if confirmed_graph.is_some_and(|confirmed| {
            confirmed != hex::encode(Sha256::digest(flow.flow_json.as_bytes()))
        }) {
            return Err(DispatchError::GraphChanged { flow_id });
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
        if !compiled.is_streaming || meta.trial.is_some() {
            let outcome = self
                .run_blocking(compiled, initial, meta, RunDescriptor::default(), None)
                .await?;
            return Ok(outcome_as_stream(outcome, self.blobs()));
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
                self.admit_flow(&cached.flow.id, Some(model_name), &meta)?;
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
                    return Ok(outcome_as_stream(outcome, self.blobs()));
                }
                cached.compiled.clone()
            }
            ResolvedFlow::NotFound => {
                // Brak jawnego flow - model wykonywany BEZPOŚREDNIO. Tylko `llm`
                // (chat text) streamuje natywnie; vision/tts/stt/embeddings są
                // blocking-only, więc wykonują się blocking i opakowują w
                // single-chunk stream (parytet z user-defined blocking flow).
                self.admit_direct(model_name, &meta)?;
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
                return Ok(outcome_as_stream(outcome, self.blobs()));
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
        mut initial: FlowEnvelope,
        mut meta: FlowRequestMeta,
        descriptor: RunDescriptor,
    ) -> std::result::Result<StreamingExecution, DispatchError> {
        crate::flow_engine::picture_turn::join(&compiled.definition, &mut initial);
        crate::flow_engine::node_adapters::vector::note_flow_without_tentagraf(
            &compiled.definition.nodes,
            meta.knowledge.as_deref(),
            &mut initial,
        );
        let admission = self
            .admit_run(
                &compiled.flow_id,
                &compiled.stats_binding,
                &mut meta,
                AdmitOrigin::Request,
            )
            .await?;
        let flow_id = compiled.flow_id.clone();
        let ctx = self.ctx_factory.make_context(
            &meta,
            descriptor
                .with_flow(&flow_id)
                .with_binding(compiled.stats_binding.clone()),
        );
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
    ///
    /// `binding` is what the run's traffic is counted under next to the flow
    /// id: the topics of the definition about to run
    /// (`CompiledFlow::stats_binding`).
    pub async fn admit_run(
        &self,
        flow_id: &str,
        binding: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        self.admit(flow_id, binding, meta, origin, true).await
    }

    /// [`Self::admit_run`] that never waits for a slot: a full gate refuses at
    /// once. For a caller that can put the work off instead.
    pub async fn try_admit_run(
        &self,
        flow_id: &str,
        binding: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        self.admit(flow_id, binding, meta, origin, false).await
    }

    /// Every top-level entry of a run goes through here: [`Self::grant`] decides
    /// the admission and this counts the run in the traffic statistics, under
    /// (flow, what triggered it, the topics of the definition). A refusal is a
    /// call that failed; an admitted run is counted when its admission ends.
    async fn admit(
        &self,
        flow_id: &str,
        binding: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
        may_wait: bool,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        if !traffic::enabled() {
            return self.grant(flow_id, meta, origin, may_wait).await;
        }
        let cell = traffic::recorder().cell(
            TrafficKind::Flow,
            "",
            meta.org_id
                .as_deref()
                .unwrap_or(crate::services::org::DEFAULT_ORG_ID),
            &traffic::subject(&[
                flow_id,
                // A run started from a node of another run is not the
                // parent's trigger's run: the parent is counted on its own.
                if meta.nested_in_run {
                    "nested"
                } else {
                    meta.origin.as_str()
                },
                // Who may see the run is decided by the topics it read.
                binding,
            ]),
        );
        let started = std::time::Instant::now();
        match self.grant(flow_id, meta, origin, may_wait).await {
            Ok(admission) => Ok(admission.metered(cell, started)),
            Err(refusal) => {
                cell.record_call(0, 0, Some(traffic::elapsed_us(started)), true);
                Err(refusal)
            }
        }
    }

    async fn grant(
        &self,
        flow_id: &str,
        meta: &mut FlowRequestMeta,
        origin: AdmitOrigin,
        may_wait: bool,
    ) -> std::result::Result<SlaAdmission, DispatchError> {
        // A trial waits for a person, so it takes no slot of the real traffic, and
        // the time limit of the policy would only measure that person.
        if meta.nested_in_run || meta.trial.is_some() {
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
        self.try_admit_run(
            &snapshot.flow_id,
            &pinned_binding(snapshot),
            meta,
            AdmitOrigin::Request,
        )
        .await
    }

    /// `admission` is the permit of a caller that took it already; `None` takes
    /// one here. An admission that was taken for another flow is refused: it
    /// would let a run spend a slot of a gate that does not govern it.
    async fn run_blocking(
        &self,
        compiled: Arc<CompiledFlow>,
        mut initial: FlowEnvelope,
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
                self.admit_run(
                    &compiled.flow_id,
                    &compiled.stats_binding,
                    &mut meta,
                    AdmitOrigin::Request,
                )
                .await?
            }
        };
        // The flow id is taken from the flow about to execute, not from the id
        // a caller asked for: the record names what ran. The rest of the
        // descriptor is whatever the caller resolved on - empty for a dispatch
        // by flow id, which went through no model routing key at all.
        let ctx = self.ctx_factory.make_context(
            &meta,
            descriptor
                .with_flow(&compiled.flow_id)
                .with_binding(compiled.stats_binding.clone()),
        );
        let flow_id = compiled.flow_id.clone();
        crate::flow_engine::picture_turn::join(&compiled.definition, &mut initial);
        crate::flow_engine::node_adapters::vector::note_flow_without_tentagraf(
            &compiled.definition.nodes,
            meta.knowledge.as_deref(),
            &mut initial,
        );
        let mut backstop = flow_backstop(&compiled.definition);
        if meta.trial.is_some() {
            backstop += LONGEST_PAUSE * compiled.definition.nodes.len() as u32;
        }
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

    /// The gate of every flow run. `asked` is the model whose request the flow
    /// was resolved for. A run without a person is the node's own, or that of
    /// an API key, whose rights the /v1 gate has checked. A flow that a block of
    /// a running flow leads to was chosen by the author of that flow, who needed
    /// the right to it (`dispatch::model_rights::require_named_in_flow`).
    fn admit_flow(
        &self,
        flow_id: &str,
        asked: Option<&str>,
        meta: &FlowRequestMeta,
    ) -> std::result::Result<(), DispatchError> {
        let Some(user) = meta.user_id.as_deref() else {
            return Ok(());
        };
        let answer = self
            .db
            .read()
            .map_err(anyhow::Error::from)
            .and_then(|conn| {
                if meta.from_settings || meta.nested_in_run {
                    acl::may_act(&conn, user)
                } else {
                    acl::may_use_flow(&conn, user, flow_id, asked)
                }
            });
        match answer {
            Ok(true) => Ok(()),
            Ok(false) => {
                let name = match crate::db::repository::get_flow(&self.db, flow_id) {
                    Ok(Some(flow)) => flow.name,
                    _ => String::new(),
                };
                let what = format!("flow:{flow_id}");
                crate::audit::access::no_right(&self.db, user, what, name);
                Err(DispatchError::Denied {
                    flow_id: flow_id.to_string(),
                })
            }
            Err(e) => {
                tracing::error!(user, flow_id, "the right to a flow cannot be read: {e:#}");
                Err(DispatchError::RightsUnreadable)
            }
        }
    }

    /// The gate of a model that runs without a flow.
    fn admit_direct(
        &self,
        model: &str,
        meta: &FlowRequestMeta,
    ) -> std::result::Result<(), DispatchError> {
        let user = meta.user_id.as_deref().map(|id| acl::UserContext {
            from_settings: meta.from_settings || meta.nested_in_run,
            ..acl::UserContext::new(id, meta.user_role.as_deref().unwrap_or("user"))
        });
        acl::admit_model(Some(&self.db), user.as_ref(), model).map_err(|error| match error {
            CoreError::NoRight { model_name } => DispatchError::Denied {
                flow_id: model_name,
            },
            _ => DispatchError::RightsUnreadable,
        })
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
    external_services: ExternalServicesSlot,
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
        Arc::new(crate::flow_engine::node_adapters::data_protection::DataProtection),
        Arc::new(OutputNodeAdapter::new()),
        Arc::new(crate::flow_engine::node_adapters::DocumentCreateNodeAdapter::new()),
        Arc::new(send_email::SendEmailNodeAdapter),
        Arc::new(data_watch::DataWatchNodeAdapter),
        Arc::new(crate::flow_engine::node_adapters::ActivityResultNodeAdapter::new()),
        Arc::new(ConditionNodeAdapter::new()),
        Arc::new(CombineNodeAdapter::new()),
        Arc::new(SttNodeAdapter::new()),
        Arc::new(EmbeddingsNodeAdapter::new()),
        Arc::new(RerankerNodeAdapter::new()),
        // RAG answer context: the question, the deduplicated passages and the
        // answer's source list.
        Arc::new(RagQuerySeedNodeAdapter::new()),
        Arc::new(RagFollowupNodeAdapter::new()),
        Arc::new(crate::flow_engine::node_adapters::RagSubqueriesNodeAdapter::new()),
        Arc::new(RagAccumulateNodeAdapter::new()),
        Arc::new(RagFinalizeNodeAdapter::new()),
        // RAG E1.0 - węzeł retrievalu scoped do (org, addon_instance, namespace).
        Arc::new(VectorNodeAdapter::new()),
        // A knowledge source as a flow block: per-member ACL search over its
        // `passages` namespace + source catalog listing.
        Arc::new(KnowledgeSearchNodeAdapter::new()),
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
        // Jawny blok parse (ctx.documents.parse) z modelem widocznym w configu.
        // Stronę czyta model czatu z obrazem (np. nemotron-parse) albo wbudowany
        // parser paddle-ocr-mlx na Macu, na którym go wdrożono.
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
        Arc::new(crate::flow_engine::node_adapters::FlowResultNodeAdapter::new()),
        // TentaGraf, the knowledge graph of an ingest. Plain SQLite in the
        // knowledge source's database, so it resolves in every build.
        Arc::new(crate::flow_engine::node_adapters::TentaGrafOpenIeNodeAdapter::new()),
        Arc::new(crate::flow_engine::node_adapters::TentaGrafBuildNodeAdapter::new()),
    ];
    for a in arcs {
        r.register(a);
    }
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
    r.register(Arc::new(ExternalServiceNodeAdapter::new(external_services)));
    r.register(Arc::new(Hl7MessageNodeAdapter));
    r.register(Arc::new(FhirResourceNodeAdapter));
    r.register(Arc::new(FileNodeAdapter));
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
        ExternalServicesSlot::default(),
    )
}

/// Like `build_registry_for_test` but wires the given `SubflowRunnerSlot` into
/// the subflow / loop / map / agent adapters - for tests that drive these
/// blocks through a live `SubflowRunner` (e.g. end-to-end harness streaming).
/// The caller fills the slot with a runner whose registry `Weak` points at the
/// returned registry once it is `Arc`-wrapped.
#[cfg(any(test, feature = "test-support"))]
pub fn build_registry_with_runner(subflow_runner: SubflowRunnerSlot) -> AdapterRegistry {
    build_registry(
        Arc::new(parking_lot::RwLock::new(None)),
        subflow_runner,
        ExternalServicesSlot::default(),
    )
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
        evidence:None,
        clock: Arc::new(SystemClock),
        blobs: Arc::new(crate::flow_engine::blob_store::InMemoryBlobStore::new()),
        vectors: stub_vectors(),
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

    // -------------------------------------------------------------------
    // Save-path rule and expression validation
    // -------------------------------------------------------------------

    fn save_refusal(node_type: &str, config: serde_json::Value) -> Option<FlowSaveValidationError> {
        let def: FlowDefinition = serde_json::from_value(serde_json::json!({
            "nodes": [{"id": "n1", "type": node_type, "config": config}], "edges": []
        }))
        .unwrap();
        validate_rules_and_expressions(&def).err()
    }

    #[test]
    fn a_save_refuses_what_could_never_decide() {
        use crate::flow_engine::node_adapters::condition::RuleError;
        let rule = |operator: &str, value: &str| {
            save_refusal(
                "condition",
                serde_json::json!({"field": "payload", "operator": operator, "value": value}),
            )
        };
        assert!(matches!(
            rule("sounds_like", "x"),
            Some(FlowSaveValidationError::ConditionRule { error: RuleError::UnknownOperator(_), .. })
        ));
        assert!(matches!(
            rule("matches", "alarm("),
            Some(FlowSaveValidationError::ConditionRule { error: RuleError::InvalidPattern { .. }, .. })
        ));
        assert!(matches!(
            rule("gt", "siedem"),
            Some(FlowSaveValidationError::ConditionRule { error: RuleError::NotComparable { .. }, .. })
        ));
        let not_a_name = serde_json::json!({"field": "payload", "operator": 5, "value": "x"});
        assert!(matches!(
            save_refusal("condition", not_a_name),
            Some(FlowSaveValidationError::ConditionRule { error: RuleError::UnknownOperator(_), .. })
        ));
        assert!(matches!(
            save_refusal("combine", serde_json::json!({"result": "xml"})),
            Some(FlowSaveValidationError::CombineFields { .. })
        ));
        for (operator, value) in [("matches", "^alarm"), ("gt", "7.5"), ("gt", "7,5"), ("gt", ""), ("eq", "x")] {
            assert!(rule(operator, value).is_none(), "{operator} {value}");
        }

        for (node_type, config, name) in [
            ("condition", serde_json::json!({"expression": "payload.kwota >"}), None),
            ("condition", serde_json::json!({"expression": "kwota > 100"}), Some("kwota")),
            ("bus_transform", serde_json::json!({"expression": "{'a': "}), None),
            ("bus_publish", serde_json::json!({"headers": {"source": "laboratorium"}}), Some("laboratorium")),
            ("loop", serde_json::json!({"until": "meta.done =="}), None),
            ("map", serde_json::json!({"items": "item"}), Some("item")),
            ("external_service", serde_json::json!({"body_fields": {"pesel": "pesel"}}), Some("pesel")),
            ("hl7_message", serde_json::json!({"action": "change", "set": [{"place": "PID-5.1", "value": "nazwisko"}]}), Some("nazwisko")),
            ("fhir_resource", serde_json::json!({"action": "create", "kind": "Patient", "set": [{"place": "gender", "value": "plec"}]}), Some("plec")),
            ("file", serde_json::json!({"action": "write", "place": "wyniki", "name": "{pesel}.json"}), Some("pesel")),
            ("llm", serde_json::json!({"input_mapping": {"model": "vars.("}}), None),
        ] {
            match save_refusal(node_type, config) {
                Some(FlowSaveValidationError::Expression { unknown_name, .. }) => {
                    assert_eq!(unknown_name.as_deref(), name, "{node_type}")
                }
                other => panic!("{node_type}: {other:?}"),
            }
        }
        for (node_type, config) in [
            ("condition", serde_json::json!({"operator": "bzdura", "expression": "payload.kwota > 100"})),
            ("condition", serde_json::json!({"expression": "payload.items.exists(x, x.kwota > 100)"})),
            ("condition", serde_json::json!({"operator": "gt", "value": "auto", "input_mapping": {"value": "vars.limit"}})),
            ("loop", serde_json::json!({"until": "iteration > 3"})),
            ("bus_publish", serde_json::json!({"key": "", "headers": {"source": "'laboratorium'"}})),
            ("external_service", serde_json::json!({"body_fields": {"reply_to": "callback_url"}})),
            ("hl7_message", serde_json::json!({"action": "change", "add": [
                {"segment": "OBX", "from": "payload.wyniki", "set": [{"place": "OBX-5", "value": "item.wartosc"}]}
            ]})),
        ] {
            assert!(save_refusal(node_type, config.clone()).is_none(), "{config}");
        }
    }

    #[test]
    fn factory_flows_pass_the_save_check() {
        for id in crate::db::seed::FACTORY_FLOW_IDS {
            let json = crate::db::seed::factory_flow_json(id).unwrap();
            let def: FlowDefinition = serde_json::from_str(&json).unwrap();
            validate_rules_and_expressions(&def).unwrap();
        }
    }
}

#[cfg(test)]
mod sla_tests;
