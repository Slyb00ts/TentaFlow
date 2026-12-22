// =============================================================================
// Plik: flow_engine/dispatchers/progress.rs
// Opis: ProgressSink - engine-agnostic execution progress events (§3.11 C).
//       Mirrors MetricsSink: a narrow trait the executor (and, later, the
//       loop/map/router/child emitters owned by phases 5/6) calls to publish
//       ephemeral run progress. The event enum is intentionally rich and
//       future-proof so those later phases emit without extending it.
// =============================================================================

tokio::task_local! {
    static INVOCATION: String;
}

/// Node ids repeat in loops. The scope belongs to one poll chain, including nested model steps.
#[derive(Clone, Debug, PartialEq)]
pub struct StepInvocation {
    pub id: String,
    pub parent: Option<String>,
}

impl StepInvocation {
    pub(crate) fn new() -> Self {
        Self {
            id: uuid::Uuid::now_v7().to_string(),
            parent: Self::current(),
        }
    }

    pub(crate) fn current() -> Option<String> {
        INVOCATION.try_with(Clone::clone).ok()
    }

    pub(crate) async fn run<F: std::future::Future>(&self, work: F) -> F::Output {
        INVOCATION.scope(self.id.clone(), work).await
    }

    pub(crate) fn spawn_with_parent<F>(&self, work: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if let Some(parent) = self.parent.clone() {
            tokio::spawn(INVOCATION.scope(parent, work));
        } else {
            tokio::spawn(work);
        }
    }
}

pub(crate) struct ProgressTurn {
    sink: std::sync::Arc<dyn ProgressSink>,
    scope: String,
    invocation: StepInvocation,
    node: String,
    index: u32,
    settled: bool,
}

impl ProgressTurn {
    pub(crate) fn start(ctx: &crate::flow_engine::node_adapter::ExecutionContext, node: &str, index: u32, max: u32) -> Self {
        let invocation = StepInvocation::new();
        ctx.progress.emit(&ctx.progress_scope, ProgressEvent::IterationStarted {
            invocation: invocation.clone(),
            node_id: node.into(),
            n: index,
            max,
        });
        Self { sink: ctx.progress.clone(), scope: ctx.progress_scope.clone(), invocation, node: node.into(), index, settled: false }
    }

    fn finish(&mut self, status: &str) {
        if self.settled {
            return;
        }
        self.settled = true;
        self.sink.emit(&self.scope, ProgressEvent::IterationFinished {
            node_id: self.node.clone(), n: self.index, status: status.into(), call_id: self.invocation.id.clone(),
        });
    }

    pub(crate) async fn run<T>(mut self, work: impl std::future::Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
        let result = self.invocation.run(work).await;
        self.finish(if result.is_ok() { "completed" } else { "error" });
        result
    }

    pub(crate) async fn stream(mut self, work: impl std::future::Future<Output = anyhow::Result<crate::flow_engine::executor::StreamingExecution>>) -> anyhow::Result<futures::stream::BoxStream<'static,anyhow::Result<crate::flow_engine::envelope::EnvelopeDelta>>> {
        use futures::StreamExt;
        let execution = self.invocation.run(work).await.map_err(|error| {
            self.finish("error");
            error
        })?;
        Ok(futures::stream::unfold((self, execution.stream), |(mut turn, mut stream)| async move {
            match turn.invocation.run(stream.next()).await {
                Some(delta) => {
                    if delta.is_err() { turn.finish("error"); }
                    Some((delta,(turn,stream)))
                }
                None => {
                    turn.finish("completed");
                    None
                }
            }
        }).boxed())
    }
}

impl Drop for ProgressTurn {
    fn drop(&mut self) {
        self.finish("cancelled");
    }
}

