// =============================================================================
// File: addon/host_functions/events.rs - scoped event subscriptions and publication
// =============================================================================

use tentaflow_sdk_spec::protocol::value_json::value_to_json;
use tentaflow_sdk_spec::{EventPublishInput, EventSubscribeInput};
use tracing::info;

use super::abi_helpers::PayloadKind;
use super::cbor_io::read_input_cbor;
use super::{audit_log, check_permission, get_memory, AddonState, WasmCaller};
use crate::addon::errors::AbiError;
use crate::addon::event_bus::{EventBus, EventSubscriber};

/// A worker may subscribe during startup, even if it never reaches the pool.
pub(crate) fn cleanup_instance_subscriptions(bus: &EventBus, instance_id: &str) {
    bus.remove_subscribers(|s| s.instance_id == instance_id);
}

// =============================================================================
// event_subscribe - subskrypcja eventu
// =============================================================================

/// Host function: subskrybuje typ eventu.
/// Core wywola guest export `on_event(event_ptr, event_len)` przy dostarczeniu.
///
/// ABI: input CBOR `EventSubscribeInput`. Returns the subscription id (> 0)
/// or a negated `AbiError` code - never a positive one, which the caller
/// would read as an id. A filter without a JSON form (bytes, non-text keys)
/// is refused at the ABI boundary.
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

    if let Err(e) = filter.as_ref().map(value_to_json).transpose() {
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

    let state = caller.data();

    info!(
        "event_subscribe: addon='{}', event_type='{}'",
        state.addon_id, event_type
    );

    let subscriber = EventSubscriber {
        org_id: crate::addon::worker_org(state.org_id.as_deref()).to_owned(),
        addon_id: state.addon_id.clone(),
        instance_id: state.instance_id.clone(),
    };
    let subscription_id = state.event_bus.subscribe(&event_type, subscriber);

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

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
    use super::*;
    use crate::addon::{deadline_fixture as fixture, fs_sandbox::with_tmp_home};

    #[test]
    fn published_event_reaches_only_its_organizations_worker() {
        with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let addon = "event-isolation";
            let (db, manager) = fixture::manager(addon);
            fixture::set_cap(&db, addon, 2);
            let wat = format!(
                r#"(module
                    {}
                    (import "tentaflow" "event_subscribe" (func $sub (param i32 i32) (result i32)))
                    (import "tentaflow" "event_publish" (func $pub (param i32 i32) (result i32)))
                    (memory (export "memory") 1)
                    (func (export "alloc") (param i32) (result i32) (i32.const 4096))
                    (func (export "subscribe") (param i32 i32) (result i32)
                        (call $sub (local.get 0) (local.get 1)))
                    (func (export "publish") (param i32 i32) (result i32)
                        (call $pub (local.get 0) (local.get 1)))
                    (func (export "on_event") (param i32 i32) (result i32)
                        (i32.store8 (i32.const 16) (i32.const 1))
                        (i32.const 0)))"#,
                fixture::revision_section(tentaflow_addon_wasm_check::WIRE_REV),
            );
            fixture::replace_code(addon, &wat);
            let bus = manager.event_bus();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            bus.set_dispatch_sender(tx);
            for (org, pattern) in [("org-b", "*"), ("org-a", "private.*")] {
                let mut lent = fixture::lend(&manager, addon, org);
                let worker = &mut lent.0;
                worker.store.data_mut().permissions.push("events".into());
                let memory = worker
                    .instance
                    .get_memory(&mut worker.store, "memory")
                    .unwrap();
                let mut invoke = |name: &str, bytes: Vec<u8>| {
                    memory.write(&mut worker.store, 64, &bytes).unwrap();
                    worker
                        .instance
                        .get_typed_func::<(i32, i32), i32>(&mut worker.store, name)
                        .unwrap()
                        .call(&mut worker.store, (64, bytes.len() as i32))
                        .unwrap()
                };
                assert!(
                    invoke(
                        "subscribe",
                        minicbor::to_vec(EventSubscribeInput {
                            event_type: pattern.into(),
                            filter: None,
                        })
                        .unwrap()
                    ) > 0
                );
                if org == "org-a" {
                    let bytes = minicbor::to_vec(EventPublishInput {
                        event_type: "private.note".into(),
                        payload: tentaflow_sdk_spec::protocol::value_json::json_to_value(
                            &serde_json::json!({"org_id": "org-b"}),
                        )
                        .unwrap(),
                    })
                    .unwrap();
                    assert_eq!(invoke("publish", bytes), 0);
                }
                fixture::give_back(&manager, addon, lent);
            }
            let event = rx.try_recv().unwrap();
            assert_eq!(
                bus.get_subscribers(&event.org_id, &event.event_type).len(),
                1
            );
            manager.handle_event(event).unwrap();
            for (org, expected) in [("org-b", 0), ("org-a", 1)] {
                let mut lent = fixture::lend(&manager, addon, org);
                let worker = &mut lent.0;
                let memory = worker
                    .instance
                    .get_memory(&mut worker.store, "memory")
                    .unwrap();
                assert_eq!(memory.data(&worker.store)[16], expected, "{org}");
                fixture::give_back(&manager, addon, lent);
            }
            manager.retire_idle_workers(addon, "org-b");
            assert!(bus.get_subscribers("org-b", "private.note").is_empty());
            assert_eq!(bus.get_subscribers("org-a", "private.note").len(), 1);
            manager.shutdown();
        });
    }
}
