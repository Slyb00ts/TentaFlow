// =============================================================================
// File: tests/e2e_smoke_cbor_test.rs
// E2E smoke test - validates the full CBOR UI pipeline against the bundled
// sdk-showcase addon: PanelShell on on_panel_open (tabs rendered from its
// templates in the browser), "increment" action producing StatePatch, all of
// it canonical CBOR decodable by tentaflow-sdk-spec.
// Messages are read from a UI session's outbox - the queue the WebSocket
// drains. Every test opens its panel on its own connection of the process-wide
// session registry and stamps its calls with that connection, so parallel
// tests never see each other's messages.
// =============================================================================

use std::path::Path;
use std::sync::Arc;

use parking_lot::Mutex as ParkingMutex;
use tentaflow_core::addon::event_bus::EventBus;
use tentaflow_core::addon::host_functions;
use tentaflow_core::addon::host_functions::network::NetworkConnectionManager;
use tentaflow_core::addon::oauth_refresh_guard::OAuthRefreshGuard;
use tentaflow_core::addon::permissions::PermissionChecker;
use tentaflow_core::addon::runtime::{compile_module, create_engine, create_linker, instantiate};
use tentaflow_core::addon::ui_session::{
    self, LaneTicket, SessionRegistry, UiCallKind, UiCallStamp, UiOutbox,
};
use tentaflow_core::addon::{AddonCallProvenance, AddonManifest, AddonState};
use tentaflow_core::crypto::SettingsCipher;
use tentaflow_core::db;

use tentaflow_sdk_spec::protocol::ui::bind::{BindRef, PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::protocol::ui::layout::{Stack, Tabs};
use tentaflow_sdk_spec::protocol::ui::panel::PanelShell;
use tentaflow_sdk_spec::protocol::ui::patch::PatchOpKind;
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiPayload;
use tentaflow_sdk_spec::protocol::ui::walk::{validate_shell, validate_tree, TreeScope};
use tentaflow_sdk_spec::protocol::value::Value as CborValue;
use tentaflow_sdk_spec::validate_canonical;
use tentaflow_sdk_spec::Envelope;

const E2E_SMOKE_WASM: &str =
    "../target-addon-wasm/wasm32-wasip1/release-wasm/tentaflow_addon_sdk_showcase.wasm";

// =============================================================================
// Fixtures
// =============================================================================

fn create_test_db() -> db::DbPool {
    let conn = rusqlite::Connection::open_in_memory().expect("open in-memory DB");
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
        .expect("pragmas");
    db::migrations::run(&conn).expect("migrations");
    Arc::new(tentaflow_core::db::Db::from_connection(conn))
}

fn load_e2e_smoke_wasm() -> Vec<u8> {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let wasm_path = Path::new(manifest_dir).join(E2E_SMOKE_WASM);
    std::fs::read(&wasm_path).unwrap_or_else(|e| {
        panic!(
            "Cannot read WASM at {:?}: {}. Build addon first: \
             build tentaflow-core (its build.rs compiles bundled addons with --profile release-wasm)",
            wasm_path, e
        )
    })
}

fn create_addon_state(db: db::DbPool, addon_id: &str, user_id: Option<&str>) -> AddonState {
    AddonState {
        addon_id: addon_id.to_string(),
        instance_id: "sdk-showcase-test-001".to_string(),
        user_id: user_id.map(str::to_owned),
        org_id: None,
        db: db.clone(),
        permissions: vec!["ui".to_string()],
        event_bus: Arc::new(EventBus::new()),
        permission_checker: Arc::new(PermissionChecker::new(db)),
        fuel_consumed: 0,
        is_system_call: true,
        call_provenance: AddonCallProvenance::addon(),
        rate_limiter: None,
        net_manager: Arc::new(ParkingMutex::new(NetworkConnectionManager::new())),
        settings_cipher: Arc::new(SettingsCipher::new(&[0u8; 32])),
        manifest: Arc::new(AddonManifest::default()),
        memory_limit: 256 * 1024 * 1024,
        router: None,
        oauth_refresh_guard: Arc::new(OAuthRefreshGuard::new()),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
    }
}

/// Boots the addon under `addon_id`.
fn create_instance(
    db: db::DbPool,
    addon_id: &str,
    user_id: Option<&str>,
) -> (wasmtime::Store<AddonState>, wasmtime::Instance) {
    let wasm_bytes = load_e2e_smoke_wasm();
    let engine = create_engine().expect("create engine");
    let module = compile_module(&engine, &wasm_bytes).expect("compile WASM");

    let state = create_addon_state(db, addon_id, user_id);

    let mut store = wasmtime::Store::new(&engine, state);
    store.set_fuel(1_000_000_000).expect("set fuel");
    store.epoch_deadline_trap();
    store.set_epoch_deadline(100);

    let mut linker = create_linker(&engine);
    host_functions::register_host_functions(&mut linker).expect("register host fns");

    let instance = instantiate(&linker, &mut store, &module).expect("instantiate WASM");

    (store, instance)
}

/// The process-wide registry the host functions route through.
fn registry() -> &'static Arc<SessionRegistry> {
    // The first test to get here installs it; later calls are no-ops.
    ui_session::init_global_registry(Arc::new(SessionRegistry::new()));
    ui_session::global_registry().expect("global registry")
}