/// One ephemeral progress signal from a running flow. Events are NOT persisted
/// (durable record is `run_log`); a production sink fans them out over a
/// broadcast channel keyed by scope (session / run_id) so the dashboard can
/// drill into a live run.
///
/// The full variant set is declared up front (phases 3/5/6 emit the
/// iteration/map/tool/child/router variants from their own - not-yet-existing -
/// blocks). Phase 4 only emits `NodeStarted` / `NodeFinished` from the executor.
#[derive(Debug, Clone, PartialEq)]
pub enum ProgressEvent {
    /// A node began executing (engine-level, one per node incl. the streaming
    /// producer). `node_type` lets the UI pick an icon without a flow lookup.
    NodeStarted {
        node_id: String,
        node_type: String,
        invocation: StepInvocation,
    },
    /// A node settled. `status` is the trace status label (`ok` / `error` /
    /// `skipped`) so the UI mirrors the trace without carrying the full step.
    NodeFinished { call_id: String, node_id: String, status: String },
    /// Why a node is about to settle as `error`, in words that are safe to
    /// store: the executor emits it only for a failure the adapter raised as a
    /// [`SafeFailure`], right before the node's `NodeFinished(error)`.
    /// Never carries record content or the raw error text of a node.
    NodeFailed { call_id: String, node_id: String, reason: String },
    /// The streaming producer delivered its first visible token for the current
    /// step. TTFT is `request_started -> first_token` and decoding is
    /// `first_token -> assistant_message`, so this event exists to keep both as
    /// DIFFERENCES BETWEEN EVENTS - no adapter measures its own latency.
    /// Emitted once per streaming step (per harness iteration), never per run.
    FirstToken { call_id: String, node_id: String },
    /// What a node received and what it returned, as JSON text, so the event
    /// log can keep the content behind a step. Either side may be absent: the
    /// engine reports what it saw, and a later event for the same node
    /// replaces an earlier one (the `llm` node reports its exact prompt, which
    /// is more than the generic envelope snapshot). Carries no timing.
    NodeIo { call_id: String,
        node_id: String,
        input: Option<String>,
        output: Option<String>,
    },
    /// Which model a `llm` step used and what it spent. `requested` is the name
    /// the flow asked for (often an alias); `served` is what the backend says
    /// it ran. Fields arrive in separate events (the request is built before
    /// the answer exists) and merge per node; an absent field never erases one
    /// already reported.
    NodeModel { call_id: String,
        node_id: String,
        requested: Option<String>,
        served: Option<String>,
        prompt_tokens: Option<u64>,
        completion_tokens: Option<u64>,
    },
    /// A `loop` body iteration began (phase 5 emits). `max` is the configured
    /// iteration budget (0 = unbounded / until-only).
    IterationStarted { invocation: StepInvocation, node_id: String, n: u32, max: u32 },
    /// A `loop` body iteration settled (phase 5 emits).
    IterationFinished { call_id: String, status: String, node_id: String, n: u32 },
    /// A `map` element began (phase 5 emits). `total` is the element count.
    MapElement {
        node_id: String,
        index: u32,
        total: u32,
        status: String,
    },
    /// A tool call began (phase 3/5 harness emits). `name` is the tool name.
    /// `call_id` pochodzi wprost z wywolania modelu. Bez niego dwa rownolegle
    /// wywolania tego samego narzedzia sa nierozroznialne - a odkad wywolania jada
    /// obok siebie, parowanie po nazwie potrafi zlaczyc start jednego z koncem
    /// drugiego i wyliczyc z tego bzdurny czas.
    ToolCallStarted { invocation: StepInvocation, call_id: String, name: String },
    /// The content of one tool call, for a sink that keeps content: the
    /// arguments the model sent (reported just before the call starts) and the
    /// text the tool returned (just before the call settles). Never reaches a
    /// live view.
    ToolIo {
        call_id: String,
        arguments: Option<String>,
        result: Option<String>,
    },
    /// A tool call settled (phase 3/5 harness emits).
    ToolCallFinished {
        invocation_id: String,
        call_id: String,
        name: String,
        status: String,
    },
    /// A model answered without the tools it was offered: its engine refuses
    /// them. The reader has to know, the answer may lack what a tool would bring.
    ToolsUnavailable { node_id: String },
    /// Context compaction ran for a node (phase 5 harness emits).
    Compaction { node_id: String },
    /// A background child run was spawned (phase 6 emits). `agent` names the
    /// agent definition that produced it.
    ChildSpawned { run_id: String, agent: String },
    /// A background child run settled (phase 6 emits).
    ChildFinished { run_id: String, status: String },
    /// A router node picked a branch (phase 5 emits). `selected` is the chosen
    /// branch label, `reason` a short human-readable justification.
    RouterDecision {
        node_id: String,
        selected: String,
        reason: String,
    },
    /// A run is asking the operator a question and entered `waiting_user`
    /// (§3.13 A - `core.ask_user` / the `ask_user` block). The dashboard renders
    /// the question card from `interaction_id` + `question` + `choices`.
    UserQuestion {
        run_id: String,
        interaction_id: String,
        question: String,
        choices: Vec<String>,
    },
    /// A run needs a permission grant to run a denied tool and entered
    /// `waiting_user` (§3.13 B). The dashboard renders the grant card naming the
    /// addon/tool/permission; the reply carries the operator's decision.
    PermissionRequest {
        run_id: String,
        interaction_id: String,
        addon_id: String,
        tool_name: String,
        permission: String,
    },
    /// A pending interaction was resolved (answered, decided, or timed out), so
    /// the dashboard can dismiss its card. `outcome` is a short label
    /// (`replied` / `timed_out`).
    InteractionResolved {
        run_id: String,
        interaction_id: String,
        outcome: String,
    },
    /// A top-level flow run ended, whichever way: `completed`, `failed` or
    /// `cancelled`. Emitted once per run by the executor (nested subflow, loop
    /// and map runs share the scope and do not emit it), so the event log can
    /// close a run that made no LLM call. Carries no content. `run_id` is
    /// stamped at publish time: a session scope carries one run after another,
    /// and by the time the log reads the event the scope may be bound to the
    /// next run, which must not inherit this run's end.
    RunFinished { run_id: String, status: String },
}

