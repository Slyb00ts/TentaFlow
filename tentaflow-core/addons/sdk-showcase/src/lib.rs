// =============================================================================
// File: addons/sdk-showcase/src/lib.rs
// Purpose: consolidated test/showcase addon. Exercises host functions
//          (storage, log, permissions, fuel metering, SQL, camera, recording,
//          vector), exposes the 'uppercase' flow block, runs a background
//          service tick, and renders a CBOR UI panel that showcases every
//          component of the SDK catalog plus live state / storage demos.
// =============================================================================

mod catalog;
mod n2;

use tentaflow_addon_sdk::prelude::*;
use tentaflow_addon_sdk::ui_v1;

use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::a11y::EventKind;
use tentaflow_sdk_spec::protocol::ui::actions::Button;
use tentaflow_sdk_spec::protocol::ui::bind::{BindRef, PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::component::{Component, HandlerMap, TestId};
use tentaflow_sdk_spec::protocol::ui::data::{Heading, Text};
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, FailurePolicy, Handler, LocalAction};
use tentaflow_sdk_spec::protocol::ui::inline::{BoxStyle, TabItem};
use tentaflow_sdk_spec::protocol::ui::layout::{Stack, Tabs};
use tentaflow_sdk_spec::protocol::ui::panel::{PanelShell, TemplateDecl, UiDecl};
use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
use tentaflow_sdk_spec::protocol::ui::slot::{
    CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility, StateEntry,
};
use tentaflow_sdk_spec::protocol::ui::tokens::{
    ButtonSize, ButtonVariant, Density, FlexAlign, Overflow, Spacing, TabsVariant, TextStyle, Tone,
};
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiPayload;
use tentaflow_sdk_spec::protocol::value::Value as CborValue;

// =============================================================================
// Constants
// =============================================================================

const ADDON_ID: &str = "sdk-showcase";
const PANEL_ID: &str = "main";
/// Content slot the Tabs component names. Every tab shows a template, so
/// nothing is ever pushed into it.
const SLOT_ID: &str = "content";
const DEFAULT_TAB: &str = "live";
const VECTOR_NAMESPACE: &str = "showcase";
/// Client-owned active tab: written by the browser on a tab click, kept per
/// tab of the browser, never by the addon.
const UI_TAB: &str = "__ui.tab";

/// Tabs of the main panel: (id, label). Each shows the template `tab-<id>`.
const TABS: [(&str, &str); 9] = [
    ("live", "Live"),
    ("molecules", "Molecules"),
    ("layout", "Layout"),
    ("data", "Data"),
    ("form", "Form"),
    ("action", "Action"),
    ("feedback", "Feedback"),
    ("specialized", "Specialized"),
    ("storage", "SQL / KV / Vector"),
];

/// Epoch a background call (tick) puts on its messages. A tick answers no
/// tab, so the host replaces it with the epoch each recipient tab has.
const BACKGROUND_EPOCH: u64 = 0;

// =============================================================================
// Lifecycle exports
// =============================================================================

#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    log::info("sdk-showcase installed");
    0
}

#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    log::info("sdk-showcase started");
    // The shell is NOT rendered here: on_start does not receive the
    // host-assigned panel epoch, so a shell emitted now would carry the default
    // epoch and be rejected on any session whose epoch advanced past 1. The
    // host calls on_panel_open (with the authoritative epoch) on every open,
    // including cold starts, so the shell is rendered there exactly once.
    0
}

#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    log::info("sdk-showcase stopped");
    0
}

/// Panel open handler - renders the shell under the epoch of the opening tab.
/// The epoch is used for this call only: one pooled instance serves every
/// tab, each with its own epoch, so the panel keeps no state in the addon:
/// the active tab is the browser's `__ui` state and the counter lives in the
/// panel state the shell seeds. `ctx` is the canonical CBOR of the
/// browser's `PanelOpenContext` (`ctx_len` 0 when the open came from no
/// browser); the "n2" panel reads its collection cursors from it.
#[no_mangle]
pub extern "C" fn on_panel_open(
    panel_id_ptr: i32,
    panel_id_len: i32,
    epoch: i64,
    ctx_ptr: i32,
    ctx_len: i32,
) -> i32 {
    let panel_id = read_string(panel_id_ptr, panel_id_len);
    if panel_id == n2::PANEL_ID {
        let ctx = ui_v1::panel_open_context(ctx_ptr, ctx_len);
        n2::open(epoch as u64, ctx.as_ref());
        return 0;
    }
    if panel_id != PANEL_ID {
        log::warn(&format!("on_panel_open: unknown panel '{}'", panel_id));
        return 0;
    }
    send_panel_shell(epoch as u64);
    0
}

#[no_mangle]
pub extern "C" fn on_event(event_ptr: i32, event_len: i32) -> i32 {
    match read_event_delivery(event_ptr, event_len) {
        Ok(event) => {
            log::info(&format!("sdk-showcase on_event: {}", event.event_type));
            0
        }
        Err(e) => {
            log::error(&format!("sdk-showcase on_event: {e}"));
            1
        }
    }
}

/// Background service tick - increments the persisted tick counter and pushes
/// a StatePatch so the bound Text in the Live tab updates reactively. The host
/// delivers it to every tab of the service instance's user that has the panel
/// open, under each tab's own epoch.
#[no_mangle]
pub extern "C" fn on_tick(_timestamp_ms: i64) -> i32 {
    let counter = read_tick_counter() + 1;
    write_tick_counter(counter);
    send_state_patch(
        BACKGROUND_EPOCH,
        vec![PatchOp {
            path: state_path("tick_counter"),
            op: PatchOpKind::Set {
                value: CborValue::U64(counter),
            },
        }],
    );
    0
}

// =============================================================================
// on_request - tool / UI action / flow block dispatcher
// =============================================================================