/// One browser connection with the addon's panel, as the dashboard sees it.
struct UiConnection {
    connection_id: u64,
    addon_id: String,
    outbox: Arc<UiOutbox>,
    epoch: u64,
    intent: u64,
}

impl UiConnection {
    fn new(connection_id: u64, addon_id: &str) -> Self {
        let outbox = registry().register(connection_id, "smoke-user", false);
        Self {
            connection_id,
            addon_id: addon_id.to_owned(),
            outbox,
            epoch: 0,
            intent: 0,
        }
    }

    /// Stamps the next call of `store` as a request of this connection.
    fn stamp(&mut self, store: &mut wasmtime::Store<AddonState>, kind: UiCallKind) {
        self.intent += 1;
        store.data_mut().call_provenance = AddonCallProvenance::ui(UiCallStamp {
            connection_id: self.connection_id,
            panel_id: "main".into(),
            panel_epoch: self.epoch,
            intent: self.intent,
            kind,
            lane: ActionLane::Serial,
            action_id: None,
            ticket: LaneTicket::new(),
        });
    }

    /// PanelOpen as the host runs it: a fresh epoch, then on_panel_open.
    fn open(&mut self, store: &mut wasmtime::Store<AddonState>, instance: &wasmtime::Instance) {
        self.epoch = registry()
            .open_panel(self.connection_id, &self.addon_id, "main")
            .expect("open panel");
        self.stamp(store, UiCallKind::PanelOpen);
        call_panel_open(store, instance, "main", self.epoch);
    }

    fn increment(
        &mut self,
        store: &mut wasmtime::Store<AddonState>,
        instance: &wasmtime::Instance,
    ) {
        self.stamp(store, UiCallKind::Action);
        call_increment(store, instance, self.epoch);
    }

    /// Every envelope queued since the previous drain, checked for canonical
    /// encoding and a continuous `msg_id`.
    fn drain(&mut self) -> Vec<Envelope<UiPayload>> {
        std::iter::from_fn(|| self.outbox.pop_encoded())
            .map(|bytes| {
                validate_canonical(&bytes).expect("envelope CBOR is not canonical");
                minicbor::decode(&bytes).expect("failed to decode the UI envelope")
            })
            .collect()
    }

    fn payloads(&mut self) -> Vec<UiPayload> {
        self.drain().into_iter().map(|e| e.payload).collect()
    }

    fn last(&mut self) -> UiPayload {
        self.payloads().pop().expect("the addon sent no UI message")
    }
}

// =============================================================================
// Tests
// =============================================================================

/// The shell is the whole panel: every tab is a template the browser renders,
/// so no slot content follows it.
#[test]
fn panel_open_emits_one_canonical_panel_shell() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-start", None);
    let mut ui = UiConnection::new(9_101, "showcase-start");

    // The addon renders its shell in on_panel_open, which carries the
    // host-assigned epoch (on_start has none).
    ui.open(&mut store, &instance);

    let envelopes = ui.drain();
    assert_eq!(envelopes.len(), 1, "expected the PanelShell only");
    let env = &envelopes[0];
    assert_eq!(env.msg_id, 1);
    // It answers the PanelOpen request.
    assert_eq!(env.correlation_id, Some(ui.intent));
    assert_eq!(env.basis_seq, Some(ui.intent));

    match &envelopes[0].payload {
        UiPayload::PanelShell(shell) => {
            assert_eq!(shell.addon_id, "showcase-start");
            assert_eq!(shell.panel_id, "main");
            assert_eq!(shell.panel_epoch, ui.epoch);
            assert_eq!(shell.slots.len(), 1);
            assert_eq!(shell.slots[0].id, "content");
            assert_eq!(counter_seed(shell), Some(CborValue::U64(0)));
        }
        other => panic!("expected PanelShell, got tag {:?}", other.tag()),
    }
}

