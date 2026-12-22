// =============================================================================
// File: lib.rs - a TentaFlow add-on with one flow block. Change `greet` to your
// own rule; everything below it is the contract with the server.
// =============================================================================

use tentaflow_addon_sdk::prelude::*;

/// The block's work: one message in, the same message with a greeting out.
fn greet(message: &mut Value) -> Result<(), String> {
    let fields = message
        .as_object_mut()
        .ok_or("the block expects a JSON message with fields")?;
    let name = fields.get("name").and_then(Value::as_str).unwrap_or("Gość");
    let greeting = format!("Cześć, {name}!");
    fields.insert("greeting".into(), json!(greeting));
    Ok(())
}

#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    0
}

/// Every call from the server. A flow runs a block by the name
/// `block.<type from blocks.json>` and hands over its whole envelope; the
/// message is `payload.data`. The envelope answered here goes to the next
/// block, and an answer with `error` instead stops the flow with that text.
#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let answer = read_json_tool_request(input_ptr, input_len)
        .map_err(|e| e.to_string())
        .and_then(|request| {
            let mut envelope = request.params;
            match request.tool.as_str() {
                "block.greeting" => {
                    let message = envelope
                        .pointer_mut("/payload/data")
                        .ok_or("the message is empty")?;
                    greet(message)?;
                    Ok(envelope)
                }
                other => Err(format!("unknown call '{other}'")),
            }
        })
        .unwrap_or_else(|error| json!({ "error": error }));
    write_json_response(out_ptr, out_cap, out_len_ptr, &answer)
}
