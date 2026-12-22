// =============================================================================
// File: services/runtime/context.rs
// Per-request bookkeeping shared across the runtime layer. Carries identity
// (user → ACL), recursion guards (mesh hop count, alias chain depth, flow
// nesting), and a metadata bag for telemetry. Cheap to clone - adapters and
// strategies pass it by value into nested dispatches.
// =============================================================================

use crate::auth::acl::UserContext;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};

/// Hard ceilings - anything deeper trips the guard rather than risk an
/// infinite chain. `MAX_HOP_COUNT` mirrors the legacy `MAX_HOPS` in
/// `routing/middleware.rs` so a request bouncing through both old and
/// new dispatch layers cannot exceed a single shared budget.
pub const MAX_HOP_COUNT: u8 = 3;
pub const MAX_ALIAS_DEPTH: usize = 8;
pub const MAX_FLOW_DEPTH: usize = 3;

/// Metadata key used to carry the forward-side hop count across mesh
/// boundaries. Reverse handlers read this and refuse to dispatch when
/// the value is already at or above `MAX_HOP_COUNT` - that cuts off
/// A→B→A cycles that would otherwise reset hop tracking on each node
/// (Codex R3b.7 H2).
pub const MESH_HOP_HEADER: &str = "x-tentaflow-mesh-hop";
pub(super) const MESH_EXACT_MODEL_HEADER: &str = "x-tentaflow-exact-model";

/// Tracing breadcrumbs captured during dispatch - surfaced on the
/// response metadata so the GUI can show "served by node X via alias Y".
/// A near-twin lives in `routing/middleware::RouteMetadata` for the
/// legacy dispatch path; the two will collapse into one once handlers
/// stop calling `Router::route_chat_completion` directly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteMetadata {
    /// Node that ran the request end-to-end (`local_node_id` for in-process,
    /// peer node id for forwarded calls).
    pub served_by_node: Option<String>,
    /// REAL model name of the winning `ResolvedExecutionTarget` (the model
    /// that actually served the request), NOT the requested alias. Filled
    /// from `ResolvedExecutionTarget::requested_model()` of the candidate the
    /// failover loop landed on - for MeshForward the wire response echoes the
    /// alias as `model`, so audit telemetry (alias_calls.target_used) must
    /// read this field instead of the response body.
    pub served_model: Option<String>,
    /// `embedded` / `http` / `quic` / `mesh_forward` / `flow_engine` -
    /// matches existing `routing::RouteMetadata` strings so the OpenAI
    /// response shape stays stable.
    pub backend_type: Option<String>,
    /// `direct` / `first_available` / `round_robin`.
    pub strategy_used: Option<String>,
    /// How many fallback targets we tried before this hit landed.
    pub fallbacks_tried: u32,
}

