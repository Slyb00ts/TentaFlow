// =============================================================================
// File: lib.rs - browser checks of an addon client module (SPEC §4.2-§4.3)
// Purpose: loaded only for a panel whose shell carries a client module.
// `ClientPanel` keeps the panel's declared-actions mirror (fed with every
// server message of the epoch in msg_id order, the same walk Core extends
// its own set with) and checks what the module hands the page before
// anything applies: `render` payloads, `run_local` handlers and
// `state_write` ops (K11). The free functions encode what the host hands
// the module (`ClientInit`, `ClientEvent`, `ClientWake`, state values,
// collection results) and strictly decode the paths and arguments it sends.
// Example:
//   const panel = new ClientPanel('notes', 'main', 7n, ['show_ctx'], [3]);
//   panel.absorb(envelopeBytes);
//   const what = panel.checkRender(payloadBytes); // { kind, slotId }
// =============================================================================

mod js_value;
pub mod k11;

use std::collections::BTreeSet;

use js_sys::{Array, Object, Reflect};
use minicbor::Decoder;
use tentaflow_sdk_spec::protocol::canonical::validate_canonical;
use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::bind::{PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::client_abi::{
    ClientEvent, ClientInit, ClientWake, ClientWakeKind, ServerOutcome, ServerReplyBody,
};
use tentaflow_sdk_spec::protocol::ui::client_module::{
    decode_exact, ClientCollectionResult, ClientItemFields,
};
use tentaflow_sdk_spec::protocol::ui::command::Command;
use tentaflow_sdk_spec::protocol::ui::error_code::ErrorCode;
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, Handler, LocalAction};
use tentaflow_sdk_spec::protocol::ui::panel::PanelShell;
use tentaflow_sdk_spec::protocol::ui::patch::PatchOp;
use tentaflow_sdk_spec::protocol::ui::slot::SlotOwner;
use tentaflow_sdk_spec::protocol::ui::slot_msg::{SlotClear, SlotContent, SlotHide, SlotShow};
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiTag;
use tentaflow_sdk_spec::protocol::ui::walk::{
    validate_tree, walk_component, walk_handler, walk_shell, PathUse, Site, SiteField, TreeScope,
    TreeVisitor, WalkContext,
};
use wasm_bindgen::prelude::*;

use k11::{is_local, ClientTreeCheck};

// Every walk of this crate goes through `&mut dyn TreeVisitor`: the walker
// is generic over its visitor, and one instance per visitor type would link
// the whole walker three more times.

/// Key of the payload in an `Envelope` map.
const ENVELOPE_PAYLOAD_KEY: u8 = 10;

fn err(e: impl core::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

fn set(obj: &Object, key: &str, value: JsValue) {
    // Writing a fresh plain object cannot fail.
    let _ = Reflect::set(obj, &JsValue::from_str(key), &value);
}

/// Backend actions a tree declares, as Core's `ActionCollector` collects
/// them: every Backend / Both handler and every `*action_id` field.
struct ActionIds<'a>(&'a mut BTreeSet<String>);

impl TreeVisitor for ActionIds<'_> {
    fn handler(&mut self, h: &Handler, _: &Site<'_>, _: bool, _: &WalkContext) {
        if let Handler::Backend { action_id, .. } | Handler::Both { action_id, .. } = h {
            self.0.insert(action_id.clone());
        }
    }

    fn declared_action(&mut self, id: &str, _: ActionLane, _: &Site<'_>, _: &WalkContext) {
        if !id.is_empty() {
            self.0.insert(id.to_owned());
        }
    }
}

/// What `run_local` may run: a Local handler whose actions are all in the
/// module's local capabilities, or a Backend handler of a declared action
/// without optimistic ops - nested ones included. Both and Client never.
struct RunLocalCheck<'a> {
    k11: ClientTreeCheck<'a>,
    caps: &'a BTreeSet<u16>,
}

