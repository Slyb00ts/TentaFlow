// =============================================================================
// File: addon/host_functions/state.rs - host ABI for the shared AddonStateStore
// The host chooses the shard from the worker. Guests only supply keys within it.
// Permissions: "state.read" (get/list) and "state.write" (set/delete).
//          Fail-closed: a missing permission blocks the call before the store is
//          touched. The CR-006 system-call bypass (is_system_call &&
//          user_id.is_none()) lets a service instance with the declared perms use
//          these functions on behalf of no specific user.
// =============================================================================

use tentaflow_sdk_spec::{StateEntryMeta, StateListOutput, StateSetInput};

use super::super::errors::AbiError;
use super::super::state_store::{
    AddonStateStore, StateScope, StateStoreError, Tier, MAX_VALUE_BYTES,
};
use super::abi_helpers::{write_output_with_retry_semantics, PayloadKind};
use super::cbor_io::{read_input_cbor, write_cbor_capped};
use super::{audit_log, check_permission, get_memory, read_guest_string, AddonState, WasmCaller};
use crate::addon::ui_session::{global_registry, UiCallKind, UiCallStamp};

const PERM_READ: &str = "state.read";
const PERM_WRITE: &str = "state.write";

/// Maximum key length accepted across all state host functions (matches the
/// storage/config key cap). A key longer than this is rejected before the store
/// is touched.
const MAX_KEY_LENGTH: usize = 1024;

/// State-specific input ceiling for `state_set_v1`. A single set carries at most
/// one value (`MAX_VALUE_BYTES`) + one key (`MAX_KEY_LENGTH`) plus a small CBOR
/// map framing allowance. We intentionally do NOT reuse the 8 MiB
/// `PayloadKind::ServiceCall` ceiling here: a guest must not be able to push an
/// 8 MiB body through the state path (the store caps the value at 1 MiB anyway,
/// so anything bigger is wasted decode work and a needless DoS surface).
const STATE_SET_MAX_INPUT_BYTES: usize = MAX_VALUE_BYTES + MAX_KEY_LENGTH + 4 * 1024;

/// Maximum number of entries `state_list_v1` returns in one call. A shard may
/// hold up to `MAX_ENTRIES_PER_ADDON` (50k) keys; cloning + encoding all of them
/// would build a multi-megabyte response. The list is clipped to this many
/// entries and `truncated` is set so the addon can narrow its prefix.
const STATE_LIST_MAX_ENTRIES: usize = 1000;

/// Estimated byte budget for the encoded `StateListOutput`, kept well under the
/// 8 MiB `ServiceCall` ceiling. With `STATE_LIST_MAX_ENTRIES` (1000) and the
/// per-entry overhead this bounds a realistic response to a few hundred KiB.
const STATE_LIST_MAX_BYTES: usize = 1024 * 1024;

/// Wire encoding of `Tier` carried by `StateSetInput::tier` /
/// `StateEntryMeta::tier`. Kept here next to the only translation site so the
/// host never leaks the internal `Tier` enum across the ABI.
const TIER_EPHEMERAL: u8 = tentaflow_sdk_spec::STATE_TIER_EPHEMERAL;
const TIER_DURABLE: u8 = tentaflow_sdk_spec::STATE_TIER_DURABLE;

fn state_scope(state: &AddonState) -> StateScope {
    StateScope::new(
        &state.addon_id,
        crate::addon::worker_org(state.org_id.as_deref()),
    )
}

const ENGINE_FLOW_STATE_KEY: &str = "engine_flow_model";
const ENGINE_FLOW_STATE_KEY_PREFIX: &str = "engine_flow_model:";

fn is_model_key(key: &str) -> bool {
    key == ENGINE_FLOW_STATE_KEY || key.starts_with(ENGINE_FLOW_STATE_KEY_PREFIX)
}