/// Value the shell seeds at `counter`.
fn counter_seed(shell: &PanelShell) -> Option<CborValue> {
    let path = StatePath::new(vec![PathSegment::Key("counter".into())]);
    shell
        .initial_state
        .iter()
        .find(|e| e.path == path)
        .map(|e| e.value.clone())
}

#[test]
fn increment_action_emits_canonical_state_patch() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-increment", None);
    let mut ui = UiConnection::new(9_102, "showcase-increment");
    ui.open(&mut store, &instance);
    ui.drain();

    ui.increment(&mut store, &instance);

    // The action's last UI message is the StatePatch, stamped with its intent.
    let env = ui.drain().pop().expect("the action sent no UI message");
    assert_eq!(env.correlation_id, Some(ui.intent));
    match &env.payload {
        UiPayload::StatePatch(patch) => {
            assert_eq!(patch.addon_id, "showcase-increment");
            assert_eq!(patch.panel_id, "main");
            assert_eq!(patch.panel_epoch, ui.epoch);
            assert_eq!(patch.base_revision, 0);
            assert_eq!(patch.new_revision, 1);
            assert_eq!(patch.ops.len(), 1);
            // The panel holds the count; the addon only adds one to it.
            assert_eq!(patch.ops[0].op, PatchOpKind::Increment { delta: 1 });
        }
        other => panic!("expected StatePatch, got tag {:?}", other.tag()),
    }
}

#[test]
fn multiple_increments_advance_revision() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-repeat", None);
    let mut ui = UiConnection::new(9_103, "showcase-repeat");
    ui.open(&mut store, &instance);

    for _ in 0..3 {
        ui.increment(&mut store, &instance);
    }

    // The last StatePatch moves the revision 2->3 and adds one more click.
    match &ui.last() {
        UiPayload::StatePatch(patch) => {
            assert_eq!(patch.base_revision, 2);
            assert_eq!(patch.new_revision, 3);
            assert_eq!(patch.ops[0].op, PatchOpKind::Increment { delta: 1 });
        }
        other => panic!("expected StatePatch, got {:?}", other.tag()),
    }
}

#[test]
fn cbor_roundtrip_bit_identical() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-roundtrip", None);
    let mut ui = UiConnection::new(9_104, "showcase-roundtrip");
    ui.open(&mut store, &instance);

    let payload = ui.last();
    // Encode, decode, re-encode - the bytes must not change (canonical
    // determinism of what the browser receives).
    let original = minicbor::to_vec(&payload).unwrap();
    let decoded: UiPayload = minicbor::decode(&original).unwrap();
    let re_encoded = minicbor::to_vec(&decoded).unwrap();
    assert_eq!(
        original, re_encoded,
        "re-encoded CBOR differs from original - not canonical"
    );
}

/// A call of another connection's panel, or a call without any connection,
/// leaves this connection's outbox untouched.
#[test]
fn messages_reach_only_the_stamped_connection() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-isolated", None);
    let mut a = UiConnection::new(9_105, "showcase-isolated");
    let mut b = UiConnection::new(9_106, "showcase-isolated");
    a.open(&mut store, &instance);
    b.open(&mut store, &instance);
    a.drain();
    b.drain();
    assert_ne!(a.epoch, b.epoch, "panel epochs are unique in the process");

    // The action carries its tab's epoch and is stamped with its connection,
    // so only that tab hears about it.
    b.increment(&mut store, &instance);
    assert!(a.drain().is_empty());
    assert_eq!(b.drain().len(), 1);

    // No stamp and no user: nobody to deliver to, and nothing is broadcast.
    store.data_mut().call_provenance = AddonCallProvenance::addon();
    call_increment(&mut store, &instance, b.epoch);
    assert!(a.drain().is_empty() && b.drain().is_empty());
}