/// ABI: (input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
/// Input: CBOR `ToolRequest` (tool, params, user_id).
#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let request = match read_json_tool_request(input_ptr, input_len) {
        Ok(request) => request,
        Err(e) => {
            let error = json!({"ok": false, "error": format!("request parse error: {}", e)});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        }
    };

    let tool_name = request.tool.as_str();
    let params = request.params;

    let result = if tool_name.starts_with("ui.") {
        let action_id = tool_name.rsplit('.').next().unwrap_or("");
        // The host-validated epoch of the acting tab addresses this call's
        // messages; a pooled instance serves every tab.
        match params.get("__panel_epoch").and_then(Value::as_u64) {
            Some(epoch) => handle_ui_action(action_id, epoch, &params),
            None => json!({"ok": false, "error": "UI action without __panel_epoch"}),
        }
    } else if let Some(block_type) = tool_name.strip_prefix("block.") {
        handle_flow_block(block_type, &params)
    } else {
        match tool_name {
            "echo" => handle_echo(&params),
            "test_storage" => handle_test_storage(&params),
            "test_permissions" => handle_test_permissions(&params),
            "test_log" => handle_test_log(),
            "test_crash" => handle_test_crash(),
            "run_sql_suite" => run_sql_suite(),
            "run_vector_suite" => run_vector_suite(),
            "run_lifecycle" => run_lifecycle(&params),
            "run_path_traversal" => run_path_traversal(&params),
            "run_no_write_probe" => run_no_write_probe(&params),
            "run_recording_lifecycle" => run_recording_lifecycle(&params),
            "run_recording_save_segment" => run_recording_save_segment(&params),
            "run_frame_url_basic" => run_frame_url_basic(&params),
            "run_bus_publish_batch" => run_bus_publish_batch(&params),
            "run_bus_open" => run_bus_open(&params),
            "run_bus_next" => run_bus_next(&params),
            "run_bus_commit" => run_bus_commit(&params),
            "run_bus_close" => run_bus_close(&params),
            // Host-retry contract fixture: a generic guest error (code 2) must
            // fail the call without triggering a buffer-realloc retry (only
            // code 3 retries).
            "test_generic_error" => return 2,
            _ => json!({"ok": false, "error": format!("unknown tool: {}", tool_name)}),
        }
    };

    write_json_response(out_ptr, out_cap, out_len_ptr, &result)
}

// =============================================================================
// Basic host-function tools (echo / storage / permissions / log / fuel)
// =============================================================================

/// Echo - returns the provided text.
fn handle_echo(params: &Value) -> Value {
    let text = params["text"].as_str().unwrap_or("empty");
    json!({"ok": true, "data": {"echo": text}})
}

/// Storage round-trip - writes a value and reads it back.
fn handle_test_storage(params: &Value) -> Value {
    let key = params["key"].as_str().unwrap_or("test_key");
    let value = params["value"].as_str().unwrap_or("test_value");

    if let Err(e) = store_set(key, value) {
        return json!({"ok": false, "error": format!("store_set error: {}", e)});
    }

    match store_get(key) {
        Ok(Some(read_val)) => {
            let matches = value == read_val.as_str();
            json!({
                "ok": true,
                "data": {
                    "written": value,
                    "read": read_val,
                    "match": matches
                }
            })
        }
        Ok(None) => json!({"ok": false, "error": "store_get returned None"}),
        Err(e) => json!({"ok": false, "error": format!("store_get error: {}", e)}),
    }
}

/// Permission probe - storage requires the storage permission, so a successful
/// store_set proves the grant.
fn handle_test_permissions(params: &Value) -> Value {
    let perm = params["permission"].as_str().unwrap_or("test_read");
    let storage_ok = store_set("_perm_check", "1").is_ok();

    json!({
        "ok": true,
        "data": {
            "permission": perm,
            "storage_access": storage_ok,
            "checked": true
        }
    })
}

/// Emits one log line per level.
fn handle_test_log() -> Value {
    log::info("test log info message");
    log::warn("test log warn message");
    log::error("test log error message");
    json!({"ok": true, "data": {"logged": true}})
}

/// Infinite loop - must be stopped by fuel metering. black_box prevents the
/// compiler from optimising the loop away.
fn handle_test_crash() -> Value {
    let mut i: u64 = 0;
    loop {
        i = i.wrapping_add(1);
        core::hint::black_box(i);
        if i == 0 {
            break;
        }
    }
    json!({"ok": true})
}

// =============================================================================
// SQL suite - repeatable host-function scenario over the per-addon SQLite
// =============================================================================