impl TreeVisitor for RunLocalCheck<'_> {
    fn handler(&mut self, h: &Handler, site: &Site<'_>, nested: bool, ctx: &WalkContext) {
        let refusal = match h {
            Handler::Both { .. } => Some("run_local refuses a Both handler"),
            Handler::Client { .. } => Some("run_local refuses a Client handler"),
            Handler::Backend {
                optimistic: Some(_),
                ..
            } => Some("run_local refuses optimistic ops"),
            Handler::Backend { .. } | Handler::Local(_) => None,
        };
        if let (Some(reason), None) = (refusal, &self.k11.error) {
            self.k11.error = Some(reason.to_owned());
        }
        self.k11.handler(h, site, nested, ctx);
    }

    fn local_action(&mut self, a: &LocalAction, _: &Site<'_>, _: &WalkContext) {
        if !self.caps.contains(&a.discriminant()) && self.k11.error.is_none() {
            self.k11.error = Some(format!(
                "local action {} is not among the module's local capabilities",
                a.discriminant()
            ));
        }
    }

    fn state_path(&mut self, path: &StatePath, usage: PathUse, site: &Site<'_>, ctx: &WalkContext) {
        self.k11.state_path(path, usage, site, ctx);
    }

    fn declared_action(&mut self, id: &str, lane: ActionLane, site: &Site<'_>, ctx: &WalkContext) {
        self.k11.declared_action(id, lane, site, ctx);
    }
}

/// One panel epoch with a client module: its declared-actions mirror and the
/// facts every check of the module's output needs.
#[wasm_bindgen]
pub struct ClientPanel {
    addon_id: String,
    panel_id: String,
    epoch: u64,
    client_fns: BTreeSet<String>,
    local_caps: BTreeSet<u16>,
    slots: BTreeSet<String>,
    client_slots: BTreeSet<String>,
    templates: BTreeSet<String>,
    collections: BTreeSet<String>,
    declared: BTreeSet<String>,
}

#[wasm_bindgen]
impl ClientPanel {
    /// `client_fns` and `local_caps` come from the shell's `ClientModuleRef`.
    #[wasm_bindgen(constructor)]
    pub fn new(
        addon_id: String,
        panel_id: String,
        epoch: u64,
        client_fns: Vec<String>,
        local_caps: Vec<u16>,
    ) -> ClientPanel {
        ClientPanel {
            addon_id,
            panel_id,
            epoch,
            client_fns: client_fns.into_iter().collect(),
            local_caps: local_caps.into_iter().collect(),
            slots: BTreeSet::new(),
            client_slots: BTreeSet::new(),
            templates: BTreeSet::new(),
            collections: BTreeSet::new(),
            declared: BTreeSet::new(),
        }
    }

    /// Feeds one accepted `UiChannelEnvelope` of the epoch, in msg_id order
    /// and before the render freshness filter: a shell of this epoch sets
    /// the set anew, a server `SlotContent` (alone or in a Batch) extends
    /// it. Content of another panel or epoch changes nothing.
    ///
    /// Only the payloads that move the set are decoded; the rest is skipped,
    /// so the module links no decoder of a message it never reads (the
    /// codec already accepted the envelope).
    pub fn absorb(&mut self, envelope: &[u8]) -> Result<(), JsError> {
        let mut d = Decoder::new(envelope);
        let n = d
            .map()
            .map_err(err)?
            .ok_or_else(|| JsError::new("envelope: indefinite map"))?;
        for _ in 0..n {
            if d.u8().map_err(err)? == ENVELOPE_PAYLOAD_KEY {
                return self.absorb_payload(&mut d, true).map_err(err);
            }
            d.skip().map_err(err)?;
        }
        Err(JsError::new("envelope: no payload"))
    }

    /// Whether the mirror holds `action_id`.
    pub fn declares(&self, action_id: &str) -> bool {
        self.declared.contains(action_id)
    }