/// Calls an addon tool through on_request.
fn call_tool(
    store: &mut wasmtime::Store<AddonState>,
    instance: &wasmtime::Instance,
    tool: &str,
    params: serde_json::Value,
) {
    let tentaflow_sdk_spec::Value::Map(entries) =
        tentaflow_sdk_spec::protocol::value_json::json_to_value(&params).unwrap()
    else {
        panic!("tool params are a JSON object");
    };
    let params = tentaflow_sdk_spec::CborMap(
        entries
            .into_iter()
            .map(|(key, value)| match key {
                tentaflow_sdk_spec::Value::Text(key) => (key, value),
                other => panic!("non-text key {other:?}"),
            })
            .collect(),
    );
    let request_bytes = minicbor::to_vec(tentaflow_sdk_spec::ToolRequest {
        tool: tool.to_owned(),
        params,
        user_id: "1".to_owned(),
        idempotency_key: None,
    })
    .unwrap();

    let alloc_fn = instance
        .get_typed_func::<i32, i32>(&mut *store, "alloc")
        .expect("alloc export");
    let input_ptr = alloc_fn
        .call(&mut *store, request_bytes.len() as i32)
        .expect("alloc input");
    let memory = instance
        .get_memory(&mut *store, "memory")
        .expect("memory export");
    memory.data_mut(&mut *store)[input_ptr as usize..input_ptr as usize + request_bytes.len()]
        .copy_from_slice(&request_bytes);

    let out_cap: i32 = 65536;
    let out_ptr = alloc_fn.call(&mut *store, out_cap).expect("alloc output");
    let out_len_ptr = alloc_fn.call(&mut *store, 4).expect("alloc out_len");

    let on_request = instance
        .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&mut *store, "on_request")
        .expect("on_request export");
    let result = on_request
        .call(
            &mut *store,
            (
                input_ptr,
                request_bytes.len() as i32,
                out_ptr,
                out_cap,
                out_len_ptr,
            ),
        )
        .expect("on_request call");
    assert_eq!(result, 0, "{tool} returned non-zero");
}

/// Calls the addon's `ui.main.increment` action through on_request with the
/// params the host builds for a UI action: the panel epoch it validated, under
/// the reserved `__panel_epoch` key (`dispatch/ui_channel.rs`).
fn call_increment(
    store: &mut wasmtime::Store<AddonState>,
    instance: &wasmtime::Instance,
    panel_epoch: u64,
) {
    call_tool(
        store,
        instance,
        "ui.main.increment",
        serde_json::json!({ "__panel_epoch": panel_epoch }),
    );
}

/// Calls the addon's `on_panel_open` export with the given panel id and epoch,
/// choosing its shape by signature like Core's `call_panel_open`: the
/// five-argument export gets an empty context (`ctx_len` 0, an open that came
/// from no browser), the three-argument one only the panel and epoch.
fn call_panel_open(
    store: &mut wasmtime::Store<AddonState>,
    instance: &wasmtime::Instance,
    panel_id: &str,
    epoch: u64,
) {
    let alloc_fn = instance
        .get_typed_func::<i32, i32>(&mut *store, "alloc")
        .expect("alloc export");
    let bytes = panel_id.as_bytes();
    let ptr = alloc_fn
        .call(&mut *store, bytes.len() as i32)
        .expect("alloc panel_id");
    let memory = instance
        .get_memory(&mut *store, "memory")
        .expect("memory export");
    memory.data_mut(&mut *store)[ptr as usize..ptr as usize + bytes.len()].copy_from_slice(bytes);

    let len = bytes.len() as i32;
    // The one export shape Core calls (no browser context here: len 0).
    let result = instance
        .get_typed_func::<(i32, i32, i64, i32, i32), i32>(&mut *store, "on_panel_open")
        .expect("on_panel_open(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len) export")
        .call(&mut *store, (ptr, len, epoch as i64, 0, 0))
        .expect("on_panel_open call");
    assert_eq!(result, 0, "on_panel_open returned non-zero");
}