/// A node error that also carries a reason safe to store. Its `Display` is the
/// node's full error message, so every consumer of the error (execution log,
/// client error, step text) sees exactly what it saw before; `reason` is what
/// the event log may keep. The raw message of a node may quote the data it was
/// handling, so the log never stores it; only a reason carried by this type
/// reaches the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeFailure {
    message: String,
    reason: String,
}

impl SafeFailure {
    pub fn new(message: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reason: reason.into(),
        }
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl std::fmt::Display for SafeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SafeFailure {}

/// Narrow sink the executor publishes progress to. Mirrors `MetricsSink`:
/// `Send + Sync`, fire-and-forget, never blocks the execution path.
///
/// `scope` is the broadcast key (session id or run id) the production sink
/// already knows for this run - passing it per-call keeps the sink itself
/// stateless and lets one sink serve runs across scopes.
pub trait ProgressSink: Send + Sync {
    fn emit(&self, scope: &str, event: ProgressEvent);

    /// Whether anyone keeps the content of a step. Building a `NodeIo` means
    /// serialising every node's payload, so the engine only does it for a sink
    /// that stores it.
    fn wants_io(&self) -> bool {
        false
    }
}

/// Keep progress, metering and permission prompts live. Document text and
/// generated answers may only be retained by their authorized chat.
pub(crate) struct RunProgress {
    pub(crate) sink: std::sync::Arc<dyn ProgressSink>,
    pub(crate) settle: std::sync::Arc<crate::flow_engine::node_adapter::RunSettle>,
}

impl ProgressSink for RunProgress {
    fn emit(&self, scope: &str, event: ProgressEvent) {
        if self.settle.has_private_documents()
            && matches!(
                event,
                ProgressEvent::NodeIo { .. }
                    | ProgressEvent::ToolIo { .. }
                    | ProgressEvent::RouterDecision { .. }
                    | ProgressEvent::NodeFailed { .. }
            )
        {
            return;
        }
        self.sink.emit(scope, event);
    }

    fn wants_io(&self) -> bool {
        !self.settle.has_private_documents() && self.sink.wants_io()
    }
}

/// The run a model call is made on behalf of, when the call is not a top-level
/// run itself (an `addon.*` block inside a flow calling `llm_generate`).
///
/// `origin` is the parent's, so a bus run stays a bus call. `sink` is the
/// parent's progress sink with its scope: the call's content is recorded there
/// as a child step of the parent run. It is `None` when nothing may be recorded
/// for the call: a Bus or Mesh parent, or a sink that keeps no content.
#[derive(Clone)]
pub struct ParentRun {
    pub origin: crate::flow_engine::dispatcher::FlowOrigin,
    pub sink: Option<std::sync::Arc<dyn ProgressSink>>,
    pub scope: String,
    /// `None` for a run this node keeps no evidence of: its calls account for themselves.
    work: Option<std::sync::Arc<Work>>,
}

/// What a run leaves to the calls an addon makes on its behalf. Only Core reads it: the addon
/// neither sees nor chooses what its calls are tied to.
#[derive(PartialEq, Eq)]
pub(crate) struct Work {
    pub lineage: crate::compliance::governance::jobs::Lineage,
    pub documents: Option<std::sync::Arc<crate::flow_engine::node_adapter::DocumentInput>>,
}

impl ParentRun {
    /// The run of an `addon.*` block. The block receives what its branch carries, so its calls
    /// are tied to the same sources as those of any other block standing there.
    pub(crate) fn of_block(ctx: &crate::flow_engine::node_adapter::ExecutionContext) -> Self {
        Self::of(ctx, |lineage| lineage)
    }