/// Full SQL host-function scenario:
///   1. DELETE cleanup (repeatable runs against the UNIQUE name column)
///   2. sql_exec INSERT with bind params (SQL injection protection)
///   3. sql_query SELECT - returns the inserted rows
///   4. sql_query_one SELECT with WHERE - first row or null
///   5. sql_transaction batch INSERT + UPDATE - atomic
///   6. DDL probe via sql_exec - must fail with AbiError::Permission
fn run_sql_suite() -> Value {
    let cleanup = match sql_exec("DELETE FROM items", &[]) {
        Ok(res) => json!({"ok": true, "rows_affected": res.rows_affected}),
        Err(code) => return json!({"ok": false, "stage": "cleanup", "abi_error": code.as_i32()}),
    };

    let insert = match sql_exec(
        "INSERT INTO items (name, qty, created_at) VALUES (?, ?, ?)",
        &[
            SqlValue::String("alpha'; DROP TABLE items;--".to_string()),
            SqlValue::I64(3),
            SqlValue::I64(1715515200),
        ],
    ) {
        Ok(res) => {
            json!({"ok": true, "rows_affected": res.rows_affected, "last_insert_id": res.last_insert_id})
        }
        Err(code) => return json!({"ok": false, "stage": "insert", "abi_error": code.as_i32()}),
    };

    if let Err(code) = sql_exec(
        "INSERT INTO items (name, qty, created_at) VALUES (?, ?, ?)",
        &[
            SqlValue::String("beta".to_string()),
            SqlValue::I64(5),
            SqlValue::I64(1715515210),
        ],
    ) {
        return json!({"ok": false, "stage": "insert_beta", "abi_error": code.as_i32()});
    }

    let query = match sql_query("SELECT id, name, qty FROM items ORDER BY id", &[]) {
        Ok(rows) => json!({"ok": true, "rows": rows.len()}),
        Err(code) => return json!({"ok": false, "stage": "query", "abi_error": code.as_i32()}),
    };

    let query_one = match sql_query_one(
        "SELECT id, qty FROM items WHERE name = ?",
        &[SqlValue::String("beta".to_string())],
    ) {
        Ok(Some(row)) => json!({
            "ok": true,
            "id": row.first().and_then(|v| v.as_i64()),
            "qty": row.get(1).and_then(|v| v.as_i64()),
        }),
        Ok(None) => json!({"ok": false, "error": "no row"}),
        Err(code) => return json!({"ok": false, "stage": "query_one", "abi_error": code.as_i32()}),
    };

    let stmts: Vec<(&str, Vec<SqlValue>)> = vec![
        (
            "INSERT INTO items (name, qty, created_at) VALUES (?, ?, ?)",
            vec![
                SqlValue::String("gamma".to_string()),
                SqlValue::I64(7),
                SqlValue::I64(1715515220),
            ],
        ),
        (
            "UPDATE items SET qty = ? WHERE name = ?",
            vec![SqlValue::I64(99), SqlValue::String("beta".to_string())],
        ),
    ];
    let stmts_ref: Vec<(&str, &[SqlValue])> =
        stmts.iter().map(|(q, p)| (*q, p.as_slice())).collect();
    let transaction = match sql_transaction(&stmts_ref) {
        Ok(total) => json!({"ok": true, "rows_affected_total": total}),
        Err(code) => {
            return json!({"ok": false, "stage": "transaction", "abi_error": code.as_i32()})
        }
    };

    let ddl_block = match sql_exec("DROP TABLE items", &[]) {
        Ok(_) => json!({"ok": false, "error": "DROP TABLE passed (must be blocked)"}),
        Err(AbiError::Permission) => json!({"ok": true, "blocked": true}),
        Err(code) => json!({"ok": false, "unexpected_abi_error": code.as_i32()}),
    };

    let all_ok = [
        &cleanup,
        &insert,
        &query,
        &query_one,
        &transaction,
        &ddl_block,
    ]
    .iter()
    .all(|step| step["ok"] == true);

    json!({
        "ok": all_ok,
        "cleanup": cleanup,
        "insert": insert,
        "query": query,
        "query_one": query_one,
        "transaction": transaction,
        "ddl_block": ddl_block,
    })
}

// =============================================================================
// Vector suite - upsert / search / delete in the 'showcase' namespace
// =============================================================================

