// =============================================================================
// File: protocol/flow.rs - flow invoke/status/cancel host-function ABI payloads
// Purpose: single source of truth for the CBOR request/response structs of the
// three `flow_*_v1` host functions. Shared verbatim by the core host (decode
// input / encode output) and the addon SDK (encode input / decode output) so
// the wire format cannot drift. Maps use integer keys via `#[cbor(map)]` +
// `#[n(N)]`.
//
// The flow input and result are free-form `Value`s. Core converts them to and
// from the flow runtime's `toml::Value` at the host boundary; a value TOML
// cannot hold (null, a byte string, a non-text map key, an integer above
// `i64::MAX`) is refused there.
// Example:
//   let input = FlowInvokeInput { flow_id: "classify".into(),
//       input: Some(Value::Map(vec![])), wait_ms: 0 };
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

// -----------------------------------------------------------------------------
// Input payloads
// -----------------------------------------------------------------------------

/// Input for `flow_invoke_v1`. `input` is forwarded to every operator and
/// must be a map with text keys (a TOML table); `None` is an empty table. `wait_ms = 0` returns immediately; `> 0` waits up to the
/// host cap.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FlowInvokeInput {
    #[n(0)]
    pub flow_id: String,
    #[n(1)]
    pub input: Option<Value>,
    #[n(2)]
    pub wait_ms: u32,
}

/// Input carrying a single `invocation_id` - shared by `status` / `cancel`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FlowInvocationIdInput {
    #[n(0)]
    pub invocation_id: String,
}

// -----------------------------------------------------------------------------
// Output payloads
// -----------------------------------------------------------------------------

wire_enum! {
    /// State of one flow invocation.
    pub enum FlowInvocationStatus {
        Running = 0 => "running",
        Completed = 1 => "completed",
        Failed = 2 => "failed",
        Cancelled = 3 => "cancelled",
    }
}

/// Output of `flow_invoke_v1` / `flow_status_v1`. Mirrors the scheduler's
/// `InvocationStatus`. `result` is present once a completed invocation
/// produced output: a map whose `records` array holds every sink record.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FlowInvocationOutput {
    #[n(0)]
    pub invocation_id: String,
    #[n(1)]
    pub status: FlowInvocationStatus,
    #[n(2)]
    pub started_at: String,
    #[n(3)]
    pub finished_at: Option<String>,
    #[n(4)]
    pub operators_completed: i64,
    #[n(5)]
    pub operators_total: i64,
    #[n(6)]
    pub error: Option<String>,
    #[n(7)]
    pub result: Option<Value>,
}

/// Output of `flow_cancel_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FlowCancelOutput {
    #[n(0)]
    pub cancelled: bool,
}
