// =============================================================================
// File: ui_v1/mod.rs - typed UI catalog v1 client (canonical CBOR over
// the `ui_render_cbor` host function)
//
// Rust addons build panels from the typed catalog structs re-exported in
// [`components_g`] (generated - see ./scripts/gen-rust.sh), wrap them in a
// spec `UiPayload` (PanelShell / SlotContent / StatePatch / …) and send the
// canonical CBOR bytes to the host with [`render`]. Encoding goes through
// `tentaflow-sdk-spec`'s own minicbor encoders, so the wire bytes are
// identical to what the host validator and the JS sdk-runtime decode.
// =============================================================================

pub mod components_g;

pub use components_g::*;

// The client build imports only `tentaflow_client`: a browser module renders
// through `ClientCx::render`, never through these host functions.
#[cfg(not(feature = "client"))]
#[link(wasm_import_module = "tentaflow")]
extern "C" {
    /// ABI: (cbor_ptr, cbor_len) -> 0 on success, negative AbiError code
    /// otherwise. Matches `host_functions/ui.rs::ui_render_cbor`.
    fn ui_render_cbor(cbor_ptr: i32, cbor_len: i32) -> i32;

    fn ui_collection_cursor(id_ptr: i32, id_len: i32, out_ptr: i32) -> i32;

    /// ABI: (cbor_ptr, cbor_len, audience_ptr, audience_len) -> 0 on success,
    /// negative AbiError code otherwise. Matches
    /// `host_functions/ui.rs::ui_render_cbor_to_v1`.
    fn ui_render_cbor_to_v1(
        cbor_ptr: i32,
        cbor_len: i32,
        audience_ptr: i32,
        audience_len: i32,
    ) -> i32;
}

/// Last complete server collection cursor of the calling panel. It can
/// originate from PanelOpen, so it only bounds a read, never grants access.
/// A concurrent send may advance it. Overlapping deltas are safe.
#[cfg(not(feature = "client"))]
pub fn collection_cursor(id: &str) -> Result<Option<u64>, crate::AbiError> {
    let mut seq = 0u64;
    let rc = unsafe {
        ui_collection_cursor(
            id.as_ptr() as i32,
            id.len() as i32,
            &mut seq as *mut u64 as i32,
        )
    };
    match crate::AbiError::from_i32(rc) {
        crate::AbiError::Ok => Ok(Some(seq)),
        crate::AbiError::NotFound => Ok(None),
        error => Err(error),
    }
}

/// Users one [`render_to`] call may name (the host's `UI_AUDIENCE_MAX`).
pub const RENDER_AUDIENCE_MAX: usize = 256;

/// Failure of [`render`]: guest-side CBOR encoding or host-side rejection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiRenderError {
    Encode(String),
    Host(i32),
}

impl core::fmt::Display for UiRenderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Encode(e) => write!(f, "UI payload CBOR encoding failed: {e}"),
            Self::Host(rc) => write!(f, "ui_render_cbor rejected payload (rc={rc})"),
        }
    }
}

impl std::error::Error for UiRenderError {}

/// Decodes the context the host passes to the five-argument
/// `on_panel_open(panel_ptr, panel_len, epoch, ctx_ptr, ctx_len)`: the
/// canonical CBOR of [`PanelOpenContext`], with `user_id` and
/// `assigned_epoch` set by Core. Unknown keys are skipped, so a newer host
/// stays readable. `None` when the host passed none (`ctx_len == 0`, an open
/// that came from no browser) or the bytes do not decode.
///
/// `collection_cursors` holds the last `seq` the page has per collection:
/// answer with a `CollectionDelta` from there instead of a reset.
/// `ui_state` holds the `__ui` values the page kept for the panel (its
/// persisted paths, read with [`panel_ui_value`]): render the restored view
/// - the active tab's content - in this same open reply.
#[cfg(not(feature = "client"))]
pub fn panel_open_context(ctx_ptr: i32, ctx_len: i32) -> Option<PanelOpenContext> {
    if ctx_ptr <= 0 || ctx_len <= 0 {
        return None;
    }
    // SAFETY: the host wrote `ctx_len` bytes at `ctx_ptr` into a buffer it
    // allocated through this module's `alloc` and frees after the call.
    let bytes = unsafe { std::slice::from_raw_parts(ctx_ptr as *const u8, ctx_len as usize) };
    decode_panel_open_context(bytes)
}