/// Per-request runtime context. Construct via `ExecutionContext::new`
/// for top-level dispatch. Recursive dispatch checks alias, flow and
/// mesh depth before crossing the corresponding boundary.
///
/// Deliberately NOT `Default`: `origin` / `actor` are server-minted provenance
/// (§2.5, §3 invariant 1) and a defaulted context is exactly the silent
/// `system` stamp the constructor argument exists to prevent.
#[derive(Debug, Clone)]
pub struct ExecutionContext {
    pub(crate) lineage: crate::compliance::governance::jobs::Lineage,
    pub(crate) operation_id: String,
    pub(crate) target_node: Option<String>,
    pub(crate) forwarded: Option<super::protection::forward::Permit>,
    pub(crate) task_kind: Option<&'static str>,
    /// User identity for ACL gating. `None` is reserved for internal
    /// callers (addons, reverse mesh, translate) that bypass user-level
    /// ACL by design.
    pub user: Option<UserContext>,
    /// RAG E1.0 - tożsamość addona-callera (== instance_id) zasiana z
    /// `CallerContext.addon_id` w `service_call.rs`. Przeprowadzana do
    /// `FlowRequestMeta.addon_id` w gałęziach `ResolvedExecutionTarget::Flow`
    /// (chat/embeddings/rerank/tts), żeby węzeł retrievalu w query-flow wiedział
    /// w którą przestrzeń instancji uderzać. `None` dla wywołań nie-addonowych
    /// (routing /v1 user, kamera, agent).
    pub addon_id: Option<String>,
    /// RAG E1.0 - organizacja-właściciel (`CallerContext.org_id`). `None` =>
    /// domyślny tenant. Przeprowadzana razem z `addon_id`.
    pub org_id: Option<String>,
    /// §2.5 - where the request entered the system, stamped by the entry point
    /// and copied into `FlowRequestMeta` when the runtime resolves onto a flow
    /// target. A mandatory constructor argument, so an entry point that forgets
    /// to say where a request came from fails to compile.
    pub origin: FlowOrigin,
    /// §2.5 - the authenticated caller, resolved at authorization time. Kept as
    /// one value (not three loose strings) so no layer can pair the wrong id
    /// with the wrong kind.
    pub actor: FlowActor,
    /// Mesh depth on entry to this node, shared by all candidate attempts.
    pub hop_count: u8,
    /// Stack of flow ids currently executing. A flow that resolves into
    /// another flow pushes onto this stack; a 4th entry would mean a
    /// deeply nested user flow, which we reject as a config mistake.
    pub flow_stack: Vec<String>,
    /// Stack of alias names currently being resolved. Each `enter_alias`
    /// pushes; cycle detection compares against existing entries.
    pub alias_stack: Vec<String>,
    /// Telemetry bag - populated as dispatch proceeds, returned on the
    /// final response.
    pub route_metadata: RouteMetadata,
    /// The call comes from a node of a flow run that is executing now (see
    /// `CallProvenance::nested_in_run`). Copied onto `FlowRequestMeta` when a
    /// model resolves onto a flow, so the nested run takes no SLA slot.
    pub nested_in_run: bool,
    /// Follows a protected document through aliases into a nested flow.
    pub(crate) private_documents:
        Option<std::sync::Arc<crate::flow_engine::node_adapter::DocumentInput>>,
    /// Chat and embeddings require a concrete service. STT also refuses
    /// to replace an unavailable target with another local service.
    pub exact_model: bool,
}

/// Reasons an `enter_*` call refused to descend further. Always actionable
/// - the caller maps to a user-facing error (loop detected, too deep).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContextLimitError {
    #[error("alias chain exceeded depth {limit} at '{name}'")]
    MaxAliasDepth { name: String, limit: usize },
    #[error("alias cycle detected at '{name}' (chain: {chain})")]
    AliasCycle { name: String, chain: String },
    #[error("flow recursion exceeded depth {limit} at flow_id={flow_id}")]
    MaxFlowDepth { flow_id: String, limit: usize },
    #[error("mesh forward exceeded {limit} hops")]
    MaxHopCount { limit: u8 },
}

impl ExecutionContext {
    /// The peer supplies compute, while the originating user stays on the
    /// initiator. A reverse call cannot forward to another peer.
    pub(crate) fn mesh_reverse(metadata: Option<&[(String, String)]>) -> Self {
        let mut ctx = Self::new(
            None,
            FlowOrigin::Mesh,
            FlowActor::system_component("mesh_peer"),
        );
        ctx.hop_count = MAX_HOP_COUNT;
        ctx.exact_model = metadata.is_some_and(|headers| {
            headers
                .iter()
                .any(|(key, value)| key == MESH_EXACT_MODEL_HEADER && value == "1")
        });
        ctx
    }

