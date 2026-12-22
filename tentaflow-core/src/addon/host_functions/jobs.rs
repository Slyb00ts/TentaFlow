// ===== File: addon/host_functions/jobs.rs - start, cancel and check user-scoped background jobs =====
//
// ABI (AbiError codes, see `addon::background::jobs` for the semantics):
//   job_start_v1(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32
//       in: CBOR JobStartInput, out: CBOR JobStartOutput {job_id}
//   job_cancel_v1(in_ptr, in_len) -> i32           in: CBOR JobCancelInput
//   job_state_v1() -> i32                           the calling job's state
//
// The job's user is the user of the call that starts it (`AddonState::user_id`
// of a browser call, set by the host per call), never a value from the input.
// Audit rows carry the action, the job id and a reason kind; logs never carry
// params, results or error text.

use super::abi_helpers::PayloadKind;
use super::cbor_io::{read_input_cbor, write_cbor_capped};
use super::{audit_log, check_permission, get_memory, AddonState, WasmCaller};
use crate::addon::background::jobs::{self, JobRequest, JobState};
use crate::addon::errors::AbiError;
use tentaflow_sdk_spec::{JobCancelInput, JobStartInput, JobStartOutput};

/// Starts a job from a browser action, panel open or completion action of
/// the calling panel and returns its id at once.
///
/// Returns 0 with `JobStartOutput` written; `Permission` without "ui";
/// `Operation` outside such a call (a system call, a tick, an event, a job),
/// for a superseded call or a closed panel, a malformed name or
/// `on_complete`, an `on_complete` the panel declares, params that are not a
/// text-keyed map with a JSON form or use a `__` key; `PayloadTooLarge` for
/// params over 1 MiB;
/// `QuotaExceeded` when the user or the addon has the most running and queued
/// jobs it may have; `OutputBufferTooSmall` per the retry contract.
pub fn job_start_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: JobStartInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "ui", None) {
        audit_log(
            state,
            "job.start",
            Some("job"),
            None,
            "denied",
            Some("permission"),
        );
        return AbiError::Permission.as_i32();
    }
    let (Some(user_id), false, Some(origin)) = (
        state.user_id.clone(),
        state.is_system_call,
        state.call_provenance.ui.clone(),
    ) else {
        audit_log(
            state,
            "job.start",
            Some("job"),
            None,
            "denied",
            Some("not_a_panel_call"),
        );
        return AbiError::Operation.as_i32();
    };
    if crate::addon::worker_org(state.org_id.as_deref()) != origin.org_id {
        return AbiError::Operation.as_i32();
    }
    let request = JobRequest {
        addon_id: state.addon_id.clone(),
        user_id,
        name: input.name,
        params: input.params,
        on_complete: input.on_complete,
        origin,
    };
    let job_id = match jobs::global().start(request) {
        Ok(id) => id,
        Err(e) => {
            audit_log(
                state,
                "job.start",
                Some("job"),
                None,
                "denied",
                Some(refusal_kind(e)),
            );
            return e.as_i32();
        }
    };
    audit_log(state, "job.start", Some("job"), Some(&job_id), "ok", None);
    write_cbor_capped(
        &memory,
        &mut caller,
        &JobStartOutput { job_id },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// Cancels a job of the calling addon started by the calling user: a queued
/// one never runs, a running one is cut off (see `JobRunner::cancel`).
///
/// Returns 0 when the job was cancelled; `Permission` without "ui";
/// `Operation` for a call without a user; `NotFound` for an unknown job, one
/// already ended or cancelled, or one of another user or addon.
pub fn job_cancel_v1(mut caller: WasmCaller<'_, AddonState>, in_ptr: i32, in_len: i32) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: JobCancelInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    if !check_permission(state, "ui", None) {
        audit_log(
            state,
            "job.cancel",
            Some("job"),
            Some(&input.job_id),
            "denied",
            Some("permission"),
        );
        return AbiError::Permission.as_i32();
    }
    let Some(user_id) = state.user_id.as_deref().filter(|_| !state.is_system_call) else {
        return AbiError::Operation.as_i32();
    };
    let org_id = crate::addon::worker_org(state.org_id.as_deref());
    let outcome = jobs::global().cancel(org_id, &state.addon_id, user_id, &input.job_id);
    let result = if outcome == AbiError::Ok {
        "ok"
    } else {
        "denied"
    };
    // A refused id may be a guess at another user's job: it is recorded as
    // given, with the kind of refusal.
    audit_log(
        state,
        "job.cancel",
        Some("job"),
        Some(&input.job_id),
        result,
        (outcome != AbiError::Ok).then(|| refusal_kind(outcome)),
    );
    outcome.as_i32()
}

/// Stable kind of a refusal for the audit row.
fn refusal_kind(error: AbiError) -> &'static str {
    match error {
        AbiError::Permission => "permission",
        AbiError::NotFound => "not_found",
        AbiError::QuotaExceeded => "quota_exceeded",
        AbiError::PayloadTooLarge => "payload_too_large",
        _ => "operation",
    }
}

/// State of the job the calling handler runs: 0 = keep going, `NotFound` =
/// cancelled, `Timeout` = past its deadline, `Operation` = the call is not a
/// job handler. A long handler checks it between steps and stops early.
pub fn job_state_v1(caller: WasmCaller<'_, AddonState>) -> i32 {
    let state = caller.data();
    match jobs::global().state_of_call(
        &state.addon_id,
        state.user_id.as_deref(),
        &state.call_provenance,
    ) {
        Some(JobState::Running) => AbiError::Ok.as_i32(),
        Some(JobState::Cancelled) => AbiError::NotFound.as_i32(),
        Some(JobState::TimedOut) => AbiError::Timeout.as_i32(),
        None => AbiError::Operation.as_i32(),
    }
}