    /// Checks one `render` payload of the module and names what it does:
    /// `{kind: 'slot_content' | 'slot_clear' | 'slot_show' | 'slot_hide' |
    /// 'command', slotId?}`. Throws the reason of a refusal.
    #[wasm_bindgen(js_name = checkRender)]
    pub fn check_render(&self, payload: &[u8]) -> Result<JsValue, JsError> {
        // The `[tag, body]` frame is canonical as a whole; the body is then
        // decoded exactly as its own type, as `decode_exact::<UiPayload>`
        // would, without linking the decoders of the payloads refused here.
        validate_canonical(payload).map_err(err)?;
        let mut d = Decoder::new(payload);
        if d.array().map_err(err)? != Some(2) {
            return Err(JsError::new("render: a payload is [tag, body]"));
        }
        let tag = UiTag::from_u16(d.u16().map_err(err)?)
            .ok_or_else(|| JsError::new("render: unknown payload tag"))?;
        let body = &payload[d.position()..];
        let out = Object::new();
        match tag {
            UiTag::SlotContent => {
                let sc: SlotContent = decode_exact(body).map_err(err)?;
                self.require_own(&sc.addon_id, &sc.panel_id, sc.panel_epoch)?;
                if sc.state_overlay.is_some() {
                    return Err(JsError::new(
                        "render: a client fragment carries no state_overlay",
                    ));
                }
                self.check_fragment(&sc.slot_id, &sc.fragment)
                    .map_err(err)?;
                set(&out, "kind", "slot_content".into());
                set(&out, "slotId", sc.slot_id.as_str().into());
            }
            UiTag::SlotClear => {
                let c: SlotClear = decode_exact(body).map_err(err)?;
                self.require_own(&c.addon_id, &c.panel_id, c.panel_epoch)?;
                self.require_client_slot(&c.slot_id).map_err(err)?;
                set(&out, "kind", "slot_clear".into());
                set(&out, "slotId", c.slot_id.as_str().into());
            }
            UiTag::SlotShow => {
                let s: SlotShow = decode_exact(body).map_err(err)?;
                self.require_own(&s.addon_id, &s.panel_id, s.panel_epoch)?;
                self.require_slot(&s.slot_id)?;
                set(&out, "kind", "slot_show".into());
                set(&out, "slotId", s.slot_id.as_str().into());
            }
            UiTag::SlotHide => {
                let h: SlotHide = decode_exact(body).map_err(err)?;
                self.require_own(&h.addon_id, &h.panel_id, h.panel_epoch)?;
                self.require_slot(&h.slot_id)?;
                set(&out, "kind", "slot_hide".into());
                set(&out, "slotId", h.slot_id.as_str().into());
            }
            UiTag::Command => {
                let c: Command = decode_exact(body).map_err(err)?;
                self.check_command(&c)?;
                set(&out, "kind", "command".into());
            }
            _ => {
                return Err(JsError::new(
                    "render: client code may not send this payload",
                ))
            }
        }
        Ok(out.into())
    }

    /// Checks one `run_local` handler (K11): a Local handler within the
    /// local capabilities or a Backend handler of a declared action without
    /// optimistic ops; Both and Client are refused.
    #[wasm_bindgen(js_name = checkRunLocal)]
    pub fn check_run_local(&self, handler: &[u8]) -> Result<(), JsError> {
        let h: Handler = decode_exact(handler).map_err(err)?;
        h.validate().map_err(err)?;
        h.validate_paths().map_err(err)?;
        let mut check = RunLocalCheck {
            k11: ClientTreeCheck {
                declared: &self.declared,
                error: None,
            },
            caps: &self.local_caps,
        };
        let site = Site {
            component: None,
            field: SiteField::Field("run_local"),
        };
        walk_handler(&h, &site, &mut check as &mut dyn TreeVisitor);
        match check.k11.error {
            Some(reason) => Err(JsError::new(&reason)),
            None => Ok(()),
        }
    }
}