/// [`panel_open_context`] over bytes already in hand.
pub fn decode_panel_open_context(bytes: &[u8]) -> Option<PanelOpenContext> {
    minicbor::decode(bytes).ok()
}

/// The kept value of the dotted `__ui` path (`"__ui.active_tab"`) in an open
/// context, `None` when the page sent none. Browser input: check its shape
/// like any action parameter.
pub fn panel_ui_value<'a>(ctx: &'a PanelOpenContext, dotted: &str) -> Option<&'a Value> {
    let path = state_path(dotted);
    ctx.ui_state
        .iter()
        .find(|e| e.path == path)
        .map(|e| &e.value)
}

/// Sends one UI-channel payload to the host, which validates the canonical
/// CBOR and forwards it to connected sessions. Requires the `ui` permission
/// in the addon manifest.
#[cfg(not(feature = "client"))]
pub fn render(payload: &UiPayload) -> Result<(), UiRenderError> {
    let bytes = minicbor::to_vec(payload).map_err(|e| UiRenderError::Encode(e.to_string()))?;
    let rc = unsafe { ui_render_cbor(bytes.as_ptr() as i32, bytes.len() as i32) };
    if rc == 0 {
        Ok(())
    } else {
        Err(UiRenderError::Host(rc))
    }
}

/// Sends one UI-channel payload from work that answers no browser call (a
/// tick, an event, a job with no panel connection) to the named users. The
/// host delivers it to every tab of those users that has the panel open and
/// whose user may see the addon; anyone else gets nothing. A call made on
/// behalf of a browser action or panel open must use [`render`] instead -
/// the host refuses an audience there.
#[cfg(not(feature = "client"))]
pub fn render_to(payload: &UiPayload, user_ids: &[&str]) -> Result<(), UiRenderError> {
    let audience = encode_audience(user_ids)?;
    let bytes = minicbor::to_vec(payload).map_err(|e| UiRenderError::Encode(e.to_string()))?;
    let rc = unsafe {
        ui_render_cbor_to_v1(
            bytes.as_ptr() as i32,
            bytes.len() as i32,
            audience.as_ptr() as i32,
            audience.len() as i32,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(UiRenderError::Host(rc))
    }
}

/// Canonical CBOR array of user ids, as `ui_render_cbor_to_v1` reads it.
/// Refused before the host call: an empty list, more than
/// [`RENDER_AUDIENCE_MAX`] ids, or an empty id.
pub fn encode_audience(user_ids: &[&str]) -> Result<Vec<u8>, UiRenderError> {
    if user_ids.is_empty() || user_ids.len() > RENDER_AUDIENCE_MAX {
        return Err(UiRenderError::Encode(format!(
            "audience must name 1..={RENDER_AUDIENCE_MAX} users, got {}",
            user_ids.len()
        )));
    }
    if user_ids.iter().any(|id| id.is_empty()) {
        return Err(UiRenderError::Encode(
            "audience holds an empty user id".into(),
        ));
    }
    minicbor::to_vec(user_ids).map_err(|e| UiRenderError::Encode(e.to_string()))
}

/// Sends a state patch for a panel. Revisions are the host's to assign - it
/// chains them per browser tab - so the patch carries none; the addon names
/// only the panel, its epoch and the operations.
#[cfg(not(feature = "client"))]
pub fn render_state_patch(
    addon_id: &str,
    panel_id: &str,
    panel_epoch: u64,
    ops: Vec<PatchOp>,
) -> Result<(), UiRenderError> {
    render(&UiPayload::StatePatch(StatePatch {
        addon_id: addon_id.to_owned(),
        panel_id: panel_id.to_owned(),
        panel_epoch,
        base_revision: 0,
        new_revision: 0,
        ops,
    }))
}

/// One-event handler map: backend action with no static params and the
/// default `toast` failure policy.
pub fn backend(kind: EventKind, action_id: impl Into<String>) -> HandlerMap {
    HandlerMap(vec![(
        kind,
        Handler::Backend {
            action_id: action_id.into(),
            params: CborMap::default(),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        },
    )])
}

/// One-event handler map: backend action carrying a single static
/// `{"key": <key>}` param, so one action id can serve many fields.
pub fn backend_kv(
    kind: EventKind,
    action_id: impl Into<String>,
    key: impl Into<String>,
) -> HandlerMap {
    HandlerMap(vec![(
        kind,
        Handler::Backend {
            action_id: action_id.into(),
            params: CborMap(vec![("key".to_string(), Value::Text(key.into()))]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        },
    )])
}

/// One-event handler map running a client-side [`LocalAction`].
pub fn local(kind: EventKind, action: LocalAction) -> HandlerMap {
    HandlerMap(vec![(kind, Handler::Local(action))])
}

/// Bind with `BindSpec::ClassToggle` to stack a row without moving its children.
pub const BOX_STACK_CLASS: &str = "tf-box--stack";
/// A layout-only group whose children participate directly in the parent layout.
/// Keep roles, labels and focus targets on its children.
pub const BOX_CONTENTS_CLASS: &str = "tf-box--contents";

/// Dotted key path into panel state (`"user.name"` → `[Key("user"), Key("name")]`).
/// Array indices need explicit [`PathSegment::Index`] via [`StatePath::new`].
pub fn state_path(dotted: &str) -> StatePath {
    StatePath::new(
        dotted
            .split('.')
            .filter(|s| !s.is_empty())
            .map(|s| PathSegment::Key(s.to_string()))
            .collect(),
    )
}

/// Literal text bind (the most common `BindRef` shape).
pub fn lit(text: impl Into<String>) -> BindRef {
    BindRef::Literal(Value::Text(text.into()))
}

/// Literal bind carrying an arbitrary CBOR value.
pub fn lit_value(value: Value) -> BindRef {
    BindRef::Literal(value)
}

/// State-bound bind for a dotted key path.
pub fn bound(dotted: &str) -> BindRef {
    BindRef::Bound(state_path(dotted))
}

/// Count of the collection's items matching every condition (all items for
/// an empty list); null in the browser while the collection loads.
pub fn collection_count(
    collection_id: impl Into<String>,
    conditions: Vec<QueryCondition>,
) -> BindRef {
    BindRef::CollectionCount {
        collection_id: collection_id.into(),
        conditions,
    }
}

/// Top-level `field` of the collection item whose id sits under the dotted
/// `id_path` (`"__ui.active_tab"`, or `"__item"` inside a template).
pub fn collection_field(
    collection_id: impl Into<String>,
    id_path: &str,
    field: impl Into<String>,
) -> BindRef {
    BindRef::CollectionField {
        collection_id: collection_id.into(),
        id_path: state_path(id_path),
        field: field.into(),
    }
}

/// A map built from references: `record(vec![("id", bound("__item.id")),
/// ("kind", lit("note"))])` resolves to `{id: <bound id>, kind: "note"}`.
/// 1..=16 fields with unique [a-z0-9_]{1,32} names, each a literal or a
/// bound path. A list operation compares such maps by their `id`, so it can
/// add a tab element assembled from a bound id.
pub fn record(fields: Vec<(&str, BindRef)>) -> BindRef {
    BindRef::Record {
        fields: fields
            .into_iter()
            .map(|(name, value)| RecordField {
                name: name.to_string(),
                value,
            })
            .collect(),
    }
}

/// The `then` of the first case whose value equals the value of `on`,
/// otherwise `otherwise` (an absent value equals `Value::Null`). `on` is a
/// literal, bound or collection reference; e.g. a tab label by the row's
/// kind: `match_ref(bound("__item.kind"), vec![(Value::Text("graph".into()),
/// t("notes.graph"))], collection_field("notes", "__item.id", "title"))`.
pub fn match_ref(on: BindRef, cases: Vec<(Value, BindRef)>, otherwise: BindRef) -> BindRef {
    BindRef::Match {
        on: std::boxed::Box::new(on),
        cases: cases
            .into_iter()
            .map(|(when, then)| MatchCase { when, then })
            .collect(),
        otherwise: std::boxed::Box::new(otherwise),
    }
}
