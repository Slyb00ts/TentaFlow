// =============================================================================
// File: addons/notes/src/ui.rs
// Purpose: shared infrastructure of the Notes workspace panel: the epoch,
//          user and locale of the call in progress, i18n helpers (BindRef
//          keys for the browser, resolved text where the wire takes a plain
//          string), handler builders (lanes, open-in-tab sequences), the tab
//          record (locale, reservation and eviction order), the status line,
//          panel open and the
//          dispatcher of every `ui.main.<action>`. The shell and the editor
//          live in ui_workspace.rs, the context panel in ui_links.rs.
// Example: ui::open_panel(epoch, ctx.as_ref());
//          ui::handle_ui_action("new_note", &params);
// =============================================================================

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, match_ref, state_path};
use tentaflow_addon_sdk::ui_v1::{
    ActionLane, BindRef, ButtonVariant, Callout, CborMap, Command, Component, FailurePolicy,
    FlexAlign, FlexDirection, Handler, IconName, IconRef, LocalAction, PanelOpenContext, PatchOp,
    SlotContent, StateCondition, StateEntry, StatePatch, TextStyle, Tone, UiPayload,
    Value as CborValue,
};
use tentaflow_addon_sdk::{state_get, state_set, StateTier};

use crate::db;
use crate::errors::NotesError;
pub(crate) use crate::widgets::*;

pub const ADDON_ID: &str = "notes";
pub const PANEL_ID: &str = "main";

// =============================================================================
// `__ui` paths (written only by the browser; the addon reads them through
// `include_state`) and the shared slots.
// =============================================================================

/// A note opened by "Nowa notatka" under the pre-issued draft id: it may
/// have no row yet.
pub(crate) const TAB_DRAFT: &str = "draft";
pub(crate) const TAB_GRAPH: &str = "graph";
pub(crate) const SLOT_STATUS: &str = "ws-status";
/// The status line's slot is shown while this is true.
pub(crate) const SP_STATUS_ON: &str = "status.on";

/// Widest panel laid out as a phone.
pub(crate) const PHONE_MAX_PX: u16 = 720;

/// State path of the next draft id: "Nowa notatka" opens a tab under it and
/// the first save creates the note with exactly this id.
pub(crate) const SP_NEW_ID: &str = "ws.new_id";

// =============================================================================
// Module state - the epoch, user and locale of the call in progress. One
// pooled instance serves every tab of a user, so none of them may outlive the
// call that set it: each call adopts its own before doing anything.
// =============================================================================

static mut CALL_EPOCH: u64 = 0;
static mut SESSION_USER_ID: Option<String> = None;
static mut CALL_LOCALE: Option<String> = None;

/// Panel epoch of the call in progress (see [`set_call_epoch`]).
pub(crate) fn panel_epoch() -> u64 {
    unsafe { CALL_EPOCH }
}

/// Sets the panel epoch of the call in progress: the epoch `on_panel_open`
/// received or the host-validated `__panel_epoch` of a UI action. The locale
/// of the previous call is dropped with it; [`locale`] reads this tab's.
pub fn set_call_epoch(epoch: u64) {
    unsafe {
        CALL_EPOCH = epoch;
        CALL_LOCALE = None;
    }
}

pub fn set_session_user(user_id: Option<&str>) {
    unsafe {
        SESSION_USER_ID = user_id.filter(|u| !u.is_empty()).map(str::to_string);
    }
}

pub(crate) fn session_user() -> String {
    unsafe {
        #[allow(static_mut_refs)]
        SESSION_USER_ID
            .clone()
            .unwrap_or_else(|| "anon".to_string())
    }
}

pub(crate) fn set_call_locale(locale: &str) {
    unsafe {
        CALL_LOCALE = Some(locale.to_string());
    }
}

/// Locale of the tab the call serves: set at the entry of every call (panel
/// open from its context, an action from the tab record), English before.
pub(crate) fn locale() -> String {
    #[allow(static_mut_refs)]
    unsafe { CALL_LOCALE.clone() }.unwrap_or_else(|| FALLBACK_LOCALE.to_string())
}

// =============================================================================
// i18n. Most texts go to the browser as `BindRef::I18n` keys (Core fills the
// table per client). A few wire fields take a plain string (Confirm title and
// message, IconButton aria_label, a dialog title written to state); those are
// resolved here from the same embedded tables.
// =============================================================================

const TABLES: [(&str, &str); 5] = [
    ("pl", include_str!("../i18n/pl.json")),
    ("en", include_str!("../i18n/en.json")),
    ("de", include_str!("../i18n/de.json")),
    ("es", include_str!("../i18n/es.json")),
    ("fr", include_str!("../i18n/fr.json")),
];
pub(crate) const FALLBACK_LOCALE: &str = "en";