impl ClientPanel {
    /// One `[tag, body]` payload at the decoder; `batch` allows a Batch
    /// (members are never Batches themselves).
    fn absorb_payload(
        &mut self,
        d: &mut Decoder<'_>,
        batch: bool,
    ) -> Result<(), minicbor::decode::Error> {
        if d.array()? != Some(2) {
            return Err(minicbor::decode::Error::message("payload is [tag, body]"));
        }
        match UiTag::from_u16(d.u16()?) {
            Some(UiTag::PanelShell) => {
                let s: PanelShell = d.decode()?;
                if self.is_own(&s.addon_id, &s.panel_id, s.panel_epoch) {
                    self.absorb_shell(&s);
                }
            }
            Some(UiTag::SlotContent) => {
                let sc: SlotContent = d.decode()?;
                if self.is_own(&sc.addon_id, &sc.panel_id, sc.panel_epoch) {
                    let _ = walk_component(
                        &sc.fragment,
                        false,
                        &mut ActionIds(&mut self.declared) as &mut dyn TreeVisitor,
                    );
                }
            }
            Some(UiTag::Batch) if batch => {
                // `{0: atomic, 1: members}`.
                d.map()?;
                d.skip()?;
                d.skip()?;
                d.skip()?;
                let n = d
                    .array()?
                    .ok_or_else(|| minicbor::decode::Error::message("indefinite members"))?;
                for _ in 0..n {
                    self.absorb_payload(d, false)?;
                }
            }
            _ => d.skip()?,
        }
        Ok(())
    }

    pub fn absorb_shell(&mut self, s: &PanelShell) {
        self.declared.clear();
        // Core validated the shell before it sent it: a walk
        // error here cannot come from Core, and Core's own
        // collector reads the shell the same way.
        let _ = walk_shell(
            s,
            &mut ActionIds(&mut self.declared) as &mut dyn TreeVisitor,
        );
        self.slots = s.slots.iter().map(|d| d.id.clone()).collect();
        self.client_slots = s
            .slots
            .iter()
            .filter(|d| d.owner == Some(SlotOwner::Client))
            .map(|d| d.id.clone())
            .collect();
        self.templates = s.templates.iter().map(|t| t.id.clone()).collect();
        self.collections = s.collections.iter().map(|c| c.id.clone()).collect();
    }

    fn is_own(&self, addon_id: &str, panel_id: &str, epoch: u64) -> bool {
        addon_id == self.addon_id && panel_id == self.panel_id && epoch == self.epoch
    }

    fn require_own(&self, addon_id: &str, panel_id: &str, epoch: u64) -> Result<(), JsError> {
        if self.is_own(addon_id, panel_id, epoch) {
            Ok(())
        } else {
            Err(JsError::new("render: payload of another panel or epoch"))
        }
    }

    fn require_slot(&self, slot_id: &str) -> Result<(), JsError> {
        if self.slots.contains(slot_id) {
            Ok(())
        } else {
            Err(JsError::new(&format!(
                "render: slot {slot_id:?} is not declared"
            )))
        }
    }

    fn require_client_slot(&self, slot_id: &str) -> Result<(), String> {
        if self.client_slots.contains(slot_id) {
            Ok(())
        } else {
            Err(format!(
                "render: slot {slot_id:?} is not owned by the client"
            ))
        }
    }