    /// Top-level entry - used by HTTP / binary RPC / WebSocket handlers.
    ///
    /// §2.5: `origin` and `actor` are mandatory positional arguments. There is
    /// no defaulted variant and no optional `with_provenance` step, so a caller
    /// that does not say where the request came from fails to COMPILE instead
    /// of silently logging `system`. A caller with genuinely no external
    /// provenance passes `FlowOrigin::System` + `FlowActor::system()`
    /// explicitly, which is a statement rather than an omission.
    pub(crate) fn from_provenance(caller:crate::flow_engine::dispatcher::CallProvenance)->Self{
        let mut ctx=Self::new(None,caller.origin,caller.actor);
        ctx.org_id=caller.org_id;
        ctx.lineage=caller.lineage.unwrap_or_default();
        ctx.nested_in_run=caller.nested_in_run;
        ctx.exact_model=caller.exact_model;
        ctx.task_kind=caller.task_kind;
        ctx.private_documents=caller.private_documents;
        ctx
    }

    pub fn new(user: Option<UserContext>, origin: FlowOrigin, actor: FlowActor) -> Self {
        Self {
            org_id: user.as_ref().and_then(|u| u.org_id.clone()),
            user,
            addon_id: None,
            lineage: Default::default(),
            operation_id: crate::compliance::governance::id(),
            target_node: None,
            forwarded: None,
            task_kind: None,
            origin,
            actor,
            hop_count: 0,
            flow_stack: Vec::new(),
            alias_stack: Vec::new(),
            route_metadata: RouteMetadata::default(),
            nested_in_run: false,
            private_documents: None,
            exact_model: false,
        }
    }

    /// RAG E1.0 - zasiewa tożsamość addona-callera (instance_id) i org. Wołane w
    /// `service_call.rs` z `req.caller`, żeby executor mógł ją przepisać do
    /// `FlowRequestMeta` dla flow-targetu. Builder (zwraca `self`) - zwięzłe
    /// wpięcie tuż po `ExecutionContext::new`.
    pub fn with_addon_identity(mut self, addon_id: Option<String>, org_id: Option<String>) -> Self {
        self.addon_id = addon_id;
        self.org_id = org_id;
        self
    }

    /// Makes the call part of the run an addon was called from and names the addon in its
    /// evidence. Access keeps following `user` and `actor`: belonging to a run opens nothing the
    /// addon could not reach alone.
    pub(crate) fn join_run(
        &mut self,
        parent: Option<&crate::flow_engine::dispatchers::ParentRun>,
        caller: Option<&crate::addon::AddonCaller>,
    ) {
        self.nested_in_run = parent.is_some();
        if let Some(work) = parent.and_then(|parent| parent.work()) {
            self.lineage = work.lineage.clone();
            self.private_documents = work.documents.clone();
        }
        if let Some(caller) = caller {
            caller.mark(&mut self.lineage);
        }
    }

    pub(crate) fn bind_flow(&self, meta: &mut crate::flow_engine::dispatcher::FlowRequestMeta) {
        meta.addon_id = self.addon_id.clone();
        meta.org_id = self.org_id.clone();
        meta.nested_in_run = self.nested_in_run;
        if let Some(input) = &self.private_documents {
            meta.org_id = input.org_id.clone();
            meta.settle = std::sync::Arc::new(input.for_run());
        }
        *meta.settle.lineage.lock() = self.lineage.clone();
        if self.lineage.session.is_some() && !self.lineage.guest {
            meta.session_id = self.lineage.session.clone();
        }
    }

    /// Top-level entry seeded with an inherited flow nesting depth (RAG C2).
    /// Capability dispatchers (reranker/embeddings) build a fresh runtime
    /// context per call; when the calling flow node already sits `depth`
    /// flows deep, seeding the `flow_stack` with that many placeholders makes
    /// the runtime `MAX_FLOW_DEPTH` guard account for the inbound depth, so a
    /// self-referential rerank/embeddings flow trips the limit instead of
    /// recursing forever (each re-entry would otherwise reset to 0).
    pub fn new_with_flow_depth(
        user: Option<UserContext>,
        depth: u8,
        origin: FlowOrigin,
        actor: FlowActor,
    ) -> Self {
        let mut ctx = Self::new(user, origin, actor);
        // Cap przy zasiewie - głębokość ponad limit i tak natychmiast trafi
        // w guard przy pierwszym `enter_flow`, nie potrzeba dłuższego wektora.
        let seed = (depth as usize).min(MAX_FLOW_DEPTH);
        ctx.flow_stack = (0..seed).map(|i| format!("__inherited_{i}")).collect();
        ctx
    }