fn run_vector_suite() -> Value {
    let vectors: [(u64, [f32; 8]); 3] = [
        (1, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        (2, [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        (3, [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ];

    let mut count_after_upsert = 0u64;
    for (ref_id, vector) in &vectors {
        match vector_upsert(VECTOR_NAMESPACE, *ref_id, vector, &[]) {
            Ok(count) => count_after_upsert = count,
            Err(code) => {
                return json!({
                    "ok": false, "stage": "upsert",
                    "ref_id": ref_id, "abi_error": code.as_i32(),
                });
            }
        }
    }

    let query = [0.9_f32, 0.1, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let hits = match vector_search(VECTOR_NAMESPACE, &query, 2, None, None, &[]) {
        Ok(hits) => hits,
        Err(code) => return json!({"ok": false, "stage": "search", "abi_error": code.as_i32()}),
    };
    let hits_json: Vec<Value> = hits
        .iter()
        .map(|h| json!({"ref_id": h.ref_id, "score": h.score}))
        .collect();
    let best_is_ref1 = hits.first().map(|h| h.ref_id == 1).unwrap_or(false);

    let removed = match vector_delete(VECTOR_NAMESPACE, 3) {
        Ok(removed) => removed,
        Err(code) => return json!({"ok": false, "stage": "delete", "abi_error": code.as_i32()}),
    };

    json!({
        "ok": best_is_ref1 && removed,
        "count_after_upsert": count_after_upsert,
        "hits": hits_json,
        "best_is_ref1": best_is_ref1,
        "deleted_ref3": removed,
    })
}

// =============================================================================
// Camera tools - camera_* / stream_* / recording_* host functions
// =============================================================================

fn camera_spec(display_name: &str, url: String) -> CameraAddSpec {
    CameraAddSpec {
        display_name: display_name.to_string(),
        vendor: tentaflow_sdk_spec::CameraVendor::FakeFile,
        url,
        target_fps: 30,
        analysis_fps: 10,
        resolution: None,
        retention_class: tentaflow_sdk_spec::RetentionClass::C,
        profile: "default".to_string(),
        credentials_b64: None,
        onvif_profile_token: None,
    }
}

/// camera_add -> camera_health -> camera_snapshot -> camera_remove.
fn run_lifecycle(params: &Value) -> Value {
    let sample_path = match params.get("sample_path").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return json!({"ok": false, "error": "missing sample_path"}),
    };

    let added = match camera_add(&camera_spec("lifecycle test cam", sample_path)) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "stage": "camera_add", "abi_error": e.as_i32()}),
    };
    let camera_id = added.camera_id.clone();

    // The supervisor exposes the session immediately; no frames are required
    // for a valid CameraHealthInfo.
    let health = match camera_health(&camera_id) {
        Ok(v) => v,
        Err(e) => {
            let _ = camera_remove(&camera_id);
            return json!({
                "ok": false, "stage": "camera_health",
                "abi_error": e.as_i32(), "camera_id": camera_id,
            });
        }
    };

    // Snapshot may return Operation when no frame has arrived yet - treated
    // as a soft failure (still a valid lifecycle path).
    let snap_result = camera_snapshot(&camera_id);
    let (snap_ok, snap_len, snap_width, snap_height, snap_abi) = match &snap_result {
        Ok(s) => (true, s.data.len() as u64, s.width, s.height, 0),
        Err(e) => (false, 0u64, 0u32, 0u32, e.as_i32()),
    };

    if let Err(e) = camera_remove(&camera_id) {
        return json!({
            "ok": false, "stage": "camera_remove",
            "abi_error": e.as_i32(), "camera_id": camera_id,
        });
    }

    json!({
        "ok": true,
        "camera_id": camera_id,
        "status_after_add": added.status.as_str(),
        "health_status": health.status.as_str(),
        "snapshot_ok": snap_ok,
        "snapshot_len": snap_len,
        "snapshot_width": snap_width,
        "snapshot_height": snap_height,
        "snapshot_abi_error": snap_abi,
    })
}

/// camera_add with a hostile URL - the host MUST reject any
/// non-regular-file resolution.
fn run_path_traversal(params: &Value) -> Value {
    let bad_url = match params.get("bad_url").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return json!({"ok": false, "error": "missing bad_url"}),
    };

    match camera_add(&camera_spec("traversal probe", bad_url.clone())) {
        Ok(res) => {
            let _ = camera_remove(&res.camera_id);
            json!({
                "ok": false,
                "error": "camera_add unexpectedly succeeded for hostile URL",
                "camera_id": res.camera_id,
            })
        }
        Err(e) => json!({
            "ok": true,
            "rejected": true,
            "abi_error": e.as_i32(),
            "bad_url": bad_url,
        }),
    }
}

/// Attempts camera_add; surfaces Permission denial cleanly when cameras.write
/// is not granted.
fn run_no_write_probe(params: &Value) -> Value {
    let sample_path = params
        .get("sample_path")
        .and_then(|v| v.as_str())
        .unwrap_or("/tmp/nonexistent.mp4")
        .to_string();

    match camera_add(&camera_spec("no-write probe", sample_path)) {
        Ok(res) => {
            let _ = camera_remove(&res.camera_id);
            json!({
                "ok": true,
                "granted": true,
                "camera_id": res.camera_id,
            })
        }
        Err(AbiError::Permission) => json!({
            "ok": true,
            "granted": false,
            "abi_error": AbiError::Permission.as_i32(),
        }),
        Err(e) => json!({
            "ok": false,
            "unexpected_abi_error": e.as_i32(),
        }),
    }
}

// =============================================================================
// Bus tools (M3b - bus_publish_v1 / bus_consume_open/next/commit/close_v1)
//
// Every tool surfaces a Permission denial the same way `run_no_write_probe`
// does ({"ok": true, "granted": false, "abi_error": ...}) rather than
// treating it as a hard failure - the malicious-addon security test drives
// these tools with a deliberately-incomplete `AddonState.permissions` and
// asserts on `granted`, not on a WASM trap.
// =============================================================================

/// Publishes `count` records of `size` bytes each to `topic` in ONE
/// `bus_publish_v1` call - the P12 throughput gate loops calling this tool
/// (one WASM boundary crossing per batch, matching PLAN §6.4's "nigdy per
/// komunikat" discipline).
fn run_bus_publish_batch(params: &Value) -> Value {
    let Some(topic) = params.get("topic").and_then(|v| v.as_str()) else {
        return json!({"ok": false, "error": "missing topic"});
    };
    let count = params.get("count").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
    let size = params.get("size").and_then(|v| v.as_u64()).unwrap_or(16) as usize;
    let create_if_missing = params
        .get("create_if_missing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let records: Vec<BusRecord> = (0..count)
        .map(|_| BusRecord {
            key: None,
            headers: Vec::new(),
            payload: vec![b'x'; size],
        })
        .collect();

    match bus_publish(topic, &records, create_if_missing) {
        Ok(published) => json!({"ok": true, "granted": true, "data": {"published": published}}),
        Err(AbiError::Permission) => json!({
            "ok": true, "granted": false, "abi_error": AbiError::Permission.as_i32(),
        }),
        Err(e) => json!({"ok": false, "abi_error": e.as_i32()}),
    }
}

/// Opens a consume handle. `topics` is a JSON array of strings (falls back
/// to a single `"topic"` field for convenience).
fn run_bus_open(params: &Value) -> Value {
    let topics: Vec<String> = match params.get("topics").and_then(|v| v.as_array()) {
        Some(arr) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        None => match params.get("topic").and_then(|v| v.as_str()) {
            Some(t) => vec![t.to_string()],
            None => return json!({"ok": false, "error": "missing topics/topic"}),
        },
    };
    let Some(group) = params.get("group").and_then(|v| v.as_str()) else {
        return json!({"ok": false, "error": "missing group"});
    };
    let commit_mode = params.get("commit_mode").and_then(|v| v.as_str());
    let topic_refs: Vec<&str> = topics.iter().map(String::as_str).collect();

    match bus_consume_open(&topic_refs, group, commit_mode) {
        Ok(consumer_id) => json!({"ok": true, "granted": true, "consumer_id": consumer_id}),
        Err(AbiError::Permission) => json!({
            "ok": true, "granted": false, "abi_error": AbiError::Permission.as_i32(),
        }),
        Err(e) => json!({"ok": false, "abi_error": e.as_i32()}),
    }
}

/// Polls one batch. Re-checks `bus.subscribe` on the host side EVERY call
/// (PLAN §6.4's security gate) - the org-isolation/permission-revocation
/// tests drive this tool with a `consumer_id` opened by a DIFFERENT
/// `AddonState` (same addon_id, different permissions/org_id) to prove the
/// host, not the addon, enforces the boundary.
fn run_bus_next(params: &Value) -> Value {
    let Some(consumer_id) = params.get("consumer_id").and_then(|v| v.as_str()) else {
        return json!({"ok": false, "error": "missing consumer_id"});
    };
    let max_records = params
        .get("max_records")
        .and_then(|v| v.as_u64())
        .unwrap_or(1000) as u32;
    let timeout_ms = params
        .get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(1000) as u32;

    match bus_consume_next(consumer_id, max_records, timeout_ms) {
        Ok(records) => {
            let items: Vec<Value> = records
                .iter()
                .map(|r| {
                    json!({
                        "topic": r.topic,
                        "partition": r.partition,
                        "offset": r.offset,
                        "payload_len": r.payload.len(),
                    })
                })
                .collect();
            json!({
                "ok": true, "granted": true,
                "data": {"count": records.len(), "records": items},
            })
        }
        Err(AbiError::Permission) => json!({
            "ok": true, "granted": false, "abi_error": AbiError::Permission.as_i32(),
        }),
        Err(e) => json!({"ok": false, "abi_error": e.as_i32()}),
    }
}

/// Commits `offsets` (JSON array of `{topic, partition, offset}`).
fn run_bus_commit(params: &Value) -> Value {
    let Some(consumer_id) = params.get("consumer_id").and_then(|v| v.as_str()) else {
        return json!({"ok": false, "error": "missing consumer_id"});
    };
    let offsets: Vec<(String, u32, u64)> = match params.get("offsets").and_then(|v| v.as_array()) {
        Some(arr) => arr
            .iter()
            .filter_map(|o| {
                let topic = o.get("topic")?.as_str()?.to_string();
                let partition = o.get("partition")?.as_u64()? as u32;
                let offset = o.get("offset")?.as_u64()?;
                Some((topic, partition, offset))
            })
            .collect(),
        None => return json!({"ok": false, "error": "missing offsets"}),
    };

    match bus_consume_commit(consumer_id, &offsets) {
        Ok(()) => json!({"ok": true, "granted": true}),
        Err(AbiError::Permission) => json!({
            "ok": true, "granted": false, "abi_error": AbiError::Permission.as_i32(),
        }),
        Err(e) => json!({"ok": false, "abi_error": e.as_i32()}),
    }
}

/// Closes a consumer handle.
fn run_bus_close(params: &Value) -> Value {
    let Some(consumer_id) = params.get("consumer_id").and_then(|v| v.as_str()) else {
        return json!({"ok": false, "error": "missing consumer_id"});
    };
    match bus_consume_close(consumer_id) {
        Ok(()) => json!({"ok": true, "closed": true}),
        Err(e) => json!({"ok": false, "abi_error": e.as_i32()}),
    }
}

/// Subscribe + poll a single frame_ref for the recording tools.
fn await_frame_ref(camera_id: &str, max_polls: u32, timeout_ms: u64) -> Result<String, String> {
    let target = format!("camera:{}", camera_id);
    let stream_id = stream_subscribe(&target, Some(30))
        .map_err(|e| format!("stream_subscribe abi={}", e.as_i32()))?;
    let mut last_err = String::from("no frames");
    for _ in 0..max_polls {
        match stream_next(&stream_id, timeout_ms) {
            Ok(StreamNextMessage::Frame(meta)) => {
                let _ = stream_close(&stream_id);
                return Ok(meta.frame_ref);
            }
            Ok(StreamNextMessage::Timeout) => {
                last_err = "stream_next timeout".to_string();
                continue;
            }
            Ok(StreamNextMessage::Drop { .. }) => continue,
            Ok(StreamNextMessage::CameraOffline { reason }) => {
                let _ = stream_close(&stream_id);
                return Err(format!("camera_offline: {}", reason));
            }
            Ok(StreamNextMessage::StreamClosed) => {
                return Err("stream_closed before frame".into());
            }
            Err(e) => {
                last_err = format!("stream_next abi={}", e.as_i32());
                continue;
            }
        }
    }
    let _ = stream_close(&stream_id);
    Err(last_err)
}

/// camera_add -> frame -> save_snapshot -> signed URL -> purge -> remove.
fn run_recording_lifecycle(params: &Value) -> Value {
    let sample_path = match params.get("sample_path").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return json!({"ok": false, "error": "missing sample_path"}),
    };
    let added = match camera_add(&camera_spec("recording lifecycle cam", sample_path)) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "stage": "camera_add", "abi_error": e.as_i32()}),
    };
    let camera_id = added.camera_id.clone();

    let frame_ref = match await_frame_ref(&camera_id, 20, 250) {
        Ok(r) => r,
        Err(e) => {
            let _ = camera_remove(&camera_id);
            return json!({"ok": false, "stage": "await_frame_ref", "reason": e, "camera_id": camera_id});
        }
    };

    let snap = match recording_save_snapshot(
        &camera_id,
        &frame_ref,
        Some(tentaflow_sdk_spec::RetentionClass::C),
    ) {
        Ok(v) => v,
        Err(e) => {
            let _ = camera_remove(&camera_id);
            return json!({"ok": false, "stage": "recording_save_snapshot", "abi_error": e.as_i32(), "camera_id": camera_id, "frame_ref": frame_ref});
        }
    };
    let recording_ref = snap.recording_ref.clone();

    let url = match recording_get_url(&recording_ref, 120) {
        Ok(v) => v,
        Err(e) => {
            let _ = recording_purge(&recording_ref);
            let _ = camera_remove(&camera_id);
            return json!({"ok": false, "stage": "recording_get_url", "abi_error": e.as_i32(), "recording_ref": recording_ref});
        }
    };

    let purged_abi = match recording_purge(&recording_ref) {
        Ok(()) => 0,
        Err(e) => e.as_i32(),
    };

    if let Err(e) = camera_remove(&camera_id) {
        return json!({"ok": false, "stage": "camera_remove", "abi_error": e.as_i32(), "camera_id": camera_id});
    }

    json!({
        "ok": true,
        "camera_id": camera_id,
        "frame_ref": frame_ref,
        "recording_ref": recording_ref,
        "file_size_bytes": snap.file_size_bytes,
        "hash_sha256": snap.hash_sha256,
        "url": url.url,
        "expires_unix_ms": url.expires_unix_ms,
        "purge_abi_error": purged_abi,
    })
}

