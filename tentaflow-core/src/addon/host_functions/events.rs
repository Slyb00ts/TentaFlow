// =============================================================================
// Plik: addon/host_functions/events.rs
// Opis: Host functions Event API - subskrypcja i publikacja eventow.
//       Addon subskrybuje eventy; Core wywola guest export on_event() przy dostarczeniu.
//       Wejscie obu funkcji to CBOR (`EventPublishInput`, `EventSubscribeInput`);
//       ladunek i filtr sa trescia dowolna i na granicy zamieniaja sie w JSON,
//       bo bus i kolumna `event_filter_json` trzymaja JSON.
// Uprawnienia: "events" z resource=<event_type> (per-typ event). Fail-closed -
//              brak uprawnienia blokuje zarowno subscribe jak i publish.
// =============================================================================

use tentaflow_sdk_spec::protocol::value_json::value_to_json;
use tentaflow_sdk_spec::{EventPublishInput, EventSubscribeInput};
use tracing::info;

use super::abi_helpers::PayloadKind;
use super::cbor_io::read_input_cbor;
use super::{audit_log, check_permission, get_memory, AddonState, WasmCaller};
use crate::addon::errors::AbiError;
use crate::addon::event_bus::EventSubscriber;
use crate::addon::runtime;

// =============================================================================
// event_subscribe - subskrypcja eventu
// =============================================================================

/// Host function: subskrybuje typ eventu.
/// Core wywola guest export `on_event(event_ptr, event_len)` przy dostarczeniu.
///
/// ABI: input CBOR `EventSubscribeInput`. Returns the subscription id (> 0)
/// or a negated `AbiError` code - never a positive one, which the caller
/// would read as an id. A filter without a JSON form (bytes, non-text keys)
/// is refused rather than stored altered.
pub fn event_subscribe(
    mut caller: WasmCaller<'_, AddonState>,
    input_ptr: i32,
    input_len: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return -AbiError::Operation.as_i32(),
    };

    let EventSubscribeInput { event_type, filter } = match read_input_cbor(
        &memory,
        &caller,
        input_ptr,
        input_len,
        PayloadKind::ServiceCall,
    ) {
        Ok(v) => v,
        Err(e) => return -e.as_i32(),
    };

    // Sprawdz uprawnienie events z wzorcem event_type
    if !check_permission(caller.data(), "events", Some(&event_type)) {
        audit_log(
            caller.data(),
            "event.subscribe",
            Some("events"),
            Some(&event_type),
            "denied",
            None,
        );
        return -AbiError::Permission.as_i32();
    }

    let filter_json = match filter.as_ref().map(value_to_json).transpose() {
        Ok(f) => f.map(|f| f.to_string()),
        Err(e) => {
            audit_log(
                caller.data(),
                "event.subscribe",
                Some("events"),
                Some(&event_type),
                "error",
                Some(&format!("filter: {e}")),
            );
            return -AbiError::Operation.as_i32();
        }
    };

    let addon_id = caller.data().addon_id.clone();
    let instance_id = caller.data().instance_id.clone();

    info!(
        "event_subscribe: addon='{}', event_type='{}'",
        addon_id, event_type
    );

    // Resolve event export name from the addon's manifest runtime
    let rt_id = caller
        .data()
        .manifest
        .runtime
        .as_deref()
        .unwrap_or("wasmtime");
    let event_export = runtime::adapter_for_runtime(rt_id)
        .map(|a| a.export_on_event().to_string())
        .unwrap_or_else(|| "on_event".to_string());

    let subscriber = EventSubscriber {
        addon_id: addon_id.clone(),
        instance_id: instance_id.clone(),
        callback_name: event_export,
    };

    let subscription_id = caller.data().event_bus.subscribe(&event_type, subscriber);

    // Zapisz subskrypcje w DB
    {
        match caller.data().db.write() {
            Ok(conn) => {
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO addon_event_subscriptions \
                     (addon_id, instance_id, event_type, event_filter_json, is_active) \
                     VALUES (?1, ?2, ?3, ?4, 1)",
                    rusqlite::params![&addon_id, &instance_id, &event_type, &filter_json],
                );
            }
            Err(_) => return -AbiError::Operation.as_i32(),
        }
    }

    audit_log(
        caller.data(),
        "event.subscribe",
        Some("events"),
        Some(&event_type),
        "ok",
        None,
    );

    subscription_id as i32
}

// =============================================================================
// event_publish - publikacja eventu
// =============================================================================

/// Host function: publikuje event na bus.
/// Wymaga uprawnienia 'events' z resource = event_type.
///
/// ABI: input CBOR `EventPublishInput`. Returns 0 or an `AbiError` code. A
/// payload without a JSON form (bytes, non-text keys, NaN) is refused:
/// subscribers and the event history read JSON.
pub fn event_publish(
    mut caller: WasmCaller<'_, AddonState>,
    input_ptr: i32,
    input_len: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    let EventPublishInput {
        event_type,
        payload,
    } = match read_input_cbor(
        &memory,
        &caller,
        input_ptr,
        input_len,
        PayloadKind::ServiceCall,
    ) {
        Ok(v) => v,
        Err(e) => return e.as_i32(),
    };

    let payload = match value_to_json(&payload) {
        Ok(p) => p,
        Err(_) => return AbiError::Operation.as_i32(),
    };

    let state = caller.data();
    let req_caller = crate::services::service_call::CallerContext {
        addon_id: state.addon_id.clone(),
        user_id: state.user_id.clone(),
        instance_id: Some(state.instance_id.clone()),
        is_system_call: state.is_system_call,
        org_id: state.org_id.clone(),
        provenance: None,
    };
    let bus = state.event_bus.clone();
    let db = state.db.clone();
    let checker = state.permission_checker.clone();
    let permissions = state.permissions.clone();

    info!(
        "event_publish: addon='{}', event_type='{}'",
        req_caller.addon_id, event_type
    );

    match crate::addon::event_publish::publish_event(
        &bus,
        &db,
        &req_caller,
        Some(&checker),
        &permissions,
        &event_type,
        payload,
    ) {
        Ok(()) => AbiError::Ok.as_i32(),
        Err(crate::addon::event_publish::EventPublishError::Permission { .. }) => {
            AbiError::Permission.as_i32()
        }
        Err(_) => AbiError::Operation.as_i32(),
    }
}