    /// Push an alias onto the resolution chain. Returns `Err` when the
    /// limit is exceeded or the same alias appears twice (cycle).
    pub fn enter_alias(&mut self, alias: &str) -> Result<(), ContextLimitError> {
        if self.alias_stack.iter().any(|a| a == alias) {
            return Err(ContextLimitError::AliasCycle {
                name: alias.to_string(),
                chain: self.alias_stack.join(" → "),
            });
        }
        if self.alias_stack.len() >= MAX_ALIAS_DEPTH {
            return Err(ContextLimitError::MaxAliasDepth {
                name: alias.to_string(),
                limit: MAX_ALIAS_DEPTH,
            });
        }
        self.alias_stack.push(alias.to_string());
        Ok(())
    }

    /// Pop the most recent alias off the stack - call this on the way out
    /// of a resolution branch so a parallel branch can reuse the slot.
    pub fn leave_alias(&mut self) {
        self.alias_stack.pop();
    }

    /// Whether the call acts as the service account of a `bus_consume` flow:
    /// the bus reactor's run, under an API key bound to no user.
    pub fn is_bus_service_account(&self) -> bool {
        self.origin == FlowOrigin::Bus
            && self.actor.kind() == crate::auth::actor::ActorKind::ApiKey
            && self.actor.user_id().is_none()
    }

    /// Push a flow id onto the recursion stack.
    pub fn enter_flow(&mut self, flow_id: &str) -> Result<(), ContextLimitError> {
        if self.flow_stack.len() >= MAX_FLOW_DEPTH {
            return Err(ContextLimitError::MaxFlowDepth {
                flow_id: flow_id.to_string(),
                limit: MAX_FLOW_DEPTH,
            });
        }
        self.flow_stack.push(flow_id.to_string());
        Ok(())
    }

    pub fn leave_flow(&mut self) {
        self.flow_stack.pop();
    }