/// camera_add -> save_segment (1s) -> purge -> remove.
fn run_recording_save_segment(params: &Value) -> Value {
    let sample_path = match params.get("sample_path").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return json!({"ok": false, "error": "missing sample_path"}),
    };
    let added = match camera_add(&camera_spec("recording segment cam", sample_path)) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "stage": "camera_add", "abi_error": e.as_i32()}),
    };
    let camera_id = added.camera_id.clone();

    let seg = match recording_save_segment(
        &camera_id,
        1,
        Some(tentaflow_sdk_spec::RetentionClass::C),
    ) {
        Ok(v) => v,
        Err(e) => {
            let _ = camera_remove(&camera_id);
            return json!({"ok": false, "stage": "recording_save_segment", "abi_error": e.as_i32(), "camera_id": camera_id});
        }
    };
    let recording_ref = seg.recording_ref.clone();

    let purged_abi = match recording_purge(&recording_ref) {
        Ok(()) => 0,
        Err(e) => e.as_i32(),
    };

    if let Err(e) = camera_remove(&camera_id) {
        return json!({"ok": false, "stage": "camera_remove", "abi_error": e.as_i32(), "camera_id": camera_id});
    }

    json!({
        "ok": true,
        "camera_id": camera_id,
        "recording_ref": recording_ref,
        "file_size_bytes": seg.file_size_bytes,
        "duration_ms": seg.duration_ms,
        "hash_sha256": seg.hash_sha256,
        "purge_abi_error": purged_abi,
    })
}

