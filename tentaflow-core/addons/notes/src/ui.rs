// =============================================================================
// File: addons/notes/src/ui.rs
// Purpose: shared infrastructure of the Notes workspace panel: the epoch,
//          user and locale of the call in progress, i18n helpers (BindRef
//          keys for the browser, resolved text where the wire takes a plain
//          string), handler builders (lanes, open-in-tab sequences), the tab
//          record (locale, editor base stamps, conflict stash), the dictation
//          and graph-selection session, the status line, panel open and the
//          dispatcher of every `ui.main.<action>`. The shell and the editor
//          live in ui_workspace.rs, the context panel in ui_links.rs.
// Example: ui::open_panel(epoch, ctx.as_ref());
//          ui::handle_ui_action("save_note", &params);
// =============================================================================

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::ui_v1::{self as ui, bound, lit, match_ref, record, state_path};
use tentaflow_addon_sdk::ui_v1::{
    Accessibility, ActionLane, BindRef, Button, ButtonSize, ButtonVariant, Callout, CborMap,
    Command, Component, Density, EventKind, FailurePolicy, FlexAlign, FlexDirection, Handler,
    HandlerMap, I18nArg, IconName, IconRef, LocalAction, PanelOpenContext, PatchOp, PatchOpKind,
    SlotContent, StateEntry, StatePatch, TestId, Text, TextStyle, Tone, UiPayload,
    Value as CborValue,
    Visibility,
};
use tentaflow_addon_sdk::{state_get, state_set, AbiError, StateError, StateTier};

use crate::db;
use crate::errors::NotesError;

pub const ADDON_ID: &str = "notes";
pub const PANEL_ID: &str = "main";

// =============================================================================
// `__ui` paths (written only by the browser; the addon reads them through
// `include_state`) and the shared slots.
// =============================================================================

/// Open tabs, each `{id, kind}`: kind `note` (or `draft`, opened by "Nowa
/// notatka") under the note's id, `search` and `graph` under their own kind
/// as id (a note id starts with `note_`).
pub(crate) const UI_TABS: &str = "__ui.tabs";
/// Id of the shown tab; it also picks the pane of the main area.
pub(crate) const UI_ACTIVE_TAB: &str = "__ui.active_tab";
pub(crate) const TAB_NOTE: &str = "note";
/// A note opened by "Nowa notatka" under the pre-issued draft id: it may
/// have no row yet.
pub(crate) const TAB_DRAFT: &str = "draft";
pub(crate) const TAB_SEARCH: &str = "search";
pub(crate) const TAB_GRAPH: &str = "graph";
/// Scratch list the "set a path from a bound value" step writes through
/// (`list_add` with `select_path`): SetState only takes literals.
pub(crate) const UI_SCRATCH: &str = "__ui.scratch";

/// Open note tabs kept by the browser.
pub(crate) const MAX_TABS: u32 = 20;

pub(crate) const SLOT_STATUS: &str = "ws-status";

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

