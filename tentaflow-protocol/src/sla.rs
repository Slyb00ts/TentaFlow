// =============================================================================
// File: sla.rs
// Purpose: Binary CBOR protocol for service SLA policies (TB-03): the named
//          limit sets an administrator edits, their assignment to flows, the
//          live state of a governed flow and the breach history. The limits
//          themselves (concurrency, call window, timeout, thresholds) are
//          enforced on every node from replicated data; the state shown here is
//          the answering node's own.
//
//          Append-only, and a rename is the one change that breaks every
//          deployed peer while the round-trip tests stay green - ciborium tags
//          by NAME. A field added later MUST carry `#[serde(default)]`.
// Example: MessageBody::SlaBody(SlaPayload::PolicyListRequest { org_id: None })
// =============================================================================

use serde::{Deserialize, Serialize};

/// What an administrator edits. `None` means "no such limit".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlaPolicySpecWire {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Parallel executions per governed service (1..=1024).
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    /// Callers that may wait above the concurrency limit (0..=10000).
    #[serde(default)]
    pub max_queue: Option<u32>,
    #[serde(default)]
    pub queue_timeout_ms: Option<u32>,
    /// Set together with `call_window_secs` or not at all.
    #[serde(default)]
    pub call_limit: Option<u32>,
    /// 1, 60, 3600 or 86400: a clock-aligned fixed window, counted per node.
    #[serde(default)]
    pub call_window_secs: Option<u32>,
    #[serde(default)]
    pub timeout_ms: Option<u32>,
    #[serde(default)]
    pub latency_p95_ms: Option<u32>,
    #[serde(default)]
    pub error_rate_pct: Option<u32>,
    #[serde(default)]
    pub warn_at_pct: Option<u32>,
    /// "partition" (default) or "none"; only a bus consumer reads it.
    #[serde(default = "default_ordering")]
    pub ordering: String,
}

fn default_ordering() -> String {
    "partition".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlaPolicyWire {
    pub id: String,
    #[serde(default)]
    pub org_id: String,
    pub spec: SlaPolicySpecWire,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
    #[serde(default)]
    pub updated_by: String,
    /// How many flows the policy governs. Filled by the list; `0` elsewhere.
    #[serde(default)]
    pub assigned_flows: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlaAssignmentWire {
    pub flow_id: String,
    pub policy_id: String,
    #[serde(default)]
    pub assigned_at_ms: i64,
    #[serde(default)]
    pub assigned_by: String,
}

/// A refusal the screen turns into a message of its own language. `code` is
/// stable: `invalid_value` (`field` names the offending input), `name_taken`,
/// `policy_in_use` (`assignments` says how many), `system_flow`,
/// `governed_elsewhere` (another organization already governs the flow),
/// `storage_error`. `detail` is English text for logs, never for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlaErrorWire {
    pub code: String,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub assignments: Option<u32>,
    #[serde(default)]
    pub detail: String,
}

/// The call window of one governed flow on the answering node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlaWindowWire {
    /// Calls counted against the limit in this window.
    #[serde(default)]
    pub used: u32,
    #[serde(default)]
    pub limit: u32,
    #[serde(default)]
    pub window_secs: u32,
    /// Unix milliseconds when the window resets.
    #[serde(default)]
    pub resets_at_ms: u64,
}

/// What the evaluator saw over its last window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlaEvaluationWire {
    #[serde(default)]
    pub at_ms: u64,
    #[serde(default)]
    pub span_ms: u64,
    #[serde(default)]
    pub finished: u64,
    #[serde(default)]
    pub errors: u64,
    #[serde(default)]
    pub timeouts: u64,
    #[serde(default)]
    pub rejected_calls: u64,
    #[serde(default)]
    pub rejected_concurrency: u64,
    #[serde(default)]
    pub p95_ms: Option<f64>,
    #[serde(default)]
    pub error_rate_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlaBreachWire {
    pub id: String,
    #[serde(default)]
    pub flow_id: String,
    #[serde(default)]
    pub policy_id: String,
    /// "calls_warn" | "calls_limit" | "concurrency_saturated" | "latency" |
    /// "errors" | "timeouts".
    #[serde(default)]
    pub kind: String,
    /// "ms" | "percent" | "calls": what `threshold` and `peak_value` count.
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub node_id: String,
    #[serde(default)]
    pub threshold: f64,
    #[serde(default)]
    pub peak_value: f64,
    #[serde(default)]
    pub raised_at_ms: i64,
    /// `None` while the breach is open.
    #[serde(default)]
    pub resolved_at_ms: Option<i64>,
    /// The policy's calls-per-window limit; set for `calls_warn` and
    /// `calls_limit`, `None` for the other kinds. Together with `peak_calls`
    /// it words the row as "48/60".
    #[serde(default)]
    pub call_limit: Option<u64>,
    /// The highest absolute call count seen while the breach is open; set with
    /// `call_limit`.
    #[serde(default)]
    pub peak_calls: Option<u64>,
}