type Table = HashMap<String, String>;

fn tables() -> &'static HashMap<&'static str, Table> {
    static PARSED: OnceLock<HashMap<&'static str, Table>> = OnceLock::new();
    PARSED.get_or_init(|| {
        TABLES
            .iter()
            .map(|(locale, raw)| (*locale, serde_json::from_str(raw).unwrap_or_default()))
            .collect()
    })
}

/// Text of `key` in `locale` (base language of a regional tag), falling back
/// to English and then to the key itself.
pub(crate) fn tr_in(locale: &str, key: &str) -> String {
    let base = locale.split(['-', '_']).next().unwrap_or(locale);
    let all = tables();
    all.get(base)
        .and_then(|t| t.get(key))
        .or_else(|| all.get(FALLBACK_LOCALE).and_then(|t| t.get(key)))
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

/// Text of `key` in the tab's locale.
pub(crate) fn tr(key: &str) -> String {
    tr_in(&locale(), key)
}

/// [`tr`] with `{name}` placeholders and `{name|one|few|many}` plural forms
/// filled, by the same CLDR order the browser uses.
pub(crate) fn tr_with(key: &str, args: &[(&str, &str)]) -> String {
    let locale = locale();
    fill_args(&locale, &tr_in(&locale, key), args)
}

/// CLDR plural category index of `n`: Polish one/few/many, French counts 0
/// as one, the other languages one/other.
fn plural_index(locale: &str, n: u64) -> usize {
    match locale.split(['-', '_']).next().unwrap_or(locale) {
        "pl" if n == 1 => 0,
        "pl" if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) => 1,
        "pl" => 2,
        "fr" if n <= 1 => 0,
        _ if n == 1 => 0,
        _ => 1,
    }
}