/// camera_add -> frame -> frame_url(60s) -> remove.
fn run_frame_url_basic(params: &Value) -> Value {
    let sample_path = match params.get("sample_path").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return json!({"ok": false, "error": "missing sample_path"}),
    };
    let added = match camera_add(&camera_spec("frame_url cam", sample_path)) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "stage": "camera_add", "abi_error": e.as_i32()}),
    };
    let camera_id = added.camera_id.clone();

    let frame_ref = match await_frame_ref(&camera_id, 20, 250) {
        Ok(r) => r,
        Err(e) => {
            let _ = camera_remove(&camera_id);
            return json!({"ok": false, "stage": "await_frame_ref", "reason": e, "camera_id": camera_id});
        }
    };

    let url = match frame_url(&frame_ref, 60) {
        Ok(v) => v,
        Err(e) => {
            let _ = camera_remove(&camera_id);
            return json!({"ok": false, "stage": "frame_url", "abi_error": e.as_i32(), "frame_ref": frame_ref});
        }
    };

    if let Err(e) = camera_remove(&camera_id) {
        return json!({"ok": false, "stage": "camera_remove", "abi_error": e.as_i32(), "camera_id": camera_id});
    }

    json!({
        "ok": true,
        "camera_id": camera_id,
        "frame_ref": frame_ref,
        "url": url.url,
        "expires_unix_ms": url.expires_unix_ms,
    })
}

// =============================================================================
// Flow block
// =============================================================================

/// Flow block 'uppercase' - takes the Text payload, returns it uppercased
/// inside a flow envelope.
fn handle_flow_block(block_type: &str, params: &Value) -> Value {
    match block_type {
        "uppercase" => {
            let mut envelope = params.clone();
            let text = envelope.pointer("/payload/data").and_then(Value::as_str);
            let upper = text.unwrap_or("").to_uppercase();
            envelope["payload"] = json!({"kind": "text", "data": upper});
            envelope
        }
        _ => json!({"ok": false, "error": format!("unknown flow block: {}", block_type)}),
    }
}

// =============================================================================
// UI actions
// =============================================================================

fn handle_ui_action(action_id: &str, epoch: u64, params: &Value) -> Value {
    if action_id.starts_with("n2-") {
        return n2::handle_action(action_id, epoch, params);
    }
    match action_id {
        "increment" => {
            // The panel holds the value (seeded by the shell, so a reopen
            // starts at 0 again); every tab counts its own clicks.
            send_state_patch(
                epoch,
                vec![PatchOp {
                    path: state_path("counter"),
                    op: PatchOpKind::Increment { delta: 1 },
                }],
            );
            json!({"ok": true})
        }
        "refresh" => {
            // `include_state` delivers the browser's active tab by its dotted path.
            let tab = params
                .get(UI_TAB)
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_TAB)
                .to_string();
            let _ = notify_with_level("SDK Showcase", "Panel refreshed", NotifyLevel::Info);
            if let Ok(payload) = json_to_value(&json!({"addon": ADDON_ID, "tab": tab})) {
                let _ = publish_event("showcase.refresh", payload);
            }
            json!({"ok": true})
        }
        "run-kv-demo" => {
            let result = handle_test_storage(&json!({
                "key": "demo_key",
                "value": "demo_value",
            }));
            let summary = if result["ok"] == true {
                format!(
                    "KV round-trip OK: wrote '{}', read '{}'",
                    result["data"]["written"].as_str().unwrap_or(""),
                    result["data"]["read"].as_str().unwrap_or("")
                )
            } else {
                format!("KV round-trip FAILED: {}", result["error"])
            };
            patch_demo_result(epoch, &summary);
            result
        }
        "run-sql-demo" => {
            let result = run_sql_suite();
            let summary = if result["ok"] == true {
                format!(
                    "SQL suite OK: {} rows selected, transaction affected {}, DDL blocked: {}",
                    result["query"]["rows"],
                    result["transaction"]["rows_affected_total"],
                    result["ddl_block"]["blocked"]
                )
            } else {
                format!("SQL suite FAILED: {}", result)
            };
            patch_demo_result(epoch, &summary);
            result
        }
        "run-vector-demo" => {
            let result = run_vector_suite();
            let summary = if result["ok"] == true {
                format!(
                    "Vector suite OK: {} vectors, best hit ref_id=1: {}, deleted ref 3: {}",
                    result["count_after_upsert"], result["best_is_ref1"], result["deleted_ref3"]
                )
            } else {
                format!("Vector suite FAILED: {}", result)
            };
            patch_demo_result(epoch, &summary);
            result
        }
        other => json!({"ok": true, "ignored": other}),
    }
}