/// The state of one governed flow on the answering node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlaFlowStatusWire {
    pub flow_id: String,
    #[serde(default)]
    pub policy_id: String,
    /// "ok" | "warn" | "breach", see [`SlaBrief::state`].
    #[serde(default)]
    pub state: String,
    /// Calls running now.
    #[serde(default)]
    pub in_flight: u32,
    /// Callers waiting for a free slot.
    #[serde(default)]
    pub waiting: u32,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    pub window: Option<SlaWindowWire>,
    /// `None` until the evaluator has looked at the flow.
    #[serde(default)]
    pub evaluation: Option<SlaEvaluationWire>,
    /// Refusals since the node started.
    #[serde(default)]
    pub rejected_calls_total: u64,
    #[serde(default)]
    pub rejected_concurrency_total: u64,
    /// Refusals since local midnight on the answering node.
    #[serde(default)]
    pub rejected_calls_today: u64,
    #[serde(default)]
    pub rejected_concurrency_today: u64,
    #[serde(default)]
    pub open_breaches: Vec<SlaBreachWire>,
}

/// The small form of a flow's SLA state the flow list carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlaBrief {
    /// "ok" | "warn" (only a call-window warning is open) | "breach" (any
    /// other breach is open).
    pub state: String,
    #[serde(default)]
    pub in_flight: u32,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    pub window_used: Option<u32>,
    #[serde(default)]
    pub window_limit: Option<u32>,
    /// Another organization's policy governs the flow. The numbers above are
    /// what the caller's own callers meet; the policy itself (id, name) is not
    /// shown, and `sla_policy_id` of the flow stays empty.
    #[serde(default)]
    pub governed_elsewhere: bool,
}

/// Request and response of the SLA family. Reads honour `org_id` only for the
/// platform super-admin; for everyone else the caller's own organization is
/// the only one there is, whatever the request names. Writes always act on the
/// caller's organization and need `sla.manage`; assigning also needs the right
/// to edit flows. A policy or a flow of another organization answers
/// `not_found`, as one that does not exist does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SlaPayload {
    PolicyListRequest {
        #[serde(default)]
        org_id: Option<String>,
    },
    PolicyListResponse {
        #[serde(default)]
        policies: Vec<SlaPolicyWire>,
        /// Whether the caller may create, change, delete and assign.
        #[serde(default)]
        can_manage: bool,
    },
    PolicyGetRequest {
        #[serde(default)]
        policy_id: String,
        #[serde(default)]
        org_id: Option<String>,
    },
    PolicyGetResponse {
        policy: SlaPolicyWire,
        /// The flows the policy governs.
        #[serde(default)]
        flow_ids: Vec<String>,
    },
    /// `policy_id: None` creates, `Some` replaces the whole spec.
    PolicyUpsertRequest {
        #[serde(default)]
        policy_id: Option<String>,
        #[serde(default)]
        spec: SlaPolicySpecWire,
    },
    PolicyUpsertResponse {
        /// `None` when `error` says why the write was refused.
        #[serde(default)]
        policy: Option<SlaPolicyWire>,
        #[serde(default)]
        created: bool,
        #[serde(default)]
        error: Option<SlaErrorWire>,
    },
    PolicyDeleteRequest {
        #[serde(default)]
        policy_id: String,
    },
    PolicyDeleteResponse {
        #[serde(default)]
        error: Option<SlaErrorWire>,
    },
    AssignRequest {
        #[serde(default)]
        flow_id: String,
        #[serde(default)]
        policy_id: String,
    },
    AssignResponse {
        #[serde(default)]
        assignment: Option<SlaAssignmentWire>,
        #[serde(default)]
        error: Option<SlaErrorWire>,
    },
    UnassignRequest {
        #[serde(default)]
        flow_id: String,
    },
    UnassignResponse {
        /// `false` when the flow had no policy.
        #[serde(default)]
        removed: bool,
        /// `governed_elsewhere` when another organization governs the flow.
        #[serde(default)]
        error: Option<SlaErrorWire>,
    },
    /// One governed flow, or every governed flow of the organization.
    StatusRequest {
        #[serde(default)]
        flow_id: Option<String>,
        #[serde(default)]
        org_id: Option<String>,
    },
    StatusResponse {
        #[serde(default)]
        statuses: Vec<SlaFlowStatusWire>,
    },
    BreachListRequest {
        #[serde(default)]
        flow_id: Option<String>,
        #[serde(default)]
        open_only: bool,
        #[serde(default)]
        offset: u32,
        /// `0` asks for the default page; the server caps it at 200.
        #[serde(default)]
        limit: u32,
        #[serde(default)]
        org_id: Option<String>,
    },
    BreachListResponse {
        /// Newest first.
        #[serde(default)]
        breaches: Vec<SlaBreachWire>,
        /// What the filter matches, whatever the page.
        #[serde(default)]
        total: u64,
    },
}