fn fill_args(locale: &str, text: &str, args: &[(&str, &str)]) -> String {
    let mut out = text.to_string();
    for (name, value) in args {
        let open = format!("{{{name}|");
        while let Some(start) = out.find(&open) {
            let Some(len) = out[start..].find('}') else {
                break;
            };
            let forms: Vec<&str> = out[start + open.len()..start + len].split('|').collect();
            let index = value
                .parse::<u64>()
                .map(|n| plural_index(locale, n))
                .unwrap_or(forms.len().saturating_sub(1));
            let form = forms
                .get(index.min(forms.len().saturating_sub(1)))
                .copied()
                .unwrap_or_default()
                .to_string();
            out.replace_range(start..start + len + 1, &form);
        }
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

// =============================================================================
// Errors. The panel shows a data-layer error by its i18n key only; the
// technical detail of an internal failure goes to the log here, where the
// error is reported (never the note text: errors carry none).
// =============================================================================

/// Logs what an internal error carries; a refusal logs nothing.
pub(crate) fn log_error(e: &NotesError) {
    if let Some(detail) = e.log_detail() {
        tentaflow_addon_sdk::log::warn(&format!("notes: {detail}"));
    }
}

/// Browser text of a data-layer error.
pub(crate) fn error_text(e: &NotesError) -> BindRef {
    t(e.key())
}

// =============================================================================
// Action lanes. Core runs the actions of one panel one after another; a
// `Latest` action additionally replaces its own earlier, still
// unfinished call from the same tab. Only reads whose newer call makes the
// older one pointless may supersede. Every write stays `Serial`, so no edit
// is dropped for a newer click.
// =============================================================================

pub(crate) fn action_lane(action_id: &str) -> ActionLane {
    match action_id {
        "palette_fts" | "graph_refresh" => ActionLane::Latest,
        _ => ActionLane::Serial,
    }
}

/// Backend handler on the action's lane with static params and `__ui` paths
/// the browser adds at send time.
pub(crate) fn backend_handler(
    action_id: &str,
    params: Vec<(&str, CborValue)>,
    include: &[&str],
) -> Handler {
    Handler::Backend {
        action_id: action_id.into(),
        params: CborMap(
            params
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        ),
        optimistic: None,
        on_failure: FailurePolicy::Toast,
        lane: action_lane(action_id),
        include_state: include.iter().map(|p| state_path(p)).collect(),
    }
}

/// Visibility of the pane of tab kind `kind`: the active tab's id decides.
/// The note pane is the one shown with no special tab active (no tab at
/// all included), so the editor's empty state stays in view.
pub(crate) fn pane_visible(kind: &str) -> BindRef {
    let case = |tab: &str| (CborValue::Text(tab.into()), lit_bool(tab == kind));
    match_ref(
        bound(UI_ACTIVE_TAB),
        vec![case(TAB_SEARCH), case(TAB_GRAPH)],
        lit_bool(kind == TAB_NOTE),
    )
}

pub(crate) fn lit_bool(b: bool) -> BindRef {
    ui::lit_value(CborValue::Bool(b))
}

/// Below the phone width the box shows only in the zone flagged `key`.
pub(crate) fn in_zone(key: &str) -> Vec<ui::ResponsiveRule> {
    let mut rule = ui::ResponsiveRule::at(ui::ContainerWidth::Px(PHONE_MAX_PX));
    rule.hidden_unless = Some(state_path(&format!("{UI_PH}.{key}")));
    vec![rule]
}

/// The box shows on wider panels only.
pub(crate) fn desktop_only() -> Vec<ui::ResponsiveRule> {
    let mut rule = ui::ResponsiveRule::at(ui::ContainerWidth::Px(PHONE_MAX_PX));
    rule.hidden = Some(true);
    vec![rule]
}

/// The box shows on a phone only: hidden at every width, shown again below
/// the phone width (the narrower rule wins).
pub(crate) fn phone_only() -> Vec<ui::ResponsiveRule> {
    let mut everywhere = ui::ResponsiveRule::at(ui::ContainerWidth::Px(u16::MAX));
    everywhere.hidden = Some(true);
    let mut phone = ui::ResponsiveRule::at(ui::ContainerWidth::Px(PHONE_MAX_PX));
    phone.hidden = Some(false);
    vec![everywhere, phone]
}

/// `children` in a row box that follows `responsive`.
pub(crate) fn responsive_row(
    id: &str,
    children: Vec<Component>,
    responsive: Vec<ui::ResponsiveRule>,
) -> Component {
    ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: None,
        direction: Some(FlexDirection::Row),
        gap: Some(ui::Spacing::Xs),
        align: Some(FlexAlign::Center),
        justify: None,
        responsive: Some(responsive),
        collapse_priority: None,
    }
    .into_component(id)
    .expect("Box encode")
}

/// Opens the note whose id `value` resolves to in a tab (or activates its
/// tab) and loads it; a phone switches to the editor.
pub(crate) fn open_note_handler(value: BindRef) -> Handler {
    let mut steps = open_note_steps(value);
    steps.push(local(LocalAction::Conditional {
        when: StateCondition::NotEqualsPath {
            path: state_path(UI_ACTIVE_TAB),
            other: state_path(UI_CTX_READY),
        },
        then: Box::new(client_handler(crate::rpc::SHOW_CTX, &[])),
        else_branch: Some(Box::new(local(LocalAction::Noop))),
    }));
    sequence(steps)
}

/// A click in the note list (NOTATKI_PLAN: "kliknięcie na liście otwiera w
/// bieżącej karcie"): the note whose id `value` resolves to takes the place
/// of the active note tab, or is only activated when it is open already.
/// The search and the graph keep their tabs; the note opens beside them.
pub(crate) fn open_note_here_handler() -> Handler {
    let value = bound(UI_LIST_SELECTED);
    let is = |tab: &str| StateCondition::Equals {
        path: state_path(UI_ACTIVE_TAB),
        value: CborValue::Text(tab.into()),
    };
    let replace = local(LocalAction::ListReplace {
        path: state_path(UI_TABS),
        old: tab_element(bound(UI_ACTIVE_TAB), TAB_NOTE),
        value: tab_element(value.clone(), TAB_NOTE),
        max_len: MAX_TABS,
        select_path: Some(state_path(UI_ACTIVE_TAB)),
    });
    let open = sequence(vec![
        local(LocalAction::Conditional {
            when: is(TAB_SEARCH),
            then: Box::new(add_tab(value.clone(), TAB_NOTE)),
            else_branch: Some(Box::new(local(LocalAction::Conditional {
                when: is(TAB_GRAPH),
                then: Box::new(add_tab(value.clone(), TAB_NOTE)),
                else_branch: Some(Box::new(local(LocalAction::Conditional {
                    when: StateCondition::IsTruthy {
                        path: state_path(crate::split::workspace::WAITING),
                    },
                    then: Box::new(add_tab(value, TAB_NOTE)),
                    else_branch: Some(Box::new(replace)),
                }))),
            }))),
        }),
        follow_active(),
        zone(PhoneZone::Editor),
        client_handler(crate::rpc::SHOW_CTX, &[]),
    ]);
    // Re-fetching the same document can replace a draft's live controls
    // while the user is already interacting with the saved note's menu.
    local(LocalAction::Conditional {
        when: StateCondition::EqualsPath {
            path: state_path(UI_LIST_SELECTED),
            other: state_path(UI_ACTIVE_TAB),
        },
        then: Box::new(zone(PhoneZone::Editor)),
        else_branch: Some(Box::new(open)),
    })
}

/// [`open_note_handler`] for a note id known when rendering.
pub(crate) fn open_note_literal(note_id: &str) -> Handler {
    open_note_handler(lit(note_id))
}

// =============================================================================
// Component helpers
// =============================================================================

/// A standalone icon (a row mark, a card's or heading's glyph); with
/// `label` it is announced, without it it is decorative.
pub(crate) fn glyph(
    id: &str,
    name: IconName,
    size: ui::IconSize,
    tone: Option<ui::Tone>,
    label: Option<BindRef>,
) -> Component {
    ui::Icon {
        glyph: IconRef::Named {
            name,
            size: Some(size),
            tone,
        },
        label,
    }
    .into_component(id)
    .expect("Icon encode")
}

/// A side column (N01): a flat surface filling the height. The columns meet
/// at the 1 px line of their Split, so the column draws no frame of its own.
pub(crate) fn panel_style() -> ui::BoxStyle {
    ui::BoxStyle {
        background: Some(ui::BackgroundToken::Surface),
        height: Some(ui::DimensionToken::Full),
        ..Default::default()
    }
}

/// Scope badge of a note as the reader sees it.
pub(crate) fn scope_badge(id: &str, is_owner: bool, scope: &str, group: Option<&str>) -> Component {
    let (label, tone, icon_name) = match (is_owner, scope) {
        (_, "org") => (t("notes.scope.org"), Tone::Info, IconName::Users),
        (_, "group") => (
            t_with(
                "notes.scope.group",
                vec![("name", lit(group.unwrap_or("")))],
            ),
            Tone::Info,
            IconName::Users,
        ),
        (true, "user") => (t("notes.scope.shared"), Tone::Primary, IconName::Share),
        (false, _) => (
            t("notes.scope.shared_with_me"),
            Tone::Primary,
            IconName::Share,
        ),
        _ => (t("notes.scope.private"), Tone::Neutral, IconName::Lock),
    };
    ui::Badge {
        variant: ui::BadgeVariant::Soft,
        tone,
        label,
        icon: Some(icon(icon_name)),
        count: None,
        max: 0,
        pulse: false,
    }
    .into_component(id)
    .expect("Badge encode")
}

/// Compact error block of a slot that could not be filled.
pub(crate) fn error_fragment(id: &str, e: &NotesError) -> Component {
    log_error(e);
    ui::EmptyState {
        icon: icon(IconName::Warning),
        heading: t("notes.errors.title"),
        message: Some(error_text(e)),
        primary_action: None,
        secondary_action: None,
        variant: ui::EmptyStateVariant::Compact,
    }
    .into_component(id)
    .expect("EmptyState encode")
}

// =============================================================================
// Sending
// =============================================================================

thread_local! {
    /// Messages held for one frame (see [`one_message`]); `None` outside one.
    static FRAME: RefCell<Option<Vec<UiPayload>>> = const { RefCell::new(None) };
}

/// Starts an exported call with no frame. Core pools an instance again after
/// a trap it did not cause (panic, fuel, OOM), and with panic=abort no guard
/// runs: a frame the trapped call left open would swallow every later message
/// of the instance and send them, under a dead epoch, in one batch Core then
/// refuses whole.
pub(crate) fn begin_call() {
    FRAME.with(|frame| frame.borrow_mut().take());
}

/// Sends one UI message, or holds it for the frame in progress. A refusal
/// (panel closed meanwhile, call superseded) leaves nothing to repaint, so
/// it is dropped.
pub(crate) fn send(payload: UiPayload) {
    let held = FRAME.with(|frame| match frame.borrow_mut().as_mut() {
        Some(messages) => {
            messages.push(payload);
            None
        }
        None => Some(payload),
    });
    if let Some(payload) = held {
        emit(&payload);
    }
}

/// Keep the action's state, slots and commands in one browser commit.
pub(crate) fn one_message<T>(f: impl FnOnce() -> T) -> T {
    let outer = FRAME.with(|frame| {
        let mut frame = frame.borrow_mut();
        let outer = frame.is_some();
        if !outer {
            *frame = Some(Vec::new());
        }
        outer
    });
    let out = f();
    if !outer {
        deliver(
            FRAME
                .with(|frame| frame.borrow_mut().take())
                .unwrap_or_default(),
        );
    }
    out
}

/// Sends `messages` in as few messages as fit: one commit for all but a
/// folder tree or collection too big to travel with the rest. Core refuses a
/// message over the size limit whole, so one batch of everything would lose
/// the small parts with the big one.
fn deliver(messages: Vec<UiPayload>) {
    let mut frame: Vec<UiPayload> = Vec::new();
    let mut bytes = 0;
    for message in messages {
        let size = encoded_len(&message);
        if !frame.is_empty()
            && (bytes + size > ui::COLLECTION_CHUNK_TARGET_BYTES
                || frame.len() == ui::BATCH_MAX_MEMBERS)
        {
            emit_frame(std::mem::take(&mut frame));
            bytes = 0;
        }
        bytes += size;
        frame.push(message);
    }
    emit_frame(frame);
}

/// Bytes of a UI type on the wire. These types write themselves and carry no
/// `CborLen`, so the length is counted without keeping the bytes.
pub(crate) fn encoded_len<T: minicbor::Encode<()>>(value: &T) -> usize {
    struct Count(usize);
    impl minicbor::encode::Write for Count {
        type Error = core::convert::Infallible;
        fn write_all(&mut self, buf: &[u8]) -> Result<(), Self::Error> {
            self.0 += buf.len();
            Ok(())
        }
    }
    let mut count = Count(0);
    minicbor::encode(value, &mut count).map_or(usize::MAX, |()| count.0)
}

fn emit_frame(messages: Vec<UiPayload>) {
    match messages.as_slice() {
        [] => (),
        [only] => emit(only),
        _ => {
            let members = messages
                .into_iter()
                .map(|body| ui::BatchMember {
                    tag: body.tag(),
                    body,
                })
                .collect();
            emit(&UiPayload::Batch(ui::Batch {
                atomic: true,
                members,
            }));
        }
    }
}

#[cfg(not(test))]
fn emit(payload: &UiPayload) {
    let _ = ui::render(payload);
}

#[cfg(test)]
thread_local! {
    /// What a native test call sent (the host import links only on wasm).
    pub(crate) static SENT: RefCell<Vec<UiPayload>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn emit(payload: &UiPayload) {
    SENT.with(|sent| sent.borrow_mut().push(payload.clone()));
}

/// Sends a StatePatch under the call's epoch; Core assigns its revisions.
pub(crate) fn send_state_patch(ops: Vec<PatchOp>) {
    if ops.is_empty() {
        return;
    }
    send(UiPayload::StatePatch(StatePatch {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: panel_epoch(),
        base_revision: 0,
        new_revision: 0,
        ops,
    }));
}

pub(crate) fn send_slot(slot_id: &str, fragment: Component, overlay: Option<Vec<StateEntry>>) {
    send(UiPayload::SlotContent(SlotContent {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: panel_epoch(),
        slot_id: slot_id.into(),
        fragment,
        state_overlay: overlay,
    }));
}

pub(crate) fn send_command(command: Command) {
    send(UiPayload::Command(command));
}

pub(crate) fn entry(path: &str, value: CborValue) -> StateEntry {
    StateEntry {
        path: state_path(path),
        value,
    }
}

// =============================================================================
// Status line (slot under the tab bar). The browser's failure toast shows
// only an error code, so every message meant for the user is written here.
// =============================================================================

fn status_fragment(tone: Tone, text: BindRef, action: Option<Component>) -> Component {
    let message = tested(
        text_c("ws-status-text", text, TextStyle::Caption, None),
        "ws-status-text",
    );
    let close = button(
        "ws-status-close",
        t("notes.workspace.status_close"),
        ButtonVariant::Ghost,
        Tone::Neutral,
        Some(IconName::X),
        backend_handler("status_clear", Vec::new(), &[]),
    );
    tested(
        Callout {
            tone,
            icon: Some(icon(if tone == Tone::Critical {
                IconName::Warning
            } else {
                IconName::Info
            })),
            title: None,
            content: vec![row(
                "ws-status-row",
                std::iter::once(message)
                    .chain(action)
                    .chain(std::iter::once(close))
                    .collect(),
            )],
        }
        .into_component("ws-status-callout")
        .expect("Callout encode"),
        "ws-status",
    )
}

/// Shows a data-layer error in the status line.
pub(crate) fn show_error(e: &NotesError) {
    log_error(e);
    show_error_text(error_text(e));
}

/// The status line takes room only while it says something: its slot is
/// shown by the flag the message itself raises and hidden when cleared.
fn show_status(fragment: Component) {
    send_slot(
        SLOT_STATUS,
        fragment,
        Some(vec![entry(SP_STATUS_ON, CborValue::Bool(true))]),
    );
}

/// Shows an error text in the status line.
pub(crate) fn show_error_text(text: BindRef) {
    show_status(status_fragment(Tone::Critical, text, None));
}

/// Shows an information text in the status line.
pub(crate) fn show_info(text: BindRef) {
    show_status(status_fragment(Tone::Info, text, None));
}

/// Shows an information text with one action button in the status line.
pub(crate) fn show_info_with_action(text: BindRef, action: Component) {
    show_status(status_fragment(Tone::Info, text, Some(action)));
}

/// Hides the status line.
pub(crate) fn clear_status() {
    send_state_patch(vec![set_op(SP_STATUS_ON, CborValue::Bool(false))]);
}

/// Reply of an action refused for a reason the panel names by key.
pub(crate) fn fail_key(key: &str) -> JsonValue {
    show_error_text(t(key));
    json!({"ok": false, "error": key})
}

/// Reply of a failed action: the error's key reaches the status line and
/// the ack; an internal failure's detail only the log.
pub(crate) fn fail(e: &NotesError) -> JsonValue {
    show_error(e);
    json!({"ok": false, "error": e.key()})
}

// =============================================================================
// Tab record (host KV, Ephemeral): what one open tab needs that Core cannot
// carry back in an action. Only ids and the eviction order are kept here,
// never a connection's room handles.
// =============================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct TabRecord {
    pub locale: String,
    pub new_id: String,
    pub entries: Vec<(String, bool)>,
}

fn tab_key(epoch: u64) -> String {
    format!("tab:{}:{}", session_user(), epoch)
}

pub(crate) fn load_tab() -> Result<Option<TabRecord>, NotesError> {
    state_get(&tab_key(panel_epoch()))
        .map_err(|e| NotesError::internal("tab read", format!("{e:?}")))?
        .map(|b| serde_json::from_slice(&b).map_err(|e| NotesError::internal("tab record", e)))
        .transpose()
}

pub(crate) fn store_tab(r: &TabRecord) -> Result<(), NotesError> {
    let bytes = serde_json::to_vec(r).map_err(|e| NotesError::internal("tab record", e))?;
    state_set(&tab_key(panel_epoch()), &bytes, StateTier::Ephemeral)
        .map_err(|e| NotesError::internal("tab write", format!("{e:?}")))
}

// =============================================================================
// Params
// =============================================================================

pub(crate) fn param_str<'a>(params: &'a JsonValue, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

/// Note id of the active tab (`__ui.active_tab` from `include_state`).
pub(crate) fn active_tab(params: &JsonValue) -> Option<&str> {
    param_str(params, UI_ACTIVE_TAB)
}

// =============================================================================
// Panel open and dispatch
// =============================================================================

/// Renders the panel for a tab that opened it: shell, the `notes` collection
/// from the tab's cursor, the folder tree and the empty slots.
pub fn open_panel(epoch: u64, open_ctx: Option<&PanelOpenContext>) {
    set_call_epoch(epoch);
    let locale = open_ctx
        .map(|c| c.locale.clone())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| FALLBACK_LOCALE.to_string());
    set_call_locale(&locale);

    let ctx = match db::resolve_user_ctx(&session_user()) {
        Ok(c) => c,
        Err(e) => {
            crate::ui_workspace::send_shell("");
            show_error(&e);
            return;
        }
    };
    let reservation = crate::drafts::reserve(&ctx).and_then(|new_id| {
        let tab = TabRecord {
            locale,
            new_id,
            entries: Vec::new(),
        };
        store_tab(&tab)?;
        Ok(tab.new_id)
    });
    match reservation {
        Ok(id) => crate::ui_workspace::send_shell(&id),
        Err(e) => {
            crate::ui_workspace::send_shell("");
            show_error(&e);
        }
    }
    let cursor = |id: &str| {
        open_ctx?
            .collection_cursors
            .iter()
            .find(|cur| cur.collection_id == id)
            .map(|cur| cur.seq)
    };
    if let Err(e) = crate::feed::catch_up(&ctx, cursor(crate::widgets::COLLECTION_ID)) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    // A new shell starts with an empty tree even if a collection cursor survived.
    if let Err(e) = crate::folders::catch_up(
        &ctx.user_id,
        panel_epoch(),
        cursor(crate::widgets::FOLDERS),
        true,
    ) {
        tentaflow_addon_sdk::log::warn(&format!(
            "notes: initial folders not sent: {}",
            e.log_text()
        ));
    }
    if let Err(error) = crate::ui_knowledge::send_readiness(false) {
        log_error(&error);
    }
    restore_active_tab(open_ctx);
    if let Err(e) = crate::share_notice::receive(&ctx) {
        log_error(&e);
    }
}