fn patch_demo_result(epoch: u64, text: &str) {
    send_state_patch(
        epoch,
        vec![PatchOp {
            path: state_path("demo_result"),
            op: PatchOpKind::Set {
                value: CborValue::Text(text.into()),
            },
        }],
    );
}

// =============================================================================
// CBOR UI - panel shell, tabs, slot content
// =============================================================================

/// Sends one UI message; a refusal (tab closed meanwhile, call superseded by a
/// newer one) leaves nothing to repaint, so it is logged and dropped.
fn send_ui(payload: &UiPayload) {
    if let Err(e) = ui_v1::render(payload) {
        log::warn(&format!("ui message not delivered: {e}"));
    }
}

fn state_path(key: &str) -> StatePath {
    StatePath::new(vec![PathSegment::Key(key.into())])
}

/// Path of a dotted name (`__ui.tab` = `["__ui", "tab"]`).
fn state_path_dotted(dotted: &str) -> StatePath {
    ui_v1::state_path(dotted)
}

fn lit(text: &str) -> BindRef {
    BindRef::Literal(CborValue::Text(text.into()))
}

fn bound(key: &str) -> BindRef {
    BindRef::Bound(state_path(key))
}

fn tab_template_id(tab: &str) -> String {
    format!("tab-{tab}")
}

fn backend_handler(event: EventKind, action_id: &str, lane: ActionLane) -> (EventKind, Handler) {
    (
        event,
        Handler::Backend {
            action_id: action_id.into(),
            params: CborMap(vec![]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane,
            include_state: Vec::new(),
        },
    )
}

fn send_panel_shell(epoch: u64) {
    send_ui(&UiPayload::PanelShell(panel_shell(
        epoch,
        read_tick_counter(),
    )));
}

/// The panel: a tab strip whose every tab shows a template rendered in the
/// browser, so switching tabs is local and each browser tab keeps its own.
fn panel_shell(epoch: u64, tick_counter: u64) -> PanelShell {
    let tabs = Tabs {
        variant: TabsVariant::Underlined,
        items: TABS
            .iter()
            .map(|(id, label)| TabItem {
                id: (*id).into(),
                label: lit(label),
                icon: None,
                badge: None,
                locked: false,
                content_template_id: Some(tab_template_id(id)),
                visible_when: None,
            })
            .collect(),
        active_id: ui_v1::bound(UI_TAB),
        content_slot: SLOT_ID.into(),
        density: Density::Default,
    }
    .into_component("nav-tabs")
    .expect("Tabs encode");

    let layout = Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children: vec![tabs],
        padding: None,
        justify: None,
        // The application uses the workspace layout, which gives the panel a
        // fixed height: the catalog scrolls inside it.
        style: Some(BoxStyle {
            overflow_y: Some(Overflow::Auto),
            ..BoxStyle::default()
        }),
        responsive: None,
    }
    .into_component("root")
    .expect("Stack encode");

    let mut templates = catalog::sample_templates();
    templates.extend(TABS.iter().map(|(id, _)| TemplateDecl {
        id: tab_template_id(id),
        root: build_tab_content(id),
    }));

    let mut initial_state = vec![
        StateEntry {
            path: state_path("counter"),
            value: CborValue::U64(0),
        },
        StateEntry {
            path: state_path("tick_counter"),
            value: CborValue::U64(tick_counter),
        },
        StateEntry {
            path: state_path("demo_result"),
            value: CborValue::Text("Run a demo to see results here.".into()),
        },
    ];
    // The Data tab's chart samples read their points/slices/cells from
    // `["charts", ...]`; the tab is rendered in the browser, so the data
    // comes with the shell.
    initial_state.extend(catalog::chart_state_entries());

    PanelShell {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: epoch,
        layout,
        slots: vec![SlotDecl {
            id: SLOT_ID.into(),
            semantics: SlotSemantics::MainContent,
            default_state: SlotDefault::Empty,
            cache_policy: CachePolicy::None,
            visibility: SlotVisibility::Always,
            max_payload_bytes: None,
            owner: None,
        }],
        initial_state,
        initial_commands: vec![],
        ui: Some(UiDecl {
            defaults: vec![StateEntry {
                path: state_path_dotted(UI_TAB),
                value: CborValue::Text(DEFAULT_TAB.into()),
            }],
            persist: Vec::new(),
            persist_shapes: Vec::new(),
        }),
        templates,
        collections: Vec::new(),
        i18n: None,
        shortcuts: Vec::new(),
        palette: None,
        client: None,
        client_unavailable: None,
    }
}

fn build_tab_content(tab: &str) -> Component {
    if let Some(section) = catalog::section_for_tab(tab) {
        return catalog::section_stack(tab, section);
    }
    match tab {
        "storage" => storage_tab(),
        _ => live_tab(),
    }
}

fn heading(id: &str, content: &str) -> Component {
    Heading {
        content: lit(content),
        level: 2,
        tone: None,
        align: None,
    }
    .into_component(id)
    .expect("Heading encode")
}