    pub fn check_fragment(
        &self,
        slot_id: &str,
        fragment: &tentaflow_sdk_spec::Component,
    ) -> Result<(), String> {
        self.require_client_slot(slot_id)?;
        let report = validate_tree(fragment, TreeScope::Panel).map_err(|e| e.to_string())?;
        // Core refuses a fragment naming what the shell does not declare
        // (`template_not_declared`, `collection_not_declared`).
        if let Some(t) = report
            .template_refs
            .iter()
            .find(|t| !self.templates.contains(*t))
        {
            return Err(format!(
                "render: template {t:?} is not declared by the shell"
            ));
        }
        if let Some(c) = report
            .collection_refs
            .iter()
            .find(|c| !self.collections.contains(*c))
        {
            return Err(format!(
                "render: collection {c:?} is not declared by the shell"
            ));
        }
        if let Some(a) = report
            .local_actions
            .iter()
            .find(|a| !self.local_caps.contains(a))
        {
            return Err(format!(
                "render: local action {a} is not among the module's local capabilities"
            ));
        }
        if let Some(h) = report
            .client_handlers
            .iter()
            .find(|h| !self.client_fns.contains(*h))
        {
            return Err(format!(
                "render: client handler {h:?} is not exported by the module"
            ));
        }
        let mut k11 = ClientTreeCheck {
            declared: &self.declared,
            error: None,
        };
        walk_component(fragment, false, &mut k11 as &mut dyn TreeVisitor)
            .map_err(|e| e.to_string())?;
        match k11.error {
            Some(reason) => Err(format!("render: {reason}")),
            None => Ok(()),
        }
    }

    fn check_command(&self, c: &Command) -> Result<(), JsError> {
        match c {
            Command::Toast { action_id, .. } => match action_id {
                Some(id) if !self.declared.contains(id) => Err(JsError::new(&format!(
                    "render: toast action {id:?} is not declared by the panel"
                ))),
                _ => Ok(()),
            },
            Command::Focus { .. } | Command::Scroll { .. } => Ok(()),
            Command::Copy { .. } if self.local_caps.contains(&copy_capability()) => Ok(()),
            Command::Copy { .. } => Err(JsError::new("render: copy is not an approved capability")),
            _ => Err(JsError::new(
                "render: client code may not send this command",
            )),
        }
    }
}

/// The local capability `Copy` (`ui.local.copy`, admin approved) a copy
/// command needs as well.
fn copy_capability() -> u16 {
    LocalAction::Copy {
        value: String::new(),
    }
    .discriminant()
}

/// `state_write` ops (K11): decoded strictly, every path under `__ui`,
/// `__draft` or `__optimistic`.
#[wasm_bindgen(js_name = checkStateWrite)]
pub fn check_state_write(ops: &[u8]) -> Result<(), JsError> {
    let ops: Vec<PatchOp> = decode_exact(ops).map_err(err)?;
    match ops.iter().find(|op| !is_local(&op.path)) {
        Some(op) => Err(JsError::new(&format!(
            "state_write: {:?} is outside __ui, __draft and __optimistic",
            op.path.root_key().unwrap_or("")
        ))),
        None => Ok(()),
    }
}

/// Validated row selector shared by exact reads and item subscriptions.
#[wasm_bindgen(js_name = decodeItemFields)]
pub fn decode_item_fields(bytes: &[u8]) -> Result<JsValue, JsError> {
    let selection: ClientItemFields = decode_exact(bytes).map_err(err)?;
    selection.validate().map_err(err)?;
    let obj = Object::new();
    set(&obj, "collection", selection.collection.into());
    set(&obj, "id", selection.id.into());
    let fields = Array::new();
    for field in selection.fields {
        fields.push(&field.into());
    }
    set(&obj, "fields", fields.into());
    Ok(obj.into())
}

/// A `StatePath` the module sent (`state_read`, `watch`) as the page's path
/// shape: `[{kind: 'key' | 'index', value}]`.
#[wasm_bindgen(js_name = decodeStatePath)]
pub fn decode_state_path(bytes: &[u8]) -> Result<JsValue, JsError> {
    let path: StatePath = decode_exact(bytes).map_err(err)?;
    let arr = Array::new();
    for seg in &path.segments {
        let obj = Object::new();
        match seg {
            PathSegment::Key(k) => {
                set(&obj, "kind", "key".into());
                set(&obj, "value", k.as_str().into());
            }
            PathSegment::Index(i) => {
                set(&obj, "kind", "index".into());
                set(&obj, "value", (*i).into());
            }
        }
        arr.push(&obj.into());
    }
    Ok(arr.into())
}

