// ===== File: addon/host_functions/background.rs - run one of the addon's own tools in the background =====
//
// ABI: tool_run_in_background_v1(in_ptr, in_len) -> i32, input CBOR `ToolRunInBackgroundInput`
//   0                   - the run started; it reports through the addon's own state
//   AbiError::Conflict  - that tool is still running from an earlier request
//   AbiError::Operation - malformed input, params without a JSON form, or this
//                         process cannot run background work
//
// Only the calling addon's own tools: the run is a system call into code the
// addon could already execute itself, so no permission is involved - what it
// gains is a thread that is not its service tick (see `addon::background`).

use tentaflow_sdk_spec::protocol::value_json::value_to_json;
use tentaflow_sdk_spec::ToolRunInBackgroundInput;

use super::abi_helpers::PayloadKind;
use super::cbor_io::read_input_cbor;
use super::{audit_log, get_memory, AddonState, WasmCaller};
use crate::addon::background::{run_own_tool, Spawn};
use crate::addon::errors::AbiError;

pub fn tool_run_in_background_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let Ok(ToolRunInBackgroundInput { tool, params }) =
        read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall)
    else {
        return AbiError::Operation.as_i32();
    };
    // The tool receives its params as JSON, so a value JSON cannot hold is
    // refused rather than handed over altered.
    let Ok(params) = value_to_json(&params) else {
        return AbiError::Operation.as_i32();
    };
    let state = caller.data();
    // The run acts in the organization of the worker that asked for it.
    let org_id = crate::addon::worker_org(state.org_id.as_deref());
    let behalf = state.call_provenance.lasting_behalf();
    match run_own_tool(&state.addon_id, org_id, &tool, params, behalf) {
        Spawn::Started => {
            audit_log(
                state,
                "tool.run_in_background",
                Some("tool"),
                Some(&tool),
                "started",
                None,
            );
            AbiError::Ok.as_i32()
        }
        Spawn::AlreadyRunning => AbiError::Conflict.as_i32(),
        Spawn::Unavailable => AbiError::Operation.as_i32(),
    }
}
