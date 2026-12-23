//! The SLA admission of `FlowDispatcher`, driven through the real dispatch
//! entry points over a real database holding real policies and assignments.
//! The only stand-ins are the nodes: one that takes a configurable time and
//! counts how many run at once, and one that streams what the test feeds it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, Weak};

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use tokio::sync::{mpsc, watch};

use super::*;
use crate::flow_engine::envelope::{EnvelopeDelta, LlmStreamChunk, NodeInput};
use crate::flow_engine::node_adapter::{NodeAdapter, PortSpec, StreamProducerAdapter};
use crate::flow_engine::step_trial::{self, Command, StepState};
use crate::flow_engine::types::FlowDataType;
use crate::sla::{repository, GateStats, ServiceGate, SlaPolicySpec};

/// Counts the nodes that run at once. A flow whose node has `hold: true` stays
/// in it until the test opens the hold, so a test decides when the runs end
/// instead of guessing with sleeps.
struct Probe {
    current: AtomicUsize,
    peak: AtomicUsize,
    total: AtomicUsize,
    hold: watch::Sender<bool>,
    /// The cancel token the last run of a node saw: the run's own.
    run_token: Mutex<Option<tokio_util::sync::CancellationToken>>,
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            current: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            hold: watch::channel(true).0,
            run_token: Mutex::new(None),
        }
    }
}

struct InFlight<'a>(&'a Probe);

impl Probe {
    fn enter(&self) -> InFlight<'_> {
        let now = self.current.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.total.fetch_add(1, Ordering::SeqCst);
        InFlight(self)
    }

    async fn held(&self) {
        let mut open = self.hold.subscribe();
        open.wait_for(|open| *open).await.expect("probe alive");
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.current.fetch_sub(1, Ordering::SeqCst);
    }
}

type DispatcherSlot = Arc<OnceLock<Weak<FlowDispatcher>>>;

/// Takes `config.delay_ms`. With `config.reenter_flow` it first runs that flow
/// through the dispatcher as a nested call, the way an alias that resolves to a
/// flow does.
struct SlowNode {
    probe: Arc<Probe>,
    dispatcher: DispatcherSlot,
}

#[async_trait]
impl NodeAdapter for SlowNode {
    fn node_type(&self) -> &str {
        "sla_slow"
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("text", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("text", FlowDataType::Any)]
    }
    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let _in_flight = self.probe.enter();
        *self.probe.run_token.lock().unwrap() = Some(ctx.cancel_token.clone());
        if let (0, Some(flow)) = (
            ctx.subflow_depth,
            node.config.get("reenter_flow").and_then(|v| v.as_str()),
        ) {
            let dispatcher = self
                .dispatcher
                .get()
                .and_then(Weak::upgrade)
                .expect("dispatcher alive");
            let mut meta = FlowRequestMeta::new("nested", FlowOrigin::Api, FlowActor::system());
            // What the executor does for a call a node of this run makes: the
            // call is marked as made from inside the run. The depth is the
            // recursion guard's business and is set independently of it.
            meta.nested_in_run = true;
            meta.flow_depth = node
                .config
                .get("reenter_depth")
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as u8;
            dispatcher
                .dispatch_by_flow_id(flow.to_string(), (*ctx.initial_envelope).clone(), meta)
                .await
                .map_err(|e| anyhow::anyhow!("nested dispatch: {e}"))?;
        }
        if node.config.get("hold").and_then(|v| v.as_bool()) == Some(true) {
            self.probe.held().await;
        }
        let delay = Duration::from_millis(
            node.config
                .get("delay_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
        );
        if node.config.get("stop_on_cancel").and_then(|v| v.as_bool()) == Some(true) {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = ctx.cancel_token.cancelled() => {
                    anyhow::bail!("stopped on cancel");
                }
            }
        } else {
            tokio::time::sleep(delay).await;
        }
        Ok(inputs
            .first()
            .map(|i| (*i.envelope).clone())
            .unwrap_or_else(|| (*ctx.initial_envelope).clone()))
    }
}

/// Calls `config.model` once, through the real runtime path: the dispatcher a
/// `llm` node uses, the executor, the resolver and the catalog. A model that is
/// published as a flow sends the call back into the dispatcher.
struct ModelCallNode {
    probe: Arc<Probe>,
    fired: AtomicBool,
}

