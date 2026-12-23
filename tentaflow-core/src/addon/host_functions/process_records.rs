// ============ File: addon/host_functions/process_records.rs - an addon opens and reads records of its own forms ============
//
// Only the forms of the calling addon can be named, so no permission is asked:
// the administrator approved the forms with the package. Opening acts for the
// user of the call and passes the same checks as the window of a new record.

use tentaflow_sdk_spec::protocol::value_json::entries_to_json;
use tentaflow_sdk_spec::{ProcessRecordGetInput, ProcessRecordPutInput, ProcessRecordPutOutput};

use super::abi_helpers::PayloadKind;
use super::cbor_io::{read_input_cbor, write_cbor_capped};
use super::{audit_via_outbox, get_memory, AddonState, WasmCaller};
use crate::addon::errors::AbiError;
use crate::audit::RiskClass;
use crate::processes::app_forms;
use crate::processes::human_tasks::TaskRefusal;
use crate::processes::repository::ProcessActor;

fn org_id(state: &AddonState) -> String {
    state.org_id.clone().unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string())
}

fn refused(state: &AddonState, action: &str, error: &anyhow::Error) -> AbiError {
    let refusal = error.downcast_ref::<TaskRefusal>();
    let denied = refusal.is_some_and(|refusal| refusal.denied);
    audit_via_outbox(
        state,
        action,
        Some("process_record"),
        None,
        RiskClass::B,
        if denied { "denied" } else { "error" },
        Some(refusal.map_or("failed", |refusal| refusal.code)),
    );
    tracing::warn!(addon = %state.addon_id, action, error = %error, "a process record call was refused");
    if denied {
        AbiError::Permission
    } else {
        AbiError::Operation
    }
}

/// ABI: (in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32, CBOR
/// `ProcessRecordPutInput` -> `ProcessRecordPutOutput`. Safe to repeat: the
/// open record of the key is the answer.
pub fn process_record_put_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    const ACTION: &str = "process_record.put";
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: ProcessRecordPutInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(input) => input,
            Err(error) => return error.as_i32(),
        };
    let state = caller.data();
    let Some(user_id) = state.user_id.clone().filter(|_| !state.is_system_call) else {
        return AbiError::Permission.as_i32();
    };
    let Ok(values) = entries_to_json(input.values.0.iter().map(|(key, value)| (key.as_str(), value)))
    else {
        return AbiError::Operation.as_i32();
    };
    let opened = app_forms::commands::open_for_key(
        &state.db,
        &ProcessActor { org_id: org_id(state), user_id },
        &state.addon_id,
        &input.form_id,
        &input.external_key,
        &serde_json::Value::Object(values),
        chrono::Utc::now().timestamp_millis(),
    );
    let record = match opened {
        Ok(record) => record,
        Err(error) => return refused(state, ACTION, &error).as_i32(),
    };
    audit_via_outbox(
        state,
        ACTION,
        Some("process_record"),
        Some(&record.record_id),
        RiskClass::B,
        "ok",
        None,
    );
    let output = ProcessRecordPutOutput { record_id: record.record_id };
    write_cbor_capped(&memory, &mut caller, &output, out_ptr, out_cap, out_len_ptr, PayloadKind::ServiceCall)
}

/// ABI: (in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32, CBOR
/// `ProcessRecordGetInput` -> `ProcessRecord`; `NotFound` without a record.
/// The addon hears every state of its records anyway, so no user is needed.
pub fn process_record_get_v1(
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
    let input: ProcessRecordGetInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(input) => input,
            Err(error) => return error.as_i32(),
        };
    let state = caller.data();
    let found = app_forms::commands::state_of_key(
        &state.db,
        &org_id(state),
        &state.addon_id,
        &input.form_id,
        &input.external_key,
    );
    let record = match found {
        Ok(Some(record)) => record,
        Ok(None) => return AbiError::NotFound.as_i32(),
        Err(error) => return refused(state, "process_record.get", &error).as_i32(),
    };
    write_cbor_capped(&memory, &mut caller, &record, out_ptr, out_cap, out_len_ptr, PayloadKind::ServiceCall)
}
