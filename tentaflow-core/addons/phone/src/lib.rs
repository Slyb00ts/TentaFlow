// =============================================================================
// File: addons/phone/src/lib.rs - mobile-device sensor-robot addon (WASM).
// Opis: cienki orkiestrator. Natywna warstwa telefonu (Swift/Kotlin) przechwytuje
//       czujniki i buforuje kanoniczne próbki w kolejce hosta (MobileSensorQueue);
//       ten addon co tick OPRÓŻNIA kolejkę przez host-fn `mobile_sensor_drain_v1`,
//       która sprawdza uprawnienia per-czujnik (sensor.imu/gps/baro, lidar.publish)
//       i podaje próbki do silnika fuzji (ESKF) oraz wspólnej mapy - kluczowane
//       addon_id == robot_id (ten sam, którym addon ogłasza się jako [robot]).
//       Cała logika czujników żyje w rdzeniu; addon to brama instalacji + tożsamość
//       robota + uprawnienia.
// =============================================================================

use serde_json::{json, Value as JsonValue};
use std::sync::OnceLock;
use tentaflow_sdk_spec::protocol::value_json::json_to_value;
use tentaflow_sdk_spec::ToolRequest;

// Host imports (module "tentaflow").
#[link(wasm_import_module = "tentaflow")]
extern "C" {
    fn log_info(ptr: i32, len: i32) -> i32;
    /// Drain the native sensor queue into the fusion engine + shared map, gated by
    /// THIS addon's per-sensor permissions. Returns the number of samples consumed.
    fn mobile_sensor_drain_v1() -> i32;
    /// Register a pushed camera (native encoder feeds H.264 over the FFI). Writes the
    /// new camera_id (UTF-8) to the out buffer; returns 0 on success.
    fn camera_register_pushed_v1(
        name_ptr: i32,
        name_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
}

/// The camera_id registered in `on_start`, advertised in `status` so the phone shows
/// a camera tile (fed by the native H.264 push) like any robot.
static CAMERA_ID: OnceLock<String> = OnceLock::new();

/// Register the phone's camera as a normal (pushed) camera source. Best-effort: if it
/// fails (e.g. cameras.write not granted), the phone simply has no camera tile.
fn register_camera() {
    let name = b"Telefon";
    let cap: i32 = 128;
    let out = alloc(cap);
    let len_ptr = alloc(4);
    if out != 0 && len_ptr != 0 {
        let ret = unsafe {
            camera_register_pushed_v1(name.as_ptr() as i32, name.len() as i32, out, cap, len_ptr)
        };
        if ret == 0 {
            let n = unsafe { *(len_ptr as *const i32) } as usize;
            if n > 0 && n <= cap as usize {
                let bytes = unsafe { core::slice::from_raw_parts(out as *const u8, n) };
                if let Ok(s) = core::str::from_utf8(bytes) {
                    let _ = CAMERA_ID.set(s.to_string());
                }
            }
        }
    }
    dealloc(out, cap);
    dealloc(len_ptr, 4);
}

fn info(msg: &str) {
    unsafe {
        let _ = log_info(msg.as_ptr() as i32, msg.len() as i32);
    }
}

// ----- WASM memory ABI (host allocates request bytes, reads response bytes) -----

/// Wire revision this addon was built against; Core refuses any other.
#[no_mangle]
pub extern "C" fn tentaflow_wire_rev() -> i32 {
    tentaflow_sdk_spec::ADDON_WIRE_REV
}

#[no_mangle]
pub extern "C" fn alloc(size: i32) -> i32 {
    let mut buf = Vec::<u8>::with_capacity(size.max(0) as usize);
    let ptr = buf.as_mut_ptr() as i32;
    core::mem::forget(buf);
    ptr
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: i32, size: i32) {
    if ptr != 0 && size > 0 {
        unsafe {
            drop(Vec::from_raw_parts(ptr as *mut u8, 0, size as usize));
        }
    }
}

fn guest_bytes<'a>(ptr: i32, len: i32) -> &'a [u8] {
    if ptr == 0 || len <= 0 {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) }
}

/// `on_request` result code when the reply does not fit: the required length
/// goes to `out_len_ptr` and Core retries with a buffer that size.
const ABI_OUTPUT_BUFFER_TOO_SMALL: i32 = 3;

/// Copy the CBOR reply into the host-provided out buffer and its length to
/// `out_len_ptr`.
fn write_response(out_ptr: i32, out_cap: i32, out_len_ptr: i32, body: &[u8]) -> i32 {
    unsafe {
        *(out_len_ptr as *mut i32) = body.len() as i32;
    }
    if (body.len() as i32) > out_cap {
        return ABI_OUTPUT_BUFFER_TOO_SMALL;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(body.as_ptr(), out_ptr as *mut u8, body.len());
    }
    0
}

// ----- Lifecycle -----

#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    info("phone: addon started - draining native sensors into the fusion engine");
    register_camera();
    0
}

#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn on_event(_ptr: i32, _len: i32) -> i32 {
    0
}

/// Each tick: drain whatever the native layer captured since the last tick into the
/// fusion engine + shared map (the host fn permission-checks each sensor kind).
#[no_mangle]
pub extern "C" fn on_tick(_ts_ms: i64) -> i32 {
    unsafe {
        let _ = mobile_sensor_drain_v1();
    }
    0
}

// ----- Tool dispatch (robot status) -----

#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let tool = minicbor::decode::<ToolRequest>(guest_bytes(input_ptr, input_len))
        .map(|request| request.tool)
        .unwrap_or_default();
    let reply = json_to_value(&handle(&tool)).ok().and_then(|v| minicbor::to_vec(v).ok());
    match reply {
        Some(bytes) => write_response(out_ptr, out_cap, out_len_ptr, &bytes),
        None => 2,
    }
}

fn handle(tool: &str) -> JsonValue {
    match tool {
        // Robot registry status: the phone is online whenever this addon runs (it runs
        // ONLY on the physical device). The actual per-sensor availability is enforced
        // at the drain (permissions) + natively (OS grant); `capabilities` is the
        // advertised superset so the Robots app shows the right tiles.
        "status" => json!({
            "status": "online",
            "kind": "phone",
            "capabilities": ["pose", "imu", "gnss", "lidar", "camera"],
            "camera_id": CAMERA_ID.get().cloned(),
            "actions_meta": []
        }),
        _ => json!({ "error": "unknown tool" }),
    }
}