#[async_trait]
impl NodeAdapter for ModelCallNode {
    fn node_type(&self) -> &str {
        "sla_model_call"
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("text", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("text", FlowDataType::Any)]
    }
    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let _in_flight = self.probe.enter();
        // Only the first run calls out, or a flow published as its own model
        // would call itself for ever.
        if !self.fired.swap(true, Ordering::SeqCst) {
            let model = node
                .config
                .get("model")
                .and_then(|v| v.as_str())
                .expect("model configured");
            let mut request =
                crate::flow_engine::dispatchers::LlmRequest::new(model, ctx.provenance());
            request
                .messages
                .push(crate::flow_engine::envelope::ChatMessage::user("hi"));
            ctx.llm.execute_chat(request).await?;
        }
        Ok(inputs
            .first()
            .map(|i| (*i.envelope).clone())
            .unwrap_or_else(|| (*ctx.initial_envelope).clone()))
    }
}

/// Stands in for a TentaBus node: passes its input on. What makes a flow's
/// definition name a topic.
struct BusStandIn;

#[async_trait]
impl NodeAdapter for BusStandIn {
    fn node_type(&self) -> &str {
        crate::flow_engine::node_adapters::bus_publish::NODE_TYPE
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("text", FlowDataType::Any)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("text", FlowDataType::Any)]
    }
    async fn execute(
        &self,
        _node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    ) -> Result<FlowEnvelope> {
        Ok(inputs
            .first()
            .map(|i| (*i.envelope).clone())
            .unwrap_or_else(|| (*ctx.initial_envelope).clone()))
    }
}

/// What a test feeds a streaming run: a chunk, or a failure.
type Feed = std::result::Result<LlmStreamChunk, &'static str>;

/// A stream producer fed by the test: every run takes the next receiver.
#[derive(Default)]
struct StreamNode {
    feeds: Mutex<VecDeque<mpsc::Receiver<Feed>>>,
    run_token: Mutex<Option<tokio_util::sync::CancellationToken>>,
}

impl StreamNode {
    fn run_token(&self) -> tokio_util::sync::CancellationToken {
        self.run_token
            .lock()
            .unwrap()
            .clone()
            .expect("a run started")
    }

    fn feed(&self) -> mpsc::Sender<Feed> {
        let (tx, rx) = mpsc::channel(8);
        self.feeds.lock().unwrap().push_back(rx);
        tx
    }
}

#[async_trait]
impl NodeAdapter for StreamNode {
    fn node_type(&self) -> &str {
        "sla_stream"
    }
    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Text)]
    }
    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("stream", FlowDataType::Text),
            PortSpec::new("full", FlowDataType::Text),
        ]
    }
    async fn execute(
        &self,
        _node: &FlowNode,
        _inputs: &[NodeInput],
        ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    ) -> Result<FlowEnvelope> {
        Ok((*ctx.initial_envelope).clone())
    }
}

#[async_trait]
impl StreamProducerAdapter for StreamNode {
    async fn produce_stream(
        &self,
        _node: &FlowNode,
        _inputs: &[NodeInput],
        ctx: &crate::flow_engine::node_adapter::ExecutionContext,
    ) -> Result<BoxStream<'static, Result<EnvelopeDelta>>> {
        *self.run_token.lock().unwrap() = Some(ctx.cancel_token.clone());
        let rx = self
            .feeds
            .lock()
            .unwrap()
            .pop_front()
            .expect("the test fed this run");
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| {
                (
                    item.map(EnvelopeDelta::Llm)
                        .map_err(|message| anyhow::anyhow!(message)),
                    rx,
                )
            })
        })
        .boxed())
    }
}

struct Rig {
    dispatcher: Arc<FlowDispatcher>,
    probe: Arc<Probe>,
    streams: Arc<StreamNode>,
    sla: &'static SlaRegistry,
}

/// Where the frozen clock stands: 30 minutes into an hour-long window, which is
/// also inside a 24 h one.
const CLOCK_START_MS: u64 = 1_700_000_000_000 - (1_700_000_000_000 % 86_400_000) + 1_800_000;