    /// The run of an addon tool. The tool receives only the arguments a model wrote, so its
    /// calls belong to the run and claim none of the run's sources.
    pub(crate) fn of_tool(ctx: &crate::flow_engine::node_adapter::ExecutionContext) -> Self {
        Self::of(ctx, |lineage| lineage.without_sources())
    }

    fn of(
        ctx: &crate::flow_engine::node_adapter::ExecutionContext,
        given: impl FnOnce(
            crate::compliance::governance::jobs::Lineage,
        ) -> crate::compliance::governance::jobs::Lineage,
    ) -> Self {
        let run = ctx.provenance();
        let mut parent = Self::new(ctx.origin, ctx.progress.clone(), ctx.progress_scope.clone());
        parent.work = run.lineage.map(|lineage| {
            std::sync::Arc::new(Work {
                lineage: given(lineage).hand_to_guest(&run.actor),
                documents: run.private_documents,
            })
        });
        parent
    }

    pub(crate) fn work(&self) -> Option<&Work> {
        self.work.as_deref()
    }

    /// A parent run. The sink is kept only for an origin whose content is
    /// recorded (never Bus or Mesh) and only when the sink stores content.
    pub fn new(
        origin: crate::flow_engine::dispatcher::FlowOrigin,
        sink: std::sync::Arc<dyn ProgressSink>,
        scope: String,
    ) -> Self {
        let records = !matches!(
            origin,
            crate::flow_engine::dispatcher::FlowOrigin::Bus
                | crate::flow_engine::dispatcher::FlowOrigin::Mesh
        ) && sink.wants_io();
        Self {
            origin,
            sink: records.then_some(sink),
            scope,
            work: None,
        }
    }

    /// A parent whose calls are never recorded (a mesh forward, a bus run
    /// seen without its sink).
    pub fn unrecorded(origin: crate::flow_engine::dispatcher::FlowOrigin) -> Self {
        Self {
            origin,
            sink: None,
            scope: String::new(),
            work: None,
        }
    }
}

impl std::fmt::Debug for ParentRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParentRun")
            .field("origin", &self.origin)
            .field("recorded", &self.sink.is_some())
            .field("scope", &self.scope)
            .finish()
    }
}

impl PartialEq for ParentRun {
    fn eq(&self, other: &Self) -> bool {
        self.origin == other.origin
            && self.scope == other.scope
            && self.work == other.work
            && match (&self.sink, &other.sink) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for ParentRun {}

/// Default no-op sink used by tests/test_support and whenever no broker is
/// wired (headless deploys without the dashboard).
pub struct NoopProgress;

impl ProgressSink for NoopProgress {
    fn emit(&self, _scope: &str, _event: ProgressEvent) {}
}

#[cfg(test)]
#[test]
fn private_documents_stop_in_flight_content_events_without_hiding_usage() {
    use crate::flow_engine::node_adapter::test_support::{stub_ctx, CapturingProgress};
    use std::sync::Arc;

    let ctx = stub_ctx();
    let sink = Arc::new(CapturingProgress::keeping_io());
    let progress = RunProgress {
        sink: sink.clone(),
        settle: ctx.settle.clone(),
    };
    assert!(progress.wants_io());
    ctx.clone().protect_documents();
    assert!(!progress.wants_io());
    for event in [
        ProgressEvent::NodeIo {
            call_id: "private".into(),
            node_id: "answer".into(),
            input: Some("protected passage".into()),
            output: Some("protected answer".into()),
        },
        ProgressEvent::ToolIo {
            call_id: "search".into(),
            arguments: None,
            result: Some("protected fragment".into()),
        },
        ProgressEvent::NodeModel {
            call_id: "private".into(),
            node_id: "answer".into(),
            requested: None,
            served: None,
            prompt_tokens: Some(50),
            completion_tokens: Some(12),
        },
    ] {
        progress.emit("scope", event);
    }
    let events = sink.events();
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0].1, ProgressEvent::NodeModel { .. }));
}
