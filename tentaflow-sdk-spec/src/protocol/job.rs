// =============================================================================
// File: protocol/job.rs - wire types of addon background work
// Purpose: CBOR inputs and outputs of `job_start_v1` / `job_cancel_v1` (a
// user-scoped job runs one of the addon's own `job.<name>` handlers as the
// user whose panel action started it, outside the panel's lane and its 2 s
// limit) and of `tool_run_in_background_v1` (a system call of one of the
// addon's own tools on a host worker).
// Example:
//   let input = JobStartInput { name: "delete-collection".into(),
//       params: Value::Map(vec![]), on_complete: Some("deleted".into()) };
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

/// Input for `job_start_v1`.
///
/// `name`: the job handler; Core calls the addon's tool `job.<name>`. It has
/// the shape of an action id (1-128 ASCII letters, digits, `_`, `-`, `.`, no
/// `__` prefix).
///
/// `params`: the tool's params, a map with text keys that has a JSON form (no
/// byte strings, finite floats). Keys starting with `__` are reserved for the
/// host, which adds `__job_id`.
///
/// `on_complete`: a host-only action of the starting panel (one the panel does
/// NOT declare). When the job ends on its own (`ok`, `error`, `timed_out`)
/// Core runs it serially on that panel's lane with `job_id`, `status`,
/// `result` (and `error` for a failed job). A cancelled job runs nothing.
/// Fields are append-only.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct JobStartInput {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub params: Value,
    #[n(2)]
    pub on_complete: Option<String>,
}

/// Output of `job_start_v1`: the id `job_cancel_v1` takes.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct JobStartOutput {
    #[n(0)]
    pub job_id: String,
}

/// Input for `job_cancel_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct JobCancelInput {
    #[n(0)]
    pub job_id: String,
}

/// Input for `tool_run_in_background_v1`: one of the calling addon's own
/// tools and its params, which must have a JSON form (the tool receives them
/// as JSON).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ToolRunInBackgroundInput {
    #[n(0)]
    pub tool: String,
    #[n(1)]
    pub params: Value,
}