fn rig() -> Rig {
    let db = repository::test_pool();
    let probe = Arc::new(Probe::default());
    let slot: DispatcherSlot = Arc::new(OnceLock::new());
    let streams = Arc::new(StreamNode::default());
    let mut adapters = AdapterRegistry::new();
    adapters.register(Arc::new(
        crate::flow_engine::node_adapters::TriggerNodeAdapter::new(),
    ));
    adapters.register(Arc::new(
        crate::flow_engine::node_adapters::OutputNodeAdapter::new(),
    ));
    adapters.register(Arc::new(SlowNode {
        probe: probe.clone(),
        dispatcher: slot.clone(),
    }));
    adapters.register(Arc::new(ModelCallNode {
        probe: probe.clone(),
        fired: AtomicBool::new(false),
    }));
    adapters.register_stream_producer(streams.clone());
    adapters.register(Arc::new(BusStandIn));
    // Each rig has a registry of its own, so a test never sees the gates of
    // another one running beside it.
    let clock = Arc::new(AtomicU64::new(CLOCK_START_MS));
    let handle = clock.clone();
    let sla: &'static SlaRegistry =
        Box::leak(Box::new(SlaRegistry::with_clock(Arc::new(move || {
            handle.load(Ordering::SeqCst)
        }))));
    // The `llm` dispatcher of the nodes is the real one, wired to a real
    // executor, resolver and catalog, so a model call a node makes takes the
    // path it takes in production.
    let runtime_slot: crate::flow_engine::dispatchers_impl::ModelRuntimeSlot =
        Arc::new(parking_lot::RwLock::new(None));
    let blobs: Arc<dyn BlobStore> =
        Arc::new(crate::flow_engine::blob_store::InMemoryBlobStore::new());
    let mut factory = stub_context_factory();
    factory.llm = Arc::new(
        crate::flow_engine::dispatchers_impl::LlmDispatcherImpl::new(
            runtime_slot.clone(),
            blobs,
            None,
            Arc::new(|| "test-node".to_string()),
        ),
    );
    let dispatcher = Arc::new(FlowDispatcher {
        db: db.clone(),
        cache: FlowCache::new(60),
        registry: Arc::new(adapters),
        ctx_factory: Arc::new(factory),
        addon_flow_blocks: parking_lot::RwLock::new(None),
        process_tool_host: parking_lot::RwLock::new(None),
        process_tool_gate: Arc::new(crate::processes::tool_host::ToolCallGate::default()),
        process_agent_runs: parking_lot::RwLock::new(None),
        agent_service: Arc::new(parking_lot::RwLock::new(None)),
        external_services: ExternalServicesSlot::default(),
        subflow_runner: Arc::new(parking_lot::RwLock::new(None)),
        frame_blobs: Arc::new(crate::flow_engine::blob_store::InMemoryBlobStore::new()),
        process_runtime: parking_lot::Mutex::new(None),
        local_node_id: Arc::new(|| "test-node".to_string()),
        sla: parking_lot::RwLock::new(sla),
    });
    slot.set(Arc::downgrade(&dispatcher)).ok();

    let catalog = Arc::new(crate::services::catalog::CatalogProvider::new());
    let resolver = Arc::new(
        crate::services::runtime::resolver::AliasResolver::new_with_static_id(
            Arc::new(crate::services::handles_cache::LiveHandlesCache::new()),
            "test-node".to_string(),
        ),
    );
    let executor = Arc::new(
        crate::services::runtime::executor::ModelRuntimeExecutor::new(
            catalog.clone(),
            resolver,
            Some(dispatcher.clone()),
            Arc::new(crate::inference::local::LocalInferenceHandler::new(
                crate::inference::shared_inference_manager(),
            )),
            Arc::new(parking_lot::RwLock::new(None)),
            Arc::new(parking_lot::RwLock::new(None)),
            Arc::new(parking_lot::RwLock::new(None)),
            Some(db),
        ),
    );
    *runtime_slot.write() = Some(executor);
    Rig {
        dispatcher,
        probe,
        streams,
        sla,
    }
}

fn slow_flow(delay_ms: u64, reenter: Option<&str>) -> String {
    node_flow(serde_json::json!({
        "delay_ms": delay_ms, "reenter_flow": reenter
    }))
}

fn node_flow(config: serde_json::Value) -> String {
    graph_of("sla_slow", config)
}

fn graph_of(node_type: &str, config: serde_json::Value) -> String {
    serde_json::json!({
        "nodes": [
            {"id": "t", "type": "trigger", "config": {}},
            {"id": "s", "type": node_type, "config": config},
            {"id": "o", "type": "output", "config": {}}
        ],
        "edges": [
            {"from": "t", "to": "s", "from_port": "text", "to_port": "text"},
            {"from": "s", "to": "o", "from_port": "text", "to_port": "text"}
        ]
    })
    .to_string()
}

fn stream_flow() -> String {
    serde_json::json!({
        "nodes": [
            {"id": "t", "type": "trigger", "config": {}},
            {"id": "p", "type": "sla_stream", "config": {}},
            {"id": "o", "type": "output", "config": {"mode": "stream"}}
        ],
        "edges": [
            {"from": "t", "to": "p", "from_port": "text", "to_port": "in"},
            {"from": "p", "to": "o", "from_port": "stream", "to_port": "text"}
        ]
    })
    .to_string()
}