// Model names belong to the installed package. Deriving them from the manifest
// keeps them read-only and prevents a guest write from reaching other tenants.
fn model_entries(state: &AddonState) -> impl Iterator<Item = (String, String)> + '_ {
    let flows = &state.manifest.engine_flows;
    flows
        .first()
        .into_iter()
        .map(|flow| (ENGINE_FLOW_STATE_KEY.to_owned(), flow))
        .chain(
            flows
                .iter()
                .map(|flow| (format!("{ENGINE_FLOW_STATE_KEY_PREFIX}{}", flow.id), flow)),
        )
        .map(|(key, flow)| {
            (
                key,
                crate::addon::lifecycle::engine_flow_published_name(&state.addon_id, &flow.id),
            )
        })
}

fn tier_to_wire(tier: Tier) -> u8 {
    match tier {
        Tier::Ephemeral => TIER_EPHEMERAL,
        Tier::Durable => TIER_DURABLE,
    }
}

fn tier_from_wire(raw: u8) -> Option<Tier> {
    match raw {
        TIER_EPHEMERAL => Some(Tier::Ephemeral),
        TIER_DURABLE => Some(Tier::Durable),
        _ => None,
    }
}

/// Maps a store error to the canonical ABI code: an oversized value is a
/// payload-size failure, an over-quota write is a quota failure.
fn store_error_to_abi(err: StateStoreError) -> AbiError {
    match err {
        StateStoreError::ValueTooLarge => AbiError::PayloadTooLarge,
        StateStoreError::AddonQuotaExceeded => AbiError::QuotaExceeded,
        StateStoreError::AddonRemoved => AbiError::NotFound,
    }
}

// =============================================================================
// state_get_v1 - read one value from the calling addon's shared state
// =============================================================================