/// The `i18n` arguments of the module: a `CborMap` as a plain object.
#[wasm_bindgen(js_name = decodeCborMap)]
pub fn decode_cbor_map(bytes: &[u8]) -> Result<JsValue, JsError> {
    let map: CborMap = decode_exact(bytes).map_err(err)?;
    let obj = Object::new();
    for (k, v) in &map.0 {
        set(&obj, k, js_value::value_to_js(v).map_err(err)?);
    }
    Ok(obj.into())
}

/// One page value as CBOR (`state_read`).
#[wasm_bindgen(js_name = encodeValue)]
pub fn encode_value(value: JsValue) -> Result<Vec<u8>, JsError> {
    let v = js_value::js_to_value(&value).map_err(err)?;
    minicbor::to_vec(&v).map_err(err)
}

/// `ClientCollectionResult` of `collection_query`.
#[wasm_bindgen(js_name = encodeCollectionResult)]
pub fn encode_collection_result(items: Array, total: u32) -> Result<Vec<u8>, JsError> {
    let items = items
        .iter()
        .map(|item| js_value::js_to_value(&item))
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    minicbor::to_vec(&ClientCollectionResult { items, total }).map_err(err)
}

/// Input of `tentaflow_client_init`.
#[wasm_bindgen(js_name = encodeClientInit)]
pub fn encode_client_init(
    addon_id: String,
    panel_id: String,
    epoch: u64,
    locale: String,
) -> Result<Vec<u8>, JsError> {
    minicbor::to_vec(&ClientInit {
        addon_id,
        panel_id,
        epoch,
        locale,
    })
    .map_err(err)
}

/// Input of `tf_cli__<name>`: the handler's static params, the event detail
/// and the `include_state` values taken when the event happened, keyed by
/// their dotted path.
#[wasm_bindgen(js_name = encodeClientEvent)]
pub fn encode_client_event(
    params: JsValue,
    detail: JsValue,
    state: JsValue,
) -> Result<Vec<u8>, JsError> {
    let event = ClientEvent {
        params: CborMap(js_value::js_to_text_map(&params).map_err(err)?),
        detail: js_value::js_to_value(&detail).map_err(err)?,
        state: CborMap(js_value::js_to_text_map(&state).map_err(err)?),
    };
    minicbor::to_vec(&event).map_err(err)
}

/// Input of `tentaflow_client_wake`. `outcome`, `result`, `error` and
/// `retryAfterMs` form the `ServerReplyBody` of a reply wake; the encoded
/// wake is decoded back strictly, so a reply whose outcome and code
/// contradict each other never reaches the module.
#[wasm_bindgen(js_name = encodeClientWake)]
#[allow(clippy::too_many_arguments)]
pub fn encode_client_wake(
    wake_id: u32,
    kind: u8,
    outcome: Option<u8>,
    result: Option<Vec<u8>>,
    error: Option<u16>,
    retry_after_ms: Option<u32>,
    watch_id: Option<u32>,
) -> Result<Vec<u8>, JsError> {
    let kind = ClientWakeKind::from_number(u16::from(kind))
        .ok_or_else(|| JsError::new("wake: unknown kind"))?;
    let reply = match outcome {
        Some(o) => Some(ServerReplyBody {
            outcome: ServerOutcome::from_number(u16::from(o))
                .ok_or_else(|| JsError::new("wake: unknown outcome"))?,
            result,
            error: match error {
                Some(code) => Some(
                    ErrorCode::from_u16(code)
                        .ok_or_else(|| JsError::new("wake: unknown error code"))?,
                ),
                None => None,
            },
            retry_after_ms,
        }),
        None => None,
    };
    let bytes = minicbor::to_vec(&ClientWake {
        wake_id,
        kind,
        reply,
        watch_id,
    })
    .map_err(err)?;
    decode_exact::<ClientWake>(&bytes).map_err(err)?;
    Ok(bytes)
}