impl Rig {
    fn insert_flow(&self, id: &str, flow_json: &str) {
        let conn = self.dispatcher.db.write().expect("db lock");
        conn.execute(
            "INSERT INTO flows (id, name, flow_json, status) VALUES (?1, ?1, ?2, 'active')",
            rusqlite::params![id, flow_json],
        )
        .expect("insert flow");
    }

    /// Stores a policy and assigns it, then loads the registry from the rows
    /// the way the first dispatch would, so a test that fires requests at once
    /// does not race that first load.
    fn govern(&self, flow_id: &str, spec: SlaPolicySpec) -> Arc<ServiceGate> {
        let policy = repository::create_policy(
            &self.dispatcher.db,
            "org-a",
            "admin",
            &SlaPolicySpec {
                name: format!("policy-{flow_id}"),
                ..spec
            },
        )
        .expect("create policy");
        repository::assign(
            &self.dispatcher.db,
            "org-a",
            "admin",
            "flow",
            flow_id,
            &policy.id,
        )
        .expect("assign policy");
        self.sla
            .refresh_if_stale(&self.dispatcher.db)
            .expect("load policies");
        self.sla.gate(flow_id).expect("gate exists")
    }
}

fn limit(max_concurrency: u32, max_queue: u32, queue_timeout_ms: u32) -> SlaPolicySpec {
    SlaPolicySpec {
        max_concurrency: Some(max_concurrency),
        max_queue: Some(max_queue),
        queue_timeout_ms: Some(queue_timeout_ms),
        ..Default::default()
    }
}

fn api_meta(id: &str) -> FlowRequestMeta {
    FlowRequestMeta::new(id, FlowOrigin::Api, FlowActor::system())
}

fn input() -> FlowEnvelope {
    FlowEnvelope::with_payload(FlowValue::Text("go".into()))
}

fn stats(gate: &ServiceGate) -> GateStats {
    gate.stats()
}

