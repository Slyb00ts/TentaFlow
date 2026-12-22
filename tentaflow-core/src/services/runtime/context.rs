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
    pub fn new(user: Option<UserContext>, origin: FlowOrigin, actor: FlowActor) -> Self {
        Self {
            user,
            addon_id: None,
            org_id: None,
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

    pub(crate) fn bind_flow(&self, meta: &mut crate::flow_engine::dispatcher::FlowRequestMeta) {
        meta.addon_id = self.addon_id.clone();
        meta.org_id = self.org_id.clone();
        meta.nested_in_run = self.nested_in_run;
        if let Some(input) = &self.private_documents {
            meta.org_id = input.org_id.clone();
            meta.settle = std::sync::Arc::new(input.for_run());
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