fn set_call_locale(locale: &str) {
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
const FALLBACK_LOCALE: &str = "en";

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

/// Browser-resolved text `key`.
pub(crate) fn t(key: &str) -> BindRef {
    t_with(key, Vec::new())
}

/// Browser-resolved text `key` with its `{name}` / `{name|...}` arguments.
pub(crate) fn t_with(key: &str, args: Vec<(&str, BindRef)>) -> BindRef {
    BindRef::I18n {
        key: key.into(),
        args: args
            .into_iter()
            .map(|(name, value)| I18nArg {
                name: name.into(),
                value,
            })
            .collect(),
    }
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

/// Server-resolved text of a data-layer error, for wire fields that take a
/// plain string.
pub(crate) fn error_text_plain(e: &NotesError) -> String {
    tr(e.key())
}

// =============================================================================
// Action lanes. Core runs the actions of one panel one after another; a
// `Latest` or `Stream` action additionally replaces its own earlier, still
// unfinished call from the same tab. Only reads whose newer call makes the
// older one pointless may supersede. Every write stays `Serial`, so no edit
// is dropped for a newer click.
// =============================================================================

pub(crate) fn action_lane(action_id: &str) -> ActionLane {
    match action_id {
        "open_note" | "fts_search" | "palette_fts" | "graph_refresh" | "graph_select"
        | "links_refresh" => ActionLane::Latest,
        // Every action that re-runs the semantic search binds the answer
        // stream, and Core lets only a `Stream` action bind one.
        "run_search"
        | "search_scope"
        | "search_recent_toggle"
        | "search_narrow"
        | "search_narrow_clear" => ActionLane::Stream,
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

/// One-event backend handler with no static params.
pub(crate) fn backend(kind: EventKind, action_id: &str) -> HandlerMap {
    backend_params(kind, action_id, Vec::new())
}

/// One-event backend handler with static params (the event detail is merged
/// in by the browser on top of these).
pub(crate) fn backend_params(
    kind: EventKind,
    action_id: &str,
    params: Vec<(&str, CborValue)>,
) -> HandlerMap {
    on(kind, backend_handler(action_id, params, &[]))
}

pub(crate) fn on(kind: EventKind, handler: Handler) -> HandlerMap {
    HandlerMap(vec![(kind, handler)])
}

pub(crate) fn local(action: LocalAction) -> Handler {
    Handler::Local(action)
}

pub(crate) fn set_state(path: &str, value: CborValue) -> Handler {
    local(LocalAction::SetState {
        path: state_path(path),
        value,
    })
}

pub(crate) fn delete_state(path: &str) -> Handler {
    local(LocalAction::DeleteState {
        path: state_path(path),
    })
}

pub(crate) fn sequence(steps: Vec<Handler>) -> Handler {
    local(LocalAction::Sequence { steps })
}

/// Writes the resolved `value` (a bound path) to `target`: SetState takes
/// only literals, `list_add` with a `select_path` writes its value there.
pub(crate) fn set_from(target: &str, value: BindRef) -> Handler {
    local(LocalAction::ListAdd {
        path: state_path(UI_SCRATCH),
        value,
        max_len: 1,
        select_path: Some(state_path(target)),
    })
}

/// The tab element `{id, kind}` with the id `id` resolves to.
pub(crate) fn tab_element(id: BindRef, kind: &str) -> BindRef {
    record(vec![("id", id), ("kind", lit(kind))])
}

/// Adds the tab `{id, kind}` (or finds it open) and makes it the active one;
/// its pane shows because the active tab picks the pane.
pub(crate) fn add_tab(id: BindRef, kind: &str) -> Handler {
    local(LocalAction::ListAdd {
        path: state_path(UI_TABS),
        value: tab_element(id, kind),
        max_len: MAX_TABS,
        select_path: Some(state_path(UI_ACTIVE_TAB)),
    })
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

fn lit_bool(b: bool) -> BindRef {
    ui::lit_value(CborValue::Bool(b))
}

/// Sends the edit still waiting in the editor's debounce now. Every switch
/// of the editor starts with it: the save then reaches the panel's lane
/// before the switch does, so it lands in the note it was typed into and
/// the new editor is never overwritten by its reply.
pub(crate) fn flush_edits() -> Handler {
    local(LocalAction::FlushDebounce)
}

/// Opens the note whose id `value` resolves to in a tab (or activates its
/// tab) and loads it.
pub(crate) fn open_note_handler(value: BindRef) -> Handler {
    sequence(vec![
        flush_edits(),
        add_tab(value, TAB_NOTE),
        backend_handler("open_note", Vec::new(), &[UI_ACTIVE_TAB]),
    ])
}

/// [`open_note_handler`] for a note id known when rendering.
pub(crate) fn open_note_literal(note_id: &str) -> Handler {
    open_note_handler(lit(note_id))
}

// =============================================================================
// Component helpers
// =============================================================================

pub(crate) fn icon(name: IconName) -> IconRef {
    IconRef::Named {
        name,
        size: None,
        tone: None,
    }
}

/// Sets `test_id` (rendered as `data-testid`) for browser tests.
pub(crate) fn tested(mut c: Component, test_id: &str) -> Component {
    c.test_id = TestId::new(test_id).ok();
    c
}

/// Accessible name of a label-less control; the form renderers refuse a
/// SearchBox / Input / Textarea without one.
pub(crate) fn with_a11y(mut c: Component, key: &str) -> Component {
    c.a11y = Some(Accessibility {
        label: Some(t(key)),
        ..Default::default()
    });
    c
}

/// Shows `c` only while `visible` resolves truthy. The renderer hides an
/// element only on an explicit `false`, so every flag used here is written as
/// a boolean.
pub(crate) fn shown_when(mut c: Component, visible: BindRef) -> Component {
    c.visibility = Some(Visibility {
        visible: Some(visible),
        ..Visibility::default()
    });
    c
}

pub(crate) fn with_visible_bound(c: Component, path: &str) -> Component {
    shown_when(c, bound(path))
}

pub(crate) fn text_c(
    id: &str,
    content: BindRef,
    style: TextStyle,
    tone: Option<Tone>,
) -> Component {
    Text {
        content,
        style,
        tone,
        align: None,
        wrap: None,
        max_lines: None,
        format: None,
        streaming: None,
    }
    .into_component(id)
    .expect("Text encode")
}

/// Small button; `id` doubles as its test id.
pub(crate) fn button(
    id: &str,
    label: BindRef,
    variant: ButtonVariant,
    tone: Tone,
    leading: Option<IconName>,
    handler: Handler,
) -> Component {
    let mut c = Button {
        variant,
        tone,
        label,
        icon_leading: leading.map(icon),
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Compact,
    }
    .into_component(id)
    .expect("Button encode");
    c.handlers = Some(on(EventKind::Click, handler));
    tested(c, id)
}

/// Plain column box with a gap.
pub(crate) fn column(id: &str, children: Vec<Component>, gap: ui::Spacing) -> Component {
    ui::Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children,
        style: None,
        direction: Some(FlexDirection::Column),
        gap: Some(gap),
        align: Some(FlexAlign::Stretch),
        justify: None,
        responsive: None,
    }
    .into_component(id)
    .expect("Box encode")
}

/// Row of children, wrapping.
pub(crate) fn row(id: &str, children: Vec<Component>) -> Component {
    ui::Cluster {
        gap: ui::Spacing::Sm,
        align: FlexAlign::Center,
        justify: ui::FlexJustify::Start,
        children,
        wrap: Some(true),
    }
    .into_component(id)
    .expect("Cluster encode")
}

/// Framed panel style: subtle background, hairline border, rounded corners.
pub(crate) fn panel_style() -> ui::BoxStyle {
    ui::BoxStyle {
        background: Some(ui::BackgroundToken::Subtle),
        border: Some(ui::BorderEdges::all(ui::BorderSide::new(
            1,
            ui::BorderColor::Default,
        ))),
        radius: Some(ui::CornerValues::all(ui::RadiusValue::Token {
            value: ui::RadiusToken::Lg,
        })),
        height: Some(ui::DimensionToken::Full),
        ..Default::default()
    }
}

/// Text of a title, the untitled text when empty.
pub(crate) fn title_or_untitled(title: &str) -> BindRef {
    if title.trim().is_empty() {
        t("notes.workspace.untitled")
    } else {
        lit(title)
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

/// Tone of an entity type - shared by chips, graph nodes and detail rows.
pub(crate) fn entity_tone(entity_type: &str) -> Tone {
    match entity_type {
        "person" => Tone::Info,
        "company" => Tone::Success,
        "project" => Tone::Primary,
        "topic" => Tone::Warning,
        _ => Tone::Neutral,
    }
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

/// Sends one message on its own, after what the frame in progress holds:
/// Core applies a batch whole or not at all, so a message whose refusal must
/// not take the call's repaints with it (a collection delta, which Core may
/// find out of sequence) never joins one.
pub(crate) fn send_alone(payload: UiPayload) {
    flush_frame();
    emit(&payload);
}

/// Runs `f` and delivers every UI message it sends as one message: a Batch
/// when there are several, since each message costs the browser its own
/// style and layout pass. [`flush_frame`] cuts the frame where a result the
/// user waits for must not wait for the rest. Nested calls join the outer
/// frame. Meant for work whose messages are bounded (an editor holds at most
/// `MAX_CONTENT_BYTES`), so a frame stays far below the host's message limit.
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

/// Delivers what the frame in progress holds now and keeps the frame open:
/// a result the user waits for (the "saved" mark, an opened note) must not
/// wait behind the reads that follow it.
pub(crate) fn flush_frame() {
    let held = FRAME.with(|frame| frame.borrow_mut().as_mut().map(std::mem::take));
    deliver(held.unwrap_or_default());
}

/// Core prepares a batch whole: one refused member refuses all of them, so a
/// frame holds only the call's own repaints, which share its epoch and fail
/// together anyway. `atomic` stays false because it asks the BROWSER to
/// dry-run the batch against its state first, which these repaints do not
/// need.
fn deliver(mut messages: Vec<UiPayload>) {
    if messages.len() == 1 {
        emit(&messages[0]);
        return;
    }
    while !messages.is_empty() {
        let rest = messages.split_off(messages.len().min(ui::BATCH_MAX_MEMBERS));
        let members = std::mem::replace(&mut messages, rest)
            .into_iter()
            .map(|body| ui::BatchMember {
                tag: body.tag(),
                body,
            })
            .collect();
        emit(&UiPayload::Batch(ui::Batch {
            atomic: false,
            members,
        }));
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

pub(crate) fn set_op(path: &str, value: CborValue) -> PatchOp {
    PatchOp {
        path: state_path(path),
        op: PatchOpKind::Set { value },
    }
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

/// Shows an error text in the status line.
pub(crate) fn show_error_text(text: BindRef) {
    send_slot(
        SLOT_STATUS,
        status_fragment(Tone::Critical, text, None),
        None,
    );
}

/// Shows an information text in the status line.
pub(crate) fn show_info(text: BindRef) {
    send_slot(SLOT_STATUS, status_fragment(Tone::Info, text, None), None);
}

/// Shows an information text with one action button in the status line.
pub(crate) fn show_info_with_action(text: BindRef, action: Component) {
    send_slot(
        SLOT_STATUS,
        status_fragment(Tone::Info, text, Some(action)),
        None,
    );
}

/// Empties the status line.
pub(crate) fn clear_status() {
    send_slot(SLOT_STATUS, empty_box("ws-status-empty"), None);
}

pub(crate) fn empty_box(id: &str) -> Component {
    column(id, Vec::new(), ui::Spacing::Xs)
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
// carry back in an action - its locale, the stored versions its editors
// started from (stale-write detection, rule R3) and the text of a refused
// save until the user picks overwrite / reload / copy. Keyed by user + epoch,
// so pooled instances never mix tabs.
// =============================================================================

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TabRecord {
    pub locale: String,
    /// note id -> (title_ms, content_ms) the editor of this tab started from.
    pub stamps: HashMap<String, (i64, i64)>,
    /// note id -> (field, value) of a save refused as a conflict.
    pub stash: HashMap<String, (String, String)>,
    /// Note the tab's editor was last rendered for. A placeholder leaves it
    /// set: its overlay binds no note field, and the next editor resets them.
    pub editor: String,
}

/// Editors one tab keeps base stamps for.
const MAX_STAMPED_NOTES: usize = 64;

fn tab_key(epoch: u64) -> String {
    format!("tab:{}:{}", session_user(), epoch)
}

pub(crate) fn tab_record_json(r: &TabRecord) -> JsonValue {
    let stamps: serde_json::Map<String, JsonValue> = r
        .stamps
        .iter()
        .map(|(k, (t, c))| (k.clone(), json!([t, c])))
        .collect();
    let stash: serde_json::Map<String, JsonValue> = r
        .stash
        .iter()
        .map(|(k, (f, v))| (k.clone(), json!([f, v])))
        .collect();
    json!({"locale": r.locale, "stamps": stamps, "stash": stash, "editor": r.editor})
}

pub(crate) fn tab_record_from_json(v: &JsonValue) -> TabRecord {
    let pairs = |key: &str| -> Vec<(String, Vec<JsonValue>)> {
        v.get(key)
            .and_then(|m| m.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, x)| Some((k.clone(), x.as_array()?.clone())))
                    .collect()
            })
            .unwrap_or_default()
    };
    TabRecord {
        locale: v
            .get("locale")
            .and_then(|l| l.as_str())
            .unwrap_or(FALLBACK_LOCALE)
            .to_string(),
        stamps: pairs("stamps")
            .into_iter()
            .filter_map(|(k, a)| Some((k, (a.first()?.as_i64()?, a.get(1)?.as_i64()?))))
            .collect(),
        stash: pairs("stash")
            .into_iter()
            .filter_map(|(k, a)| {
                Some((
                    k,
                    (
                        a.first()?.as_str()?.to_string(),
                        a.get(1)?.as_str()?.to_string(),
                    ),
                ))
            })
            .collect(),
        editor: v
            .get("editor")
            .and_then(|e| e.as_str())
            .unwrap_or_default()
            .to_string(),
    }
}

pub(crate) fn load_tab() -> TabRecord {
    load_tab_at(panel_epoch())
}

/// The record of the tab that rendered under `epoch`, which may be an
/// earlier epoch of this connection than the call's.
pub(crate) fn load_tab_at(epoch: u64) -> TabRecord {
    state_get(&tab_key(epoch))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<JsonValue>(&b).ok())
        .map(|v| tab_record_from_json(&v))
        .unwrap_or_else(|| TabRecord {
            locale: FALLBACK_LOCALE.to_string(),
            ..TabRecord::default()
        })
}

pub(crate) fn store_tab(r: &mut TabRecord) {
    store_tab_at(panel_epoch(), r);
}

pub(crate) fn store_tab_at(epoch: u64, r: &mut TabRecord) {
    if r.stamps.len() > MAX_STAMPED_NOTES {
        let mut keys: Vec<String> = r.stamps.keys().cloned().collect();
        keys.sort();
        let excess = r.stamps.len() - MAX_STAMPED_NOTES;
        for k in keys.into_iter().take(excess) {
            r.stamps.remove(&k);
        }
    }
    let _ = state_set(
        &tab_key(epoch),
        tab_record_json(r).to_string().as_bytes(),
        StateTier::Ephemeral,
    );
}

// =============================================================================
// Session (host KV, Ephemeral): dictation (until N4), the meaning search of
// the tab (query, scope, narrowing; its stream is Core's) and the selected
// node of the graph, which anchors its depth filter and cannot live in
// `__ui` because only the browser writes there.
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Session {
    /// Note being dictated into.
    pub active: String,
    pub dictating: bool,
    pub d_partial: String,
    pub d_paused: bool,
    pub d_started_ms: i64,
    pub d_elapsed_ms: i64,
    /// Highest utterance seq already applied - an out-of-order or duplicate
    /// delivery (seq <= d_seq) is dropped instead of committing stale speech.
    pub d_seq: i64,
    /// Selected graph node ("n:<id>" / "e:<id>").
    pub g_selected: String,
    pub s_query: String,
    /// "all" | "mine" | "group" | "org".
    pub s_scope: String,
    /// Entity the results are narrowed to, and its shown name.
    pub s_narrow: String,
    pub s_narrow_name: String,
    /// Only notes changed in the last 90 days.
    pub s_recent: bool,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            active: String::new(),
            dictating: false,
            d_partial: String::new(),
            d_paused: false,
            d_started_ms: 0,
            d_elapsed_ms: 0,
            d_seq: -1,
            g_selected: String::new(),
            s_query: String::new(),
            s_scope: "all".to_string(),
            s_narrow: String::new(),
            s_narrow_name: String::new(),
            s_recent: false,
        }
    }
}

fn session_key() -> String {
    format!("sess:{}:{}", session_user(), panel_epoch())
}

pub(crate) fn session_json(s: &Session) -> JsonValue {
    json!({
        "active": s.active,
        "dictating": s.dictating,
        "d_partial": s.d_partial,
        "d_paused": s.d_paused,
        "d_started_ms": s.d_started_ms,
        "d_elapsed_ms": s.d_elapsed_ms,
        "d_seq": s.d_seq,
        "g_selected": s.g_selected,
        "s_query": s.s_query,
        "s_scope": s.s_scope,
        "s_narrow": s.s_narrow,
        "s_narrow_name": s.s_narrow_name,
        "s_recent": s.s_recent,
    })
}

pub(crate) fn session_from_json(v: &JsonValue) -> Session {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Session {
        active: s("active"),
        dictating: v["dictating"].as_bool().unwrap_or(false),
        d_partial: s("d_partial"),
        d_paused: v["d_paused"].as_bool().unwrap_or(false),
        d_started_ms: v["d_started_ms"].as_i64().unwrap_or(0),
        d_elapsed_ms: v["d_elapsed_ms"].as_i64().unwrap_or(0),
        d_seq: v["d_seq"].as_i64().unwrap_or(-1),
        g_selected: s("g_selected"),
        s_query: s("s_query"),
        s_scope: match v["s_scope"].as_str() {
            Some(scope @ ("mine" | "group" | "org")) => scope.to_string(),
            _ => "all".to_string(),
        },
        s_narrow: s("s_narrow"),
        s_narrow_name: s("s_narrow_name"),
        s_recent: v["s_recent"].as_bool().unwrap_or(false),
    }
}

pub(crate) fn load_session() -> Session {
    state_get(&session_key())
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<JsonValue>(&b).ok())
        .map(|v| session_from_json(&v))
        .unwrap_or_default()
}

/// Stores the session; `false` means Core refused the write because a newer
/// call of the same action superseded this one. The caller then stops without
/// a word: the newer call owns the panel. Any other refusal is logged and the
/// call goes on.
pub(crate) fn store_session(sess: &Session) -> bool {
    match state_set(
        &session_key(),
        session_json(sess).to_string().as_bytes(),
        StateTier::Ephemeral,
    ) {
        Ok(()) => true,
        Err(StateError::Other(AbiError::Conflict)) => false,
        Err(e) => {
            tentaflow_addon_sdk::log::warn(&format!("notes: session not stored: {e:?}"));
            true
        }
    }
}

/// Reply of a call that found itself superseded (see [`store_session`]).
pub(crate) fn superseded() -> JsonValue {
    json!({"ok": true, "superseded": true})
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

/// Shape of a note id: `note_<hex>_<hex>` as `db::new_id` makes it. A draft
/// id comes from the browser, so it is checked before it names a row.
pub(crate) fn valid_note_id(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with("note_")
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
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
    let mut record = TabRecord {
        locale,
        ..TabRecord::default()
    };
    store_tab(&mut record);
    store_session(&Session::default());

    let ctx = match db::resolve_user_ctx(&session_user()) {
        Ok(c) => c,
        Err(e) => {
            crate::ui_workspace::send_shell("");
            show_error(&e);
            return;
        }
    };
    let new_id = match crate::drafts::issue(&ctx) {
        Ok(id) => id,
        Err(e) => {
            crate::ui_workspace::send_shell("");
            show_error(&e);
            return;
        }
    };
    crate::ui_workspace::send_shell(&new_id);
    let cursor = open_ctx.and_then(|c| {
        c.collection_cursors
            .iter()
            .find(|cur| cur.collection_id == crate::feed::COLLECTION_ID)
            .map(|cur| cur.seq)
    });
    if let Err(e) = crate::feed::catch_up(&ctx, cursor) {
        tentaflow_addon_sdk::log::warn(&format!("notes: collection not sent: {}", e.log_text()));
    }
    crate::ui_workspace::send_folder_tree(&ctx);
    crate::ui_graph::send_empty_detail();
    crate::ui_graph::send_readiness();
    crate::ui_search::send_search_placeholder();
    restore_active_tab(&ctx, open_ctx);
}

/// Renders the tab the page kept active (its `__ui.active_tab`, sent with
/// the open), so a reload shows that note or the graph in this same reply
/// instead of an empty editor. The id is browser input: only a well-formed
/// note id the user can read is rendered; anything else leaves the empty
/// editor.
fn restore_active_tab(ctx: &db::UserCtx, open_ctx: Option<&PanelOpenContext>) {
    let active = open_ctx
        .and_then(|c| ui::panel_ui_value(c, UI_ACTIVE_TAB))
        .and_then(|v| match v {
            CborValue::Text(id) => Some(id.as_str()),
            _ => None,
        });
    if active == Some(TAB_GRAPH) {
        // The graph filters are not kept: the page starts them from the
        // defaults, which an empty parameter set means too.
        crate::ui_graph::action_graph_refresh(ctx, &json!({}));
    }
    let shown = match active {
        Some(id) if valid_note_id(id) => {
            crate::ui_workspace::render_note(ctx, id, None)["ok"] == JsonValue::Bool(true)
        }
        _ => false,
    };
    if !shown {
        crate::ui_workspace::send_editor_placeholder();
        crate::ui_links::send_ctx_placeholder();
    }
}

pub fn handle_ui_action(action_id: &str, params: &JsonValue) -> JsonValue {
    set_call_locale(&load_tab().locale);
    let ctx = match db::resolve_user_ctx(&session_user()) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    // Analysis never runs here: a click must answer within the handler
    // budget. The service tick drains the queue.
    match action_id {
        "status_clear" => {
            clear_status();
            json!({"ok": true})
        }
        "open_note" => crate::ui_workspace::action_open_note(&ctx, params),
        "new_note" => crate::ui_workspace::action_new_note(&ctx, params),
        "save_note" => crate::ui_workspace::action_save_note(&ctx, params),
        "save_tags" => crate::ui_workspace::action_save_tags(&ctx, params),
        "conflict_overwrite" => crate::ui_workspace::action_conflict_overwrite(&ctx, params),
        "conflict_reload" => crate::ui_workspace::action_conflict_reload(&ctx, params),
        "conflict_copy" => crate::ui_workspace::action_conflict_copy(&ctx, params),
        "set_pinned" => crate::ui_workspace::action_set_pinned(&ctx, params),
        "move_note" => crate::ui_workspace::action_move_note(&ctx, params),
        "trash_note" => crate::ui_workspace::action_trash_note(&ctx, params),
        "restore_note" => crate::ui_workspace::action_restore_note(&ctx, params),
        "purge_note" => crate::ui_workspace::action_purge_note(&ctx, params),
        "empty_trash" => crate::ui_workspace::action_empty_trash(),
        "folder_dialog" => crate::ui_workspace::action_folder_dialog(&ctx, params),
        "tag_dialog" => crate::ui_workspace::action_tag_dialog(params),
        "dialog_submit" => crate::ui_workspace::action_dialog_submit(&ctx, params),
        "fts_search" => crate::ui_workspace::action_fts_search(&ctx, params),
        "palette_fts" => crate::ui_workspace::action_palette_fts(&ctx, params),
        crate::ui_workspace::JOB_DONE => crate::ui_workspace::action_job_done(&ctx, params),
        "links_refresh" => crate::ui_links::action_links_refresh(&ctx, params),
        "merge_accept" => crate::ui_links::action_merge_decision(&ctx, params, true),
        "merge_reject" => crate::ui_links::action_merge_decision(&ctx, params, false),
        "merge_undo" => crate::ui_links::action_merge_undo(&ctx, params),
        "dictation_start" => crate::ui_dictate::action_dictation_start(&ctx, params),
        "dictation_pause" => crate::ui_dictate::action_dictation_pause(&ctx),
        "dictation_finish" => crate::ui_dictate::action_dictation_finish(&ctx),
        "dictation_utterance" => crate::ui_dictate::action_dictation_utterance(&ctx, params),
        "run_search" => crate::ui_search::action_run_search(&ctx, params),
        "search_scope" => crate::ui_search::action_search_scope(&ctx, params),
        "search_narrow" => crate::ui_search::action_search_narrow(&ctx, params),
        "search_narrow_clear" => crate::ui_search::action_search_narrow_clear(&ctx),
        "search_recent_toggle" => crate::ui_search::action_search_recent_toggle(&ctx, params),
        "share_open" => crate::ui_share::action_share_open(&ctx, params),
        "share_suggest" => crate::ui_share::action_share_suggest(&ctx, params),
        "share_pick" => crate::ui_share::action_share_pick(&ctx, params),
        "share_remove" => crate::ui_share::action_share_remove(&ctx, params),
        "share_access" => crate::ui_share::action_share_access(&ctx, params),
        "share_org" => crate::ui_share::action_share_org(&ctx, params),
        "share_save" => crate::ui_share::action_share_save(&ctx),
        "graph_refresh" => crate::ui_graph::action_graph_refresh(&ctx, params),
        "graph_select" => crate::ui_graph::action_graph_select(&ctx, params),
        "graph_deselect" => crate::ui_graph::action_graph_deselect(&ctx, params),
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
    use tentaflow_sdk_spec::protocol::ui::walk::{
        walk_component, walk_handler, walk_shell, Site, SiteField, TreeVisitor, WalkContext,
    };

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
            include_str!("ui_graph.rs"),
            include_str!("ui_search.rs"),
            include_str!("ui_share.rs"),
            include_str!("ui_dictate.rs"),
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
            NotFound, EmptyNote, NoWrite, NoIdentity, UnknownDraft, TitleTooLong { max_chars: 1 },
            ContentTooLong { max_kb: 1 }, OwnerPin, OwnerTrash, OwnerRestore, OwnerPurge,
            OwnerMove, OwnerShare, PurgeNotTrashed, LinkSelf, LinkTargetMissing, JobStopped,
            JobQuota, TagInvalid, TagSame, FolderNameEmpty, FolderNameLong { max_chars: 1 },
            FolderMissing, FolderCycle, ShareOwner, ShareGroup, ShareUser, ShareOrgRead, ShareOrgSubject,
            ShareDuplicate, ShareAccessUnknown, ShareSubjectUnknown, SuggestionGone,
            SuggestionNoAccess, MergeGone, MergeNoAccess, MergeEntityMissing, MergeChanged,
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
            "save_note",
            "trash_note",
            "dialog_submit",
            "set_pinned",
            "empty_trash",
        ] {
            assert_eq!(action_lane(a), ActionLane::Serial, "{a}");
        }
        for a in ["open_note", "fts_search", "palette_fts", "graph_refresh"] {
            assert_eq!(action_lane(a), ActionLane::Latest, "{a}");
        }
        assert_eq!(action_lane("run_search"), ActionLane::Stream);
    }

    #[test]
    fn open_note_handler_fits_the_sequence_limits() {
        let Handler::Local(LocalAction::Sequence { steps }) = open_note_literal("note_1_2") else {
            panic!("a sequence");
        };
        assert!(steps.len() <= 8);
        assert!(matches!(steps.last(), Some(Handler::Backend { .. })));
        // A pending edit is sent before the switch (B1).
        assert_eq!(steps[0], flush_edits());
        // The tab element is `{id, kind: "note"}`; the selection takes its id.
        let Handler::Local(LocalAction::ListAdd {
            value: BindRef::Record { fields },
            select_path: Some(select),
            ..
        }) = &steps[1]
        else {
            panic!("a list_add of a record");
        };
        assert_eq!(select, &state_path(UI_ACTIVE_TAB));
        let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["id", "kind"]);
        assert_eq!(fields[1].value, lit(TAB_NOTE));
    }

    /// Whether a handler adds, closes or activates a tab, or loads a note
    /// into the editor: anything after which the editor shows another note.
    #[derive(Default)]
    struct SwitchesTab(bool);

    impl TreeVisitor for SwitchesTab {
        fn handler(&mut self, h: &Handler, _site: &Site<'_>, _nested: bool, _ctx: &WalkContext) {
            if let Handler::Backend { action_id, .. } | Handler::Both { action_id, .. } = h {
                self.0 |= action_id == "open_note" || action_id == "new_note";
            }
        }

        fn local_action(&mut self, a: &LocalAction, _site: &Site<'_>, _ctx: &WalkContext) {
            let active = state_path(UI_ACTIVE_TAB);
            self.0 |= match a {
                LocalAction::ListAdd {
                    path, select_path, ..
                }
                | LocalAction::ListRemove {
                    path, select_path, ..
                } => *path == state_path(UI_TABS) || select_path.as_ref() == Some(&active),
                LocalAction::SetState { path, .. } | LocalAction::DeleteState { path } => {
                    *path == active
                }
                _ => false,
            };
        }
    }

    /// Every top-level handler that switches the editor, and those of them
    /// that do not start with the flush.
    #[derive(Default)]
    struct UnflushedSwitches {
        switches: usize,
        unflushed: Vec<String>,
    }

    impl TreeVisitor for UnflushedSwitches {
        fn handler(&mut self, h: &Handler, site: &Site<'_>, nested: bool, _ctx: &WalkContext) {
            if nested {
                return;
            }
            let mut probe = SwitchesTab::default();
            walk_handler(h, site, &mut probe);
            if !probe.0 {
                return;
            }
            self.switches += 1;
            let flushed = matches!(
                h,
                Handler::Local(LocalAction::Sequence { steps }) if steps.first() == Some(&flush_edits())
            );
            if !flushed {
                self.unflushed.push(format!(
                    "{:?} {:?}",
                    site.component.map(|c| c.id.as_str()),
                    site.field
                ));
            }
        }
    }

    /// B1: a debounced save that lands after a switch is bound to the old
    /// note's editor and wins over the new one. Every handler of the shell
    /// (layout, templates, shortcuts, palette) and of the fragments that
    /// switch the editor is found by walking them, so a new one is checked
    /// without being listed here; only handlers built from database rows
    /// (wiki-links, search hits, graph nodes) are taken from their builders.
    #[test]
    fn every_editor_switch_starts_with_the_flush() {
        let mut v = UnflushedSwitches::default();
        walk_shell(&crate::ui_workspace::shell("note_1_a"), &mut v).expect("walk");
        walk_component(&crate::ui_workspace::gone_fragment("note_1_a"), false, &mut v)
            .expect("walk");
        let site = Site {
            component: None,
            field: SiteField::Field("builder"),
        };
        for h in [
            open_note_literal("note_1_2"),
            crate::ui_links::create_from_link("Title"),
        ] {
            walk_handler(&h, &site, &mut v);
        }
        assert!(v.switches >= 8, "found only {} switches", v.switches);
        assert!(v.unflushed.is_empty(), "no flush first: {:?}", v.unflushed);
    }

}