/// Closing and reopening the panel gives it a fresh epoch and restarts the
/// host-assigned state revisions at 0. A tick while the panel is closed
/// reaches nobody.
#[test]
fn panel_reopen_resets_state_revision() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-reopen", None);
    let mut ui = UiConnection::new(9_107, "showcase-reopen");

    ui.open(&mut store, &instance);
    let first_epoch = ui.epoch;
    let connection = registry().get(ui.connection_id).expect("session");
    assert!(
        connection
            .lock()
            .validate_slot_ownership("showcase-reopen", "main", "content")
            .is_ok(),
        "PanelShell was rejected by session validation"
    );

    ui.increment(&mut store, &instance);
    ui.increment(&mut store, &instance);
    assert_eq!(
        connection
            .lock()
            .get_panel("showcase-reopen", "main")
            .unwrap()
            .state_revision,
        2
    );

    assert!(registry().close_panel(ui.connection_id, "showcase-reopen", "main", first_epoch));
    ui.drain();
    store.data_mut().call_provenance = AddonCallProvenance::addon();
    let on_tick = instance
        .get_typed_func::<i64, i32>(&mut store, "on_tick")
        .expect("on_tick export");
    assert_eq!(on_tick.call(&mut store, 0).expect("on_tick call"), 0);
    assert!(ui.drain().is_empty(), "a closed panel receives nothing");

    ui.open(&mut store, &instance);
    assert_ne!(ui.epoch, first_epoch);

    // on_panel_open re-sends the PanelShell with the new epoch; it seeds the
    // counter at 0 again, which is what restarts it with the panel session.
    match &ui.last() {
        UiPayload::PanelShell(shell) => {
            assert_eq!(shell.panel_epoch, ui.epoch);
            assert_eq!(counter_seed(shell), Some(CborValue::U64(0)));
        }
        other => panic!(
            "expected PanelShell after reopen, got tag {:?}",
            other.tag()
        ),
    }

    ui.increment(&mut store, &instance);
    match &ui.last() {
        UiPayload::StatePatch(patch) => {
            assert_eq!(patch.panel_epoch, ui.epoch);
            assert_eq!(patch.base_revision, 0);
            assert_eq!(patch.new_revision, 1);
            assert_eq!(patch.ops[0].op, PatchOpKind::Increment { delta: 1 });
        }
        other => panic!("expected StatePatch, got tag {:?}", other.tag()),
    }
}

/// Every tab of the showcase is a template of the shell, switched in the
/// browser through `__ui.tab`: the shell carries one canonical, valid template
/// per tab, and the strip sends nothing to the addon, so one browser tab's
/// choice can never repaint another's.
#[test]
fn catalog_tabs_are_canonical_shell_templates() {
    let db = create_test_db();
    let (mut store, instance) = create_instance(db, "showcase-catalog", None);
    let mut ui = UiConnection::new(9_108, "showcase-catalog");
    ui.open(&mut store, &instance);

    let shell = match ui.last() {
        UiPayload::PanelShell(shell) => shell,
        other => panic!("expected PanelShell, got tag {:?}", other.tag()),
    };
    validate_shell(&shell).expect("the shell passes Core's validation");

    let strip = Stack::try_from_component(&shell.layout)
        .expect("Stack layout")
        .children
        .into_iter()
        .find(|c| c.id == "nav-tabs")
        .expect("tab strip");
    assert!(strip.handlers.is_none(), "switching a tab calls no backend");
    let tabs = Tabs::try_from_component(&strip).expect("Tabs component");
    assert_eq!(
        tabs.active_id,
        BindRef::Bound(StatePath::new(vec![
            PathSegment::Key("__ui".into()),
            PathSegment::Key("tab".into()),
        ]))
    );

    let ids: Vec<&str> = tabs.items.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "live",
            "molecules",
            "layout",
            "data",
            "form",
            "action",
            "feedback",
            "specialized",
            "storage",
        ]
    );
    for item in &tabs.items {
        let template_id = item
            .content_template_id
            .as_deref()
            .unwrap_or_else(|| panic!("tab '{}' has no template", item.id));
        let template = shell
            .templates
            .iter()
            .find(|t| t.id == template_id)
            .unwrap_or_else(|| panic!("tab '{}': template not declared", item.id));
        validate_tree(&template.root, TreeScope::Template)
            .unwrap_or_else(|e| panic!("tab '{}': {e}", item.id));
        let bytes = minicbor::to_vec(&template.root).unwrap();
        validate_canonical(&bytes)
            .unwrap_or_else(|e| panic!("tab '{}': not canonical: {e:?}", item.id));
    }

    // "Refresh" names the tab the browser shows and repaints nothing.
    ui.stamp(&mut store, UiCallKind::Action);
    call_tool(
        &mut store,
        &instance,
        "ui.main.refresh",
        serde_json::json!({ "__ui.tab": "data", "__panel_epoch": ui.epoch }),
    );
    assert!(ui.drain().is_empty());
}