/// Host function: returns the value for `key` from the calling addon's shard.
///
/// ABI:
/// - key_ptr/key_len: key (UTF-8)
/// - out_ptr/out_cap: buffer for the raw value bytes
/// - out_len_ptr: bytes written (u32 LE) - on too-small, the required size
/// - Returns: `AbiError::Ok`, `AbiError::NotFound` (absent), `OutputBufferTooSmall`
///   (retry with a bigger buffer) or another error code.
///
/// Reads are light (no audit log) - matching the config/storage read convention.
pub fn state_get_v1(
    mut caller: WasmCaller<'_, AddonState>,
    key_ptr: i32,
    key_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let _timer = crate::services::pipeline_rate::timer("host.state_get", &caller.data().addon_id);
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    // Reject an oversized key by its declared length BEFORE reading/decoding the
    // guest bytes, so a malicious addon cannot make the host scan/allocate a huge
    // buffer just to fail the length check afterwards.
    if key_len < 0 || key_len as usize > MAX_KEY_LENGTH {
        return AbiError::PayloadTooLarge.as_i32();
    }

    let key = match read_guest_string(&memory, &caller, key_ptr, key_len) {
        Some(s) => s.to_string(),
        None => return AbiError::Operation.as_i32(),
    };
    if key.is_empty() {
        return AbiError::Operation.as_i32();
    }

    if !check_permission(caller.data(), PERM_READ, None) {
        audit_log(
            caller.data(),
            "state.get",
            Some("state"),
            Some(&key),
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    let value = if is_model_key(&key) {
        model_entries(caller.data())
            .find(|(k, _)| k == &key)
            .map(|(_, v)| v.into_bytes())
    } else {
        AddonStateStore::global().get(&state_scope(caller.data()), &key)
    };
    match value {
        Some(value) => write_output_with_retry_semantics(
            &memory,
            &mut caller,
            &value,
            out_ptr,
            out_cap,
            out_len_ptr,
        ),
        None => AbiError::NotFound.as_i32(),
    }
}

// =============================================================================
// state_set_v1 - write one value into the calling addon's shared state
// =============================================================================

/// Host function: writes `value` under `key` with the requested `tier`.
///
/// ABI:
/// - in_ptr/in_len: CBOR `StateSetInput { key, value, tier }`
/// - Returns: `AbiError::Ok`, `Permission`, `PayloadTooLarge` (value over the
///   per-value cap), `QuotaExceeded` (over the per-addon cap) or `Operation`
///   (malformed input / bad key / unknown tier).
///
/// Writes are significant - audit-logged like the other mutating host fns.
pub fn state_set_v1(mut caller: WasmCaller<'_, AddonState>, in_ptr: i32, in_len: i32) -> i32 {
    let _timer = crate::services::pipeline_rate::timer("host.state_set", &caller.data().addon_id);
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    // Permission first: a write without `state.write` is denied before the host
    // decodes (or even bounds-checks) any guest payload.
    if !check_permission(caller.data(), PERM_WRITE, None) {
        audit_log(
            caller.data(),
            "state.set",
            Some("state"),
            None,
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    // State-specific input ceiling BEFORE the CBOR decode: a single set can never
    // legitimately exceed value+key+framing, so reject an oversized body without
    // pushing the full 8 MiB ServiceCall ceiling through this path.
    if in_len < 0 || in_len as usize > STATE_SET_MAX_INPUT_BYTES {
        audit_log(
            caller.data(),
            "state.set",
            Some("state"),
            None,
            "error",
            Some("input exceeds state set cap"),
        );
        return AbiError::PayloadTooLarge.as_i32();
    }

    let input: StateSetInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };

    if input.key.is_empty() || input.key.len() > MAX_KEY_LENGTH {
        audit_log(
            caller.data(),
            "state.set",
            Some("state"),
            None,
            "error",
            Some("empty or oversized key"),
        );
        return AbiError::Operation.as_i32();
    }

    let tier = match tier_from_wire(input.tier) {
        Some(t) => t,
        None => {
            audit_log(
                caller.data(),
                "state.set",
                Some("state"),
                Some(&input.key),
                "error",
                Some("unknown tier"),
            );
            return AbiError::Operation.as_i32();
        }
    };

    // Per-tab UI state is written by the calls of that tab's panel. A call a
    // newer one already replaced must not overwrite what the newer one wrote,
    // so its ephemeral write is refused - a write conditional on the call still
    // being current. Durable writes are data, not view state, and stay allowed.
    let stamp = caller.data().call_provenance.ui.clone();
    if !write_is_current(tier, stamp.as_ref()) {
        audit_log(
            caller.data(),
            "state.set",
            Some("state"),
            Some(&input.key),
            "denied",
            Some("superseded"),
        );
        return AbiError::Conflict.as_i32();
    }

    if is_model_key(&input.key) {
        return AbiError::Permission.as_i32();
    }
    let scope = state_scope(caller.data());
    match AddonStateStore::global().set(&scope, &input.key, input.value, tier) {
        Ok(()) => {
            if matches!(tier, Tier::Ephemeral) {
                if let Some(stamp) = &stamp {
                    note_panel_key(&scope, stamp, &input.key);
                }
            }
            audit_log(
                caller.data(),
                "state.set",
                Some("state"),
                Some(&input.key),
                "ok",
                None,
            );
            AbiError::Ok.as_i32()
        }
        Err(e) => {
            let abi = store_error_to_abi(e);
            audit_log(
                caller.data(),
                "state.set",
                Some("state"),
                Some(&input.key),
                "error",
                Some(abi.description()),
            );
            abi.as_i32()
        }
    }
}

/// Whether a write may land: an ephemeral write of a superseded UI call may not.
fn write_is_current(tier: Tier, stamp: Option<&UiCallStamp>) -> bool {
    !(matches!(tier, Tier::Ephemeral) && stamp.is_some_and(|s| s.ticket.is_superseded()))
}

/// Ties an ephemeral key a panel's own call wrote to that panel, so closing
/// the panel drops it (see `SessionRegistry::release_closed`). Addons key
/// per-tab view state by the panel epoch, which is unique per tab: without
/// this, every opened tab would leave its keys behind until LRU eviction.
fn note_panel_key(scope: &StateScope, stamp: &UiCallStamp, key: &str) {
    match stamp.kind {
        UiCallKind::Action | UiCallKind::ServerCall | UiCallKind::PanelOpen => {}
        UiCallKind::AuthReplay | UiCallKind::StreamCompletion | UiCallKind::Background => return,
    }
    let Some(connection) = global_registry().and_then(|r| r.get(stamp.connection_id)) else {
        return;
    };
    connection
        .lock()
        .note_ephemeral_key(scope, &stamp.panel_id, stamp.panel_epoch, key);
}

// =============================================================================
// state_delete_v1 - remove one key from the calling addon's shared state
// =============================================================================

/// Host function: removes `key`. Returns 1 if it existed, 0 if it was absent
/// (both are non-error outcomes), or a negative-equivalent error code on
/// permission/memory failure.
///
/// ABI:
/// - key_ptr/key_len: key (UTF-8)
/// - Returns: 1 (deleted), 0 (absent), `Permission` or `Operation`.
pub fn state_delete_v1(mut caller: WasmCaller<'_, AddonState>, key_ptr: i32, key_len: i32) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    // Reject an oversized key by its declared length before reading the bytes.
    if key_len < 0 || key_len as usize > MAX_KEY_LENGTH {
        return AbiError::PayloadTooLarge.as_i32();
    }

    let key = match read_guest_string(&memory, &caller, key_ptr, key_len) {
        Some(s) => s.to_string(),
        None => return AbiError::Operation.as_i32(),
    };
    if key.is_empty() {
        return AbiError::Operation.as_i32();
    }

    if !check_permission(caller.data(), PERM_WRITE, None) {
        audit_log(
            caller.data(),
            "state.delete",
            Some("state"),
            Some(&key),
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    if is_model_key(&key) {
        return AbiError::Permission.as_i32();
    }
    let deleted = AddonStateStore::global().delete(&state_scope(caller.data()), &key);
    audit_log(
        caller.data(),
        "state.delete",
        Some("state"),
        Some(&key),
        "ok",
        Some(if deleted { "deleted" } else { "absent" }),
    );
    if deleted {
        1
    } else {
        0
    }
}

// =============================================================================
// state_list_v1 - list key metadata under an optional prefix
// =============================================================================

/// Host function: lists `{key, size, tier}` for every key under `prefix` (or all
/// keys when prefix is empty), scoped to the calling addon.
///
/// ABI:
/// - prefix_ptr/prefix_len: prefix (UTF-8); (0,0) lists all keys
/// - out_ptr/out_cap: buffer for CBOR `StateListOutput`
/// - out_len_ptr: bytes written (u32 LE) - on too-small, the required size
/// - Returns: `AbiError::Ok`, `Permission`, `OutputBufferTooSmall` or error.
///
/// Lists are light (no audit log) - matching the storage list-read convention.
pub fn state_list_v1(
    mut caller: WasmCaller<'_, AddonState>,
    prefix_ptr: i32,
    prefix_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };

    // Reject an oversized prefix by its declared length before reading the bytes
    // (the prefix may be empty = list all, but a too-long one is rejected).
    if prefix_len < 0 || prefix_len as usize > MAX_KEY_LENGTH {
        return AbiError::PayloadTooLarge.as_i32();
    }

    let prefix = if prefix_ptr != 0 && prefix_len > 0 {
        match read_guest_string(&memory, &caller, prefix_ptr, prefix_len) {
            Some(s) => Some(s.to_string()),
            None => return AbiError::Operation.as_i32(),
        }
    } else {
        None
    };

    if !check_permission(caller.data(), PERM_READ, None) {
        audit_log(
            caller.data(),
            "state.list",
            Some("state"),
            prefix.as_deref(),
            "denied",
            None,
        );
        return AbiError::Permission.as_i32();
    }

    let (collected, truncated) = AddonStateStore::global().list_bounded(
        &state_scope(caller.data()),
        prefix.as_deref(),
        STATE_LIST_MAX_ENTRIES,
        STATE_LIST_MAX_BYTES,
        model_entries(caller.data()).map(|(key, model)| (key, model.len(), Tier::Durable)),
    );
    let entries = collected
        .into_iter()
        .map(|(key, size, tier)| StateEntryMeta {
            key,
            size: size as u64,
            tier: tier_to_wire(tier),
        })
        .collect();
    let output = StateListOutput { entries, truncated };

    write_cbor_capped(
        &memory,
        &mut caller,
        &output,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn workers_cannot_read_list_or_remove_another_organizations_keys() {
        use crate::addon::{deadline_fixture as fixture, fs_sandbox::with_tmp_home};
        with_tmp_home(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let _runtime = rt.enter();
            let addon = "state-isolation";
            let (db, manager) = fixture::manager(addon);
            fixture::set_cap(&db, addon, 2);
            let wat = format!(
                r#"(module
                {}
                (import "tentaflow" "state_set_v1" (func $set (param i32 i32) (result i32)))
                (import "tentaflow" "state_get_v1" (func $get (param i32 i32 i32 i32 i32) (result i32)))
                (import "tentaflow" "state_list_v1" (func $list (param i32 i32 i32 i32 i32) (result i32)))
                (import "tentaflow" "state_delete_v1" (func $del (param i32 i32) (result i32)))
                (memory (export "memory") 1)
                (data (i32.const 16) "key")
                (func (export "set") (param i32) (result i32) (call $set (i32.const 64) (local.get 0)))
                (func (export "get") (result i32)
                    (call $get (i32.const 16) (i32.const 3) (i32.const 256) (i32.const 512) (i32.const 32)))
                (func (export "list") (result i32)
                    (call $list (i32.const 0) (i32.const 0) (i32.const 256) (i32.const 512) (i32.const 32)))
                (func (export "delete") (result i32) (call $del (i32.const 16) (i32.const 3))))"#,
                fixture::revision_section(tentaflow_addon_wasm_check::WIRE_REV)
            );
            fixture::replace_code(addon, &wat);
            for (org, value) in [("org-a", 1), ("org-b", 2), ("org-a", 0)] {
                let mut lent = fixture::lend(&manager, addon, org);
                let worker = &mut lent.0;
                let store = &mut worker.store;
                store
                    .data_mut()
                    .permissions
                    .extend([PERM_READ.to_owned(), PERM_WRITE.to_owned()]);
                let memory = worker.instance.get_memory(&mut *store, "memory").unwrap();
                let mut call = |name: &str| {
                    worker
                        .instance
                        .get_typed_func::<(), i32>(&mut *store, name)
                        .unwrap()
                        .call(&mut *store, ())
                        .unwrap()
                };
                if value == 0 {
                    assert_eq!(call("get"), AbiError::Ok.as_i32());
                    assert_eq!(memory.data(&*store)[256], 1);
                } else {
                    assert_eq!(call("get"), AbiError::NotFound.as_i32());
                    assert_eq!(call("delete"), 0);
                    assert_eq!(call("list"), AbiError::Ok.as_i32());
                    let listed: StateListOutput =
                        minicbor::decode(&memory.data(&*store)[256..]).unwrap();
                    assert!(listed.entries.is_empty());
                    let bytes = minicbor::to_vec(StateSetInput {
                        key: "key".into(),
                        value: vec![value],
                        tier: TIER_EPHEMERAL,
                    })
                    .unwrap();
                    memory.write(&mut *store, 64, &bytes).unwrap();
                    let set = worker
                        .instance
                        .get_typed_func::<i32, i32>(&mut *store, "set")
                        .unwrap();
                    assert_eq!(
                        set.call(store, bytes.len() as i32).unwrap(),
                        AbiError::Ok.as_i32()
                    );
                }
                fixture::give_back(&manager, addon, lent);
            }
            manager.shutdown();
            AddonStateStore::global().drop_addon(addon);
        });
    }

    #[test]
    fn tier_wire_roundtrip() {
        assert_eq!(tier_from_wire(TIER_EPHEMERAL), Some(Tier::Ephemeral));
        assert_eq!(tier_from_wire(TIER_DURABLE), Some(Tier::Durable));
        assert_eq!(tier_from_wire(2), None);
        assert_eq!(tier_from_wire(255), None);
        assert_eq!(tier_to_wire(Tier::Ephemeral), TIER_EPHEMERAL);
        assert_eq!(tier_to_wire(Tier::Durable), TIER_DURABLE);
    }

    #[test]
    fn store_error_mapping() {
        assert_eq!(
            store_error_to_abi(StateStoreError::ValueTooLarge),
            AbiError::PayloadTooLarge
        );
        assert_eq!(
            store_error_to_abi(StateStoreError::AddonQuotaExceeded),
            AbiError::QuotaExceeded
        );
    }

    #[test]
    fn state_set_input_cap_under_service_call_ceiling() {
        // The state-specific set ceiling must be far below the 8 MiB ServiceCall
        // ceiling so a guest cannot push a giant body through the state path.
        assert!(STATE_SET_MAX_INPUT_BYTES < 8 * 1024 * 1024);
        // It must still admit a full legal set: max value + max key + framing.
        assert!(STATE_SET_MAX_INPUT_BYTES >= MAX_VALUE_BYTES + MAX_KEY_LENGTH);
    }

    #[test]
    fn superseded_call_cannot_write_ephemeral_state() {
        use crate::addon::ui_session::LaneTicket;
        use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
        let stamp = UiCallStamp {
            connection_id: 1,
            org_id: crate::services::org::DEFAULT_ORG_ID.into(),
            panel_id: "main".into(),
            panel_epoch: 3,
            intent: 9,
            kind: UiCallKind::Action,
            lane: ActionLane::Latest,
            supersede_key: Some(crate::addon::ui_session::SupersedeKey::Action("open_note".into())),
            ticket: LaneTicket::new(),
        };
        assert!(write_is_current(Tier::Ephemeral, Some(&stamp)));
        assert!(write_is_current(Tier::Ephemeral, None));

        stamp.ticket.supersede();
        assert!(!write_is_current(Tier::Ephemeral, Some(&stamp)));
        // Durable data is not view state: a superseded call may still save it.
        assert!(write_is_current(Tier::Durable, Some(&stamp)));
    }

    #[test]
    fn state_list_budget_under_service_call_ceiling() {
        // The list byte budget stays well under the ServiceCall ceiling so a
        // bounded list can never exceed the host output cap.
        assert!(STATE_LIST_MAX_BYTES < 8 * 1024 * 1024);
        assert!(STATE_LIST_MAX_ENTRIES > 0);
    }

    // End-to-end DoS-guard behaviour of the bounded list path used by the host
    // function: a full shard is clipped to STATE_LIST_MAX_ENTRIES with truncated
    // set, never materialising all 50k keys.
    #[test]
    fn host_list_path_clips_full_shard() {
        let store = AddonStateStore::new();
        let scope = StateScope::new("addon", "org-a");
        for i in 0..(STATE_LIST_MAX_ENTRIES + 500) {
            store
                .set(&scope, &format!("k{i:06}"), b"v".to_vec(), Tier::Ephemeral)
                .unwrap();
        }
        let (entries, truncated) = store.list_bounded(
            &scope,
            None,
            STATE_LIST_MAX_ENTRIES,
            STATE_LIST_MAX_BYTES,
            [],
        );
        assert_eq!(entries.len(), STATE_LIST_MAX_ENTRIES);
        assert!(truncated);
    }
}