/// Spawns `n` requests for `flow`, each as a top-level API call.
fn spawn_requests(
    rig: &Rig,
    flow: &str,
    n: usize,
) -> Vec<tokio::task::JoinHandle<std::result::Result<FlowExecutionOutcome, DispatchError>>> {
    (0..n)
        .map(|i| {
            let dispatcher = rig.dispatcher.clone();
            let flow = flow.to_string();
            tokio::spawn(async move {
                dispatcher
                    .dispatch_by_flow_id(flow, input(), api_meta(&format!("r{i}")))
                    .await
            })
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_requests_against_a_limit_of_two_never_run_more_than_two_at_once() {
    let rig = rig();
    rig.insert_flow("slow", &slow_flow(150, None));
    let gate = rig.govern("slow", limit(2, 8, 5_000));

    for task in spawn_requests(&rig, "slow", 10) {
        task.await.unwrap().expect("a queued request still runs");
    }

    assert_eq!(rig.probe.peak.load(Ordering::SeqCst), 2);
    assert_eq!(rig.probe.total.load(Ordering::SeqCst), 10);
    let stats = stats(&gate);
    assert_eq!(
        (stats.accepted, stats.ok, stats.in_flight, stats.waiting),
        (10, 10, 0, 0)
    );
    assert_eq!(stats.rejected_concurrency, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_a_stream_cancels_the_run_and_releases_the_slot_as_cancelled() {
    let rig = rig();
    rig.insert_flow("streamer", &stream_flow());
    let gate = rig.govern("streamer", limit(1, 0, 1_000));

    let _feed = rig.streams.feed();
    let meta = api_meta("s1");
    let cancel = meta.cancel_token.clone();
    let exec = rig
        .dispatcher
        .dispatch_by_flow_id_streaming("streamer".into(), None, input(), meta)
        .await
        .expect("the stream starts");
    assert_eq!(stats(&gate).in_flight, 1);
    assert!(!cancel.is_cancelled());

    drop(exec);

    assert!(
        rig.streams.run_token().is_cancelled(),
        "the producer is told to stop before the slot is given away"
    );
    assert!(
        !cancel.is_cancelled(),
        "the caller's own token is not touched"
    );
    let released = stats(&gate);
    assert_eq!(
        (released.in_flight, released.cancelled, released.ok),
        (0, 1, 0)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nested_call_of_the_same_flow_does_not_take_a_second_slot() {
    let rig = rig();
    rig.insert_flow("outer", &slow_flow(10, Some("outer")));
    // No queue and a limit of one: a nested call that asked for a slot would be
    // refused at once, and one that queued would wait for its own caller.
    let gate = rig.govern("outer", limit(1, 0, 1_000));

    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        rig.dispatcher
            .dispatch_by_flow_id("outer".into(), input(), api_meta("o1")),
    )
    .await
    .expect("no deadlock");

    outcome.expect("the outer run and its nested call both finish");
    assert_eq!(
        rig.probe.total.load(Ordering::SeqCst),
        2,
        "outer and nested"
    );
    let stats = stats(&gate);
    assert_eq!(
        (stats.accepted, stats.ok, stats.rejected_concurrency),
        (1, 1, 0)
    );
}

/// Its author may think for half an hour, and real requests must not wait for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trial_waiting_for_its_author_leaves_the_slot_to_a_real_request() {
    let rig = rig();
    rig.insert_flow("slow", &slow_flow(0, None));
    let gate = rig.govern("slow", limit(1, 0, 1_000));
    let mut meta = api_meta("trial");
    let (open, mut steps) = step_trial::open("trial-slot", "author", meta.cancel_token.clone());
    meta.trial = Some(open.trial.clone());
    let dispatcher = rig.dispatcher.clone();
    let trial = tokio::spawn(async move {
        dispatcher
            .dispatch_by_flow_id("slow".into(), input(), meta)
            .await
    });
    while steps.recv().await.expect("the trial goes on").state != StepState::Waiting {}
    assert_eq!(stats(&gate).in_flight, 0);

    rig.dispatcher
        .dispatch_by_flow_id("slow".into(), input(), api_meta("real"))
        .await
        .expect("the only slot is free");
    step_trial::command("trial-slot", "author", Command::Stop).unwrap();
    let _ = trial.await.unwrap();
    assert_eq!(
        rig.probe.total.load(Ordering::SeqCst),
        1,
        "the block ran for the real request only"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pinned_run_cannot_spend_an_admission_taken_for_another_flow() {
    let rig = rig();
    rig.insert_flow("other", &slow_flow(0, None));
    let gate = rig.govern(
        "other",
        SlaPolicySpec {
            max_concurrency: Some(1),
            call_limit: Some(1),
            call_window_secs: Some(3_600),
            ..Default::default()
        },
    );
    let mut meta = api_meta("p1");
    let admission = rig
        .dispatcher
        .admit_run("other", "", &mut meta, AdmitOrigin::Request)
        .await
        .expect("admitted for `other`");
    assert_eq!(stats(&gate).in_flight, 1);

    let snapshot = PinnedFlowSnapshot {
        flow_id: "pinned".into(),
        source_version: 1,
        graph_json: slow_flow(0, None),
        graph_sha256: String::new(),
    };
    let result = rig
        .dispatcher
        .dispatch_pinned_flow_admitted(&snapshot, input(), meta, admission)
        .await;

    assert!(
        matches!(result, Err(DispatchError::Internal(_))),
        "{result:?}"
    );
    let after = stats(&gate);
    assert_eq!(
        (after.in_flight, after.accepted, after.window_calls),
        (0, 0, 0),
        "the refused admission is given back"
    );
}

/// A run is counted in the traffic statistics under the topics of the
/// definition that ran (`CompiledFlow::stats_binding`), so who may see it is
/// decided by those topics and not by whatever the flow reads later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_is_counted_under_the_topics_of_the_definition_that_ran() {
    use crate::metrics::traffic::{self, TrafficKind};
    let rig = rig();
    let flow_id = format!("bound-{}", uuid::Uuid::new_v4());
    rig.insert_flow(
        &flow_id,
        &graph_of(
            crate::flow_engine::node_adapters::bus_publish::NODE_TYPE,
            serde_json::json!({"instance_id": " inst-1 ", "topic": "orders"}),
        ),
    );
    rig.dispatcher
        .dispatch_by_flow_id(flow_id.clone(), input(), api_meta("b1"))
        .await
        .expect("the run finishes");

    let binding = traffic::flow_binding([("inst-1", "orders")]);
    let counted: Vec<String> = traffic::recorder()
        .snapshot()
        .into_iter()
        .filter(|(key, _)| {
            key.kind == TrafficKind::Flow && key.subject.starts_with(&format!("{flow_id}\u{1f}"))
        })
        .map(|(key, _)| key.subject)
        .collect();
    assert_eq!(counted, [traffic::subject(&[&flow_id, "api", &binding])]);
}