fn body_text(id: &str, content: BindRef) -> Component {
    Text {
        content,
        style: TextStyle::Body,
        tone: None,
        align: None,
        wrap: None,
        max_lines: None,
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(id)
    .expect("Text encode")
}

fn action_button(id: &str, label: &str, action_id: &str, variant: ButtonVariant) -> Component {
    let mut button = Button {
        variant,
        tone: Tone::Neutral,
        label: lit(label),
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Md,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Default,
        icon_position: None,
    }
    .into_component(id)
    .expect("Button encode");
    button.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::Click,
        action_id,
        ActionLane::Serial,
    )]));
    button
}

/// "Refresh": notifies and publishes `showcase.refresh` naming the tab the
/// browser shows, which only the browser knows.
fn refresh_button() -> Component {
    let mut button = action_button(
        "btn-refresh",
        "Refresh",
        "refresh",
        ButtonVariant::Secondary,
    );
    button.handlers = Some(HandlerMap(vec![(
        EventKind::Click,
        Handler::Backend {
            action_id: "refresh".into(),
            params: CborMap(vec![]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: vec![state_path_dotted(UI_TAB)],
        },
    )]));
    button
}

/// Opens the N2 workspace demo panel in the browser, without a round trip.
fn open_n2_button() -> Component {
    let mut button = Button {
        variant: ButtonVariant::Secondary,
        tone: Tone::Neutral,
        label: BindRef::I18n {
            key: "n2.open".into(),
            args: Vec::new(),
        },
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Md,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Default,
        icon_position: None,
    }
    .into_component("btn-open-n2")
    .expect("Button encode");
    button.handlers = Some(HandlerMap(vec![(
        EventKind::Click,
        Handler::Local(LocalAction::Navigate {
            panel_id: n2::PANEL_ID.into(),
        }),
    )]));
    button.test_id = TestId::new("open-n2-demo").ok();
    button
}

/// Live state demo - reactive counter (an Increment StatePatch per click),
/// background tick counter and refresh.
fn live_tab() -> Component {
    Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children: vec![
            heading("live-heading", "Live state demo"),
            body_text(
                "live-info",
                lit("Increment patches state via the binary CBOR protocol; the service tick advances every 2 s."),
            ),
            body_text("live-counter", bound("counter")),
            body_text("live-tick-counter", bound("tick_counter")),
            action_button("btn-increment", "Increment", "increment", ButtonVariant::Primary),
            refresh_button(),
            open_n2_button(),
        ],
        padding: Some(Spacing::Md),
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component("tab-live")
    .expect("Stack encode")
}

/// SQL / KV / Vector demo - buttons run the storage suites and the bound
/// result text is updated through StatePatch.
fn storage_tab() -> Component {
    Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children: vec![
            heading("storage-heading", "SQL / KV / Vector demos"),
            body_text("storage-result", bound("demo_result")),
            action_button(
                "btn-kv-demo",
                "Run KV round-trip",
                "run-kv-demo",
                ButtonVariant::Primary,
            ),
            action_button(
                "btn-sql-demo",
                "Run SQL suite",
                "run-sql-demo",
                ButtonVariant::Primary,
            ),
            action_button(
                "btn-vector-demo",
                "Run vector suite",
                "run-vector-demo",
                ButtonVariant::Primary,
            ),
        ],
        padding: Some(Spacing::Md),
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component("tab-storage")
    .expect("Stack encode")
}

// =============================================================================
// State patches & persisted tick counter
// =============================================================================

fn send_state_patch(epoch: u64, ops: Vec<PatchOp>) {
    if let Err(e) = ui_v1::render_state_patch(ADDON_ID, PANEL_ID, epoch, ops) {
        log::warn(&format!("state patch not delivered: {e}"));
    }
}

fn read_tick_counter() -> u64 {
    store_get("tick_counter")
        .ok()
        .flatten()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn write_tick_counter(v: u64) {
    let _ = store_set("tick_counter", &v.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::protocol::ui::walk::validate_shell;

    /// Switching tabs needs no round trip: the strip writes the browser's
    /// `__ui.tab`, every tab has a template, and the strip has no backend
    /// handler that could make one tab's choice another tab's.
    #[test]
    fn tabs_switch_in_the_browser() {
        let shell = panel_shell(7, 0);
        validate_shell(&shell).expect("the shell passes Core's validation");

        let tabs =
            Tabs::try_from_component(&layout_child(&shell, "nav-tabs")).expect("Tabs component");
        assert_eq!(tabs.active_id, ui_v1::bound(UI_TAB));
        assert_eq!(tabs.items.len(), TABS.len());
        for item in &tabs.items {
            let template = item
                .content_template_id
                .as_deref()
                .expect("every tab shows a template");
            assert!(
                shell.templates.iter().any(|t| t.id == template),
                "template {template} is declared"
            );
        }
        assert!(layout_child(&shell, "nav-tabs").handlers.is_none());

        let ui = shell.ui.as_ref().expect("__ui declaration");
        assert_eq!(ui.defaults[0].path, state_path_dotted(UI_TAB));
        assert_eq!(ui.defaults[0].value, CborValue::Text(DEFAULT_TAB.into()));
    }

    /// The counter lives in the panel state: the shell seeds it and a click
    /// increments that value, so the addon holds no count of its own.
    #[test]
    fn counter_starts_in_the_shell() {
        let shell = panel_shell(1, 0);
        assert!(shell
            .initial_state
            .iter()
            .any(|e| e.path == state_path("counter") && e.value == CborValue::U64(0)));
    }

    fn layout_child(shell: &PanelShell, id: &str) -> Component {
        Stack::try_from_component(&shell.layout)
            .expect("Stack layout")
            .children
            .into_iter()
            .find(|c| c.id == id)
            .expect("layout child")
    }
}