    /// Failed peers are siblings in the route, not additional hops.
    pub(super) fn next_hop(&self) -> Result<u8, ContextLimitError> {
        if self.hop_count >= MAX_HOP_COUNT {
            return Err(ContextLimitError::MaxHopCount {
                limit: MAX_HOP_COUNT,
            });
        }
        Ok(self.hop_count + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_keep_the_route_depth_and_a_reverse_request_cannot_be_forwarded() {
        let local = ExecutionContext::new(None, FlowOrigin::System, FlowActor::system());
        for _ in 0..=MAX_HOP_COUNT {
            assert_eq!(local.next_hop().unwrap(), 1);
        }
        let peer = ExecutionContext::mesh_reverse(None);
        assert!(matches!(
            peer.next_hop(),
            Err(ContextLimitError::MaxHopCount { .. })
        ));
    }

    #[test]
    fn alias_cycle_is_caught_before_depth_limit() {
        let mut ctx = ExecutionContext::new(None, FlowOrigin::System, FlowActor::system());
        ctx.enter_alias("a").unwrap();
        ctx.enter_alias("b").unwrap();
        let err = ctx.enter_alias("a").unwrap_err();
        match err {
            ContextLimitError::AliasCycle { name, chain } => {
                assert_eq!(name, "a");
                assert_eq!(chain, "a → b");
            }
            other => panic!("expected AliasCycle, got {:?}", other),
        }
    }

    /// A task has one account and one conversation, and a call recorded under others is refused
    /// as a conflict. So what an addon does inside a run is recorded as the run's, with the
    /// sources of its own branch only, while its access stays its own.
    #[test]
    fn an_addon_inside_a_run_shares_its_evidence_and_not_its_rights() {
        use crate::addon::AddonCallProvenance;
        use crate::auth::actor::ActorKind;
        use crate::compliance::ai_gateway::AiGatewayContext;
        use crate::compliance::governance::{
            catalog,
            jobs::{Attempt, Evidence, Trace},
            material::{self, Part},
            passages::Passage,
            Error,
        };
        use crate::compliance::privacy::inspection::Vault;
        use crate::flow_engine::dispatcher::FlowRequestMeta;
        use crate::flow_engine::dispatchers::ParentRun;
        use crate::flow_engine::envelope::FlowEnvelope;
        use crate::flow_engine::node_adapter::test_support::stub_ctx;

        const ORG: &str = "org-default";
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let (_, key) = crate::db::repository::create_api_key(
            &db,
            "verifier",
            "sk-...abcdef",
            "Import",
            "general",
            None,
            60,
        )
        .unwrap();
        let trace = |ctx: &ExecutionContext| {
            let org = ctx.org_id.as_deref();
            Trace::resolve(&db, "node", org, &ctx.actor, ctx.origin, &ctx.lineage).unwrap()
        };
        let record = |ctx: &ExecutionContext| {
            let trace = trace(ctx);
            let inputs = ctx.lineage.resolve_inputs(&db, &trace).unwrap();
            let evidence = Evidence {
                operation_id: ctx.operation_id.clone(),
                parent_operation: None,
                kind: "chat".into(),
                model: "m".into(),
                version: "1".into(),
                version_source: "provider".into(),
                role: "primary".into(),
                node: "node".into(),
                inputs: inputs.clone(),
                personal: "no".into(),
            };
            let attempt = Attempt::begin(&db, &trace, evidence).expect("the account of the task");
            attempt.finish("completed").unwrap();
            assert_eq!(trace.performer.unwrap().id, ctx.actor.id().unwrap());
            let who = (trace.actor_kind, trace.actor_id);
            (trace.task_id, trace.run_id, who, inputs)
        };
        let direct = |ctx: &ExecutionContext| {
            let parts = vec![Part::text("a record of another system")];
            let handed = material::bind(&db, &trace(ctx), &ctx.lineage, parts).unwrap();
            handed.len()
        };
        let addon = FlowActor::addon("addon-1");
        // The user the worker was lent to is no reason to record, or refuse, the work of a run
        // otherwise.
        let provenance = AddonCallProvenance::addon().on_behalf_of(Some("someone"));
        let called = |parent: Option<ParentRun>| {
            let mut ctx = ExecutionContext::new(None, FlowOrigin::Bus, addon.clone())
                .with_addon_identity(Some("addon-1".into()), Some(ORG.into()));
            let caller = provenance.caller("addon-1");
            ctx.join_run(parent.as_ref(), Some(&caller));
            assert_eq!(ctx.actor, addon);
            assert!(ctx.user.is_none() && !ctx.is_bus_service_account());
            assert!(ctx.lineage.grants.is_empty());
            ctx
        };

        let mut run = stub_ctx();
        run.request_id = "run".into();
        run.session_id = Some("talk".into());
        run.org_id = Some(ORG.into());
        run.origin = FlowOrigin::Bus;
        run.actor_kind = ActorKind::ApiKey;
        run.actor_id = Some(key.clone());
        let given = catalog::register(
            &db,
            ORG,
            catalog::Source {
                kind: "file",
                namespace: "project",
                native_id: "offer",
                name: "offer",
                owner: None,
                source_version: "1",
                digest: &"1".repeat(64),
                manifest: &serde_json::json!({}),
            },
        )
        .unwrap();
        run.settle.lineage.lock().inputs.push(given);
        let fragment = |file: &str| Passage::part("project:p", file, 0, "text", "text");
        let mut sibling = run.clone();
        sibling.passages.insert(fragment("sibling"));
        run.passages.insert(fragment("used"));
        let own = ExecutionContext::from_provenance(run.provenance());
        let unmasking = Vault::new(&trace(&own)).unwrap().grant("m".into(), 60);
        run.settle.lineage.lock().grants.push(unmasking.unwrap());

        let expected = record(&own);
        assert_eq!(expected.2, ("api_key".to_owned(), key));
        assert_eq!(expected.3.len(), 2);
        assert_eq!(direct(&own), 0);

        let block = called(Some(ParentRun::of_block(&run)));
        assert_eq!(record(&block), expected);
        assert_eq!(block.lineage.passages, run.passages);
        assert_eq!(direct(&block), 1);

        // The arguments of a tool are the model's own words.
        let tool = record(&called(Some(ParentRun::of_tool(&run))));
        assert_eq!(
            (&tool.0, &tool.1, &tool.2),
            (&expected.0, &expected.1, &expected.2)
        );
        assert!(tool.3.is_empty());

        // A flow the addon starts, by either way in, and an addon called by that flow.
        let mut resolved = FlowRequestMeta::new("nested", block.origin, addon.clone());
        block.bind_flow(&mut resolved);
        let mut routed = FlowRequestMeta::new("nested", block.origin, addon.clone());
        let context = AiGatewayContext {
            parent_run: Some(ParentRun::of_block(&run)),
            org_id: Some(ORG.into()),
            ..Default::default()
        };
        crate::routing::apply_caller_scope(&mut FlowEnvelope::empty(), &mut routed, Some(&context));
        for meta in [resolved, routed] {
            assert_eq!(meta.session_id, None, "the conversation is the run's");
            let mut nested = stub_ctx();
            nested.request_id = meta.request_id;
            nested.org_id = meta.org_id;
            nested.origin = meta.origin;
            nested.actor_kind = meta.actor_kind;
            nested.actor_id = meta.actor_id;
            nested.settle = meta.settle;
            let inside = ExecutionContext::from_provenance(nested.provenance());
            assert_eq!(record(&inside), expected);
            let deeper = called(Some(ParentRun::of_block(&nested)));
            assert_eq!(record(&deeper), expected);
        }

        // Outside a run the same call is a request of that user, who is no member here.
        let mut alone = called(None);
        let refused = Trace::resolve(&db, "node", Some(ORG), &addon, alone.origin, &alone.lineage);
        assert!(matches!(refused, Err(Error::Denied)));

        alone.lineage.behalf = None;
        let alone = record(&alone);
        assert_ne!(alone.0, expected.0);
        assert_eq!(alone.2, ("addon".to_owned(), "addon-1".to_owned()));
        assert!(alone.1.is_none() && alone.3.is_empty());
    }

    /// RAG C2 (bug 1, recursion guard): kontekst zasiany odziedziczoną
    /// głębokością NIE startuje od zera. Gdy węzeł flow (`subflow_depth`)
    /// dispatchuje reranker/embeddings, świeży runtime-context dziedziczy tę
    /// głębokość, więc kolejne `enter_flow` narasta od niej zamiast resetować
    /// do 0 - self-referencyjny rerank-flow trafia w `MAX_FLOW_DEPTH`.
    #[test]
    fn seeded_flow_depth_does_not_reset_the_guard() {
        // Re-wejście na głębokości 1: jeden `enter_flow` jeszcze przejdzie
        // (1 → 2 → 3), czwarty trafia w limit.
        let mut ctx =
            ExecutionContext::new_with_flow_depth(None, 1, FlowOrigin::System, FlowActor::system());
        assert_eq!(ctx.flow_stack.len(), 1);
        ctx.enter_flow("a").unwrap();
        ctx.enter_flow("b").unwrap();
        let err = ctx.enter_flow("c").unwrap_err();
        assert!(matches!(err, ContextLimitError::MaxFlowDepth { .. }));
    }
}