/// The shell restores the document binding and the client loads its context.
fn restore_active_tab(open_ctx: Option<&PanelOpenContext>) {
    let active = open_ctx
        .and_then(|c| ui::panel_ui_value(c, UI_ACTIVE_TAB))
        .and_then(|v| match v {
            CborValue::Text(id) => Some(id.as_str()),
            _ => None,
        });
    if active == Some(TAB_GRAPH) {
        crate::ui_knowledge::action_graph_refresh(&json!({}));
    }
}

pub fn handle_ui_action(action_id: &str, params: &JsonValue) -> JsonValue {
    one_message(|| dispatch(action_id, params))
}

fn dispatch(action_id: &str, params: &JsonValue) -> JsonValue {
    let tab = load_tab();
    if let Ok(Some(record)) = &tab {
        set_call_locale(&record.locale);
    } else {
        set_call_locale(FALLBACK_LOCALE);
    }
    if action_id == "tab_close" {
        return crate::ui_workspace::action_tab_close(params, tab);
    }
    let ctx = db::resolve_user_ctx(&session_user());
    // Even a directory failure must answer each id under the request nonce.
    if action_id == "note_reissue" {
        return crate::ui_workspace::action_reissue(ctx, params, tab);
    }
    let ctx = match ctx {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    match action_id {
        "status_clear" => {
            clear_status();
            json!({"ok": true})
        }
        "new_id_refresh" => crate::ui_workspace::action_refresh(&ctx, params, tab),
        "new_note" => crate::ui_workspace::action_new_note(&ctx, params, tab),
        "open_link" => crate::ui_workspace::action_open_link(&ctx, params),
        "palette_fts" => crate::ui_workspace::action_palette_fts(&ctx, params),
        crate::ui_workspace::JOB_DONE => crate::ui_workspace::action_job_done(&ctx, params),
        "graph_setting" => crate::ui_knowledge::action_graph_setting(params),
        "graph_refresh" => crate::ui_knowledge::action_graph_refresh(params),
        other => json!({"ok": false, "error": format!("unknown action: {other}")}),
    }
}

// =============================================================================
// Tests - pure helpers (no host fns on the native target)
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Regression (review CR-001): a call trapped inside `one_message` left
    /// its frame open in a pooled instance, and the next call joined it, so
    /// it sent nothing of its own.
    #[test]
    fn a_frame_left_by_a_trapped_call_does_not_swallow_the_next() {
        let patch = |path: &str| {
            UiPayload::StatePatch(StatePatch {
                addon_id: ADDON_ID.into(),
                panel_id: PANEL_ID.into(),
                panel_epoch: 1,
                base_revision: 0,
                new_revision: 0,
                ops: vec![set_op(path, CborValue::Bool(true))],
            })
        };
        FRAME.with(|frame| *frame.borrow_mut() = Some(vec![patch("ed.stale")]));
        SENT.with(|sent| sent.borrow_mut().clear());

        begin_call();
        one_message(|| send(patch("ed.saved")));

        SENT.with(|sent| assert_eq!(*sent.borrow(), vec![patch("ed.saved")]));
        assert!(FRAME.with(|frame| frame.borrow().is_none()));
    }

    /// Core refuses a message over its size limit whole: the note an action
    /// moved must not be lost with the folder list sent beside it.
    #[test]
    fn an_action_too_big_for_one_message_keeps_its_small_parts() {
        let patch = |path: &str, value: CborValue| {
            UiPayload::StatePatch(StatePatch {
                addon_id: ADDON_ID.into(),
                panel_id: PANEL_ID.into(),
                panel_epoch: 1,
                base_revision: 0,
                new_revision: 0,
                ops: vec![set_op(path, value)],
            })
        };
        let small = || patch("ed.saved", CborValue::Bool(true));
        let big = || {
            let text = "x".repeat(ui::COLLECTION_CHUNK_TARGET_BYTES - 1024);
            patch("folders.tree", CborValue::Text(text))
        };
        SENT.with(|sent| sent.borrow_mut().clear());
        one_message(|| {
            for message in [small(), big(), big(), small()] {
                send(message);
            }
        });
        SENT.with(|sent| {
            let sent = sent.borrow();
            let sizes: Vec<usize> = sent.iter().map(encoded_len).collect();
            assert_eq!(sent.len(), 2, "{sizes:?}");
            assert!(sizes.iter().all(|s| *s < 1024 * 1024 - 16 * 1024));
        });
    }

    fn keys(locale: &str) -> BTreeSet<String> {
        let raw = TABLES.iter().find(|(l, _)| *l == locale).unwrap().1;
        let map: HashMap<String, String> = serde_json::from_str(raw).expect("valid i18n json");
        map.into_keys().collect()
    }

    #[test]
    fn every_locale_has_the_same_keys() {
        let reference = keys("pl");
        for (locale, _) in TABLES {
            assert_eq!(keys(locale), reference, "{locale} differs from pl");
        }
    }

    #[test]
    fn no_text_carries_an_em_dash() {
        for (locale, raw) in TABLES {
            assert!(!raw.contains('\u{2014}'), "{locale} holds an em dash");
        }
    }

    #[test]
    fn every_key_the_sources_name_exists() {
        let known = keys("en");
        for e in every_error() {
            assert!(known.contains(e.key()), "{} missing", e.key());
        }
        let sources = [
            include_str!("ui.rs"),
            include_str!("ui_workspace.rs"),
            include_str!("ui_links.rs"),
            include_str!("ui_knowledge.rs"),
            include_str!("ui_search.rs"),
            include_str!("ui_share.rs"),
            include_str!("share_notice.rs"),
        ];
        for src in sources {
            for call in ["t(\"", "t_with(\"", "tr(\"", "tr_with(\"", "tr_in(&l, \""] {
                for piece in src.split(call).skip(1) {
                    let key = piece.split('"').next().unwrap_or_default();
                    let looks_like_key = key.contains('.')
                        && !key.ends_with('.')
                        && key.bytes().all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || b"._".contains(&b)
                        });
                    if looks_like_key {
                        assert!(known.contains(key), "key {key} used but not in the tables");
                    }
                }
            }
        }
    }

    /// One error of every kind.
    fn every_error() -> Vec<NotesError> {
        use NotesError::*;
        vec![
            NotFound,
            EmptyNote,
            NoWrite,
            NoIdentity,
            UnknownDraft,
            TitleTooLong { max_chars: 1 },
            ContentTooLong { max_kb: 1 },
            OwnerPin,
            OwnerTrash,
            OwnerRestore,
            OwnerPurge,
            OwnerMove,
            OwnerShare,
            PurgeNotTrashed,
            IndexBuilding,
            JobStopped,
            JobQuota,
            TagInvalid,
            TagSame,
            FolderNameEmpty,
            FolderNameLong { max_chars: 1 },
            FolderMissing,
            FolderCycle,
            ShareIndex,
            ShareChanged,
            ShareProject,
            ShareOwner,
            ShareGroup,
            ShareUser,
            ShareOrgRead,
            ShareOrgSubject,
            ShareDuplicate,
            ShareAccessUnknown,
            ShareSubjectUnknown,
            NotesError::internal("x", "y"),
        ]
    }

    #[test]
    fn server_side_plurals_follow_cldr_order() {
        let pl = "{n} {n|notatka|notatki|notatek}";
        assert_eq!(fill_args("pl", pl, &[("n", "1")]), "1 notatka");
        assert_eq!(fill_args("pl", pl, &[("n", "3")]), "3 notatki");
        assert_eq!(fill_args("pl", pl, &[("n", "12")]), "12 notatek");
        assert_eq!(fill_args("pl", pl, &[("n", "22")]), "22 notatki");
        let en = "{n} {n|note|notes}";
        assert_eq!(fill_args("en", en, &[("n", "1")]), "1 note");
        assert_eq!(fill_args("en", en, &[("n", "0")]), "0 notes");
        assert_eq!(fill_args("fr", "{n|note|notes}", &[("n", "0")]), "note");
    }

    #[test]
    fn note_ids_from_the_browser_are_checked() {
        assert!(valid_note_id(&db::new_id("note").unwrap()));
        assert!(!valid_note_id("folder_1_2"));
        assert!(!valid_note_id("note_A"));
        assert!(!valid_note_id("note_1; DROP"));
        assert!(!valid_note_id(&format!("note_{}", "a".repeat(80))));
    }

    #[test]
    fn writes_are_serial_and_reads_supersede() {
        for a in [
            "new_note",
            "note_reissue",
            "new_id_refresh",
            "tab_close",
            "graph_setting",
        ] {
            assert_eq!(action_lane(a), ActionLane::Serial, "{a}");
        }
        for a in ["palette_fts", "graph_refresh"] {
            assert_eq!(action_lane(a), ActionLane::Latest, "{a}");
        }
    }

    #[test]
    fn open_note_handler_fits_the_sequence_limits() {
        let Handler::Local(LocalAction::Sequence { steps }) = open_note_literal("note_1_2") else {
            panic!("a sequence");
        };
        assert!(steps.len() <= 8);
        assert!(matches!(steps.last(),
            Some(Handler::Local(LocalAction::Conditional { then, .. }))
                if matches!(then.as_ref(), Handler::Client { .. })
        ));
        // The tab element is `{id, kind: "note"}`; the selection takes its id.
        let Handler::Local(LocalAction::ListAdd {
            value: BindRef::Record { fields },
            select_path: Some(select),
            ..
        }) = &steps[0]
        else {
            panic!("a list_add of a record");
        };
        assert_eq!(select, &state_path(UI_ACTIVE_TAB));
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id", "kind"]);
        assert_eq!(fields[1].value, lit(TAB_NOTE));
    }
}
