// =============================================================================
// File: addons/contacts/src/lib.rs
// Contacts addon - manages companies, persons, employments and relationship maps.
// Provides LLM tools, flow blocks, and CBOR UI panels via ui_render_cbor.
// =============================================================================

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use serde_json::Value as JsonValue;

use tentaflow_sdk_spec::protocol::ui::bind::{BindRef, PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::component::{Component, HandlerMap};
use tentaflow_sdk_spec::protocol::ui::a11y::EventKind;
use tentaflow_sdk_spec::protocol::ui::actions::Button;
use tentaflow_sdk_spec::protocol::ui::data::{Heading, Table, Text};
use tentaflow_sdk_spec::protocol::ui::domain::ProcessRecords;
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, FailurePolicy, Handler};
use tentaflow_sdk_spec::protocol::ui::icon_name::IconName;
use tentaflow_sdk_spec::protocol::ui::inline::{I18nArg, IconRef, MatchCase, TabItem, TableColumn, TableColumnWidth};
use tentaflow_sdk_spec::protocol::ui::layout::{Stack, Tabs};
use tentaflow_sdk_spec::protocol::ui::molecules::EmptyState;
use tentaflow_sdk_spec::protocol::ui::panel::{PanelShell, TemplateDecl};
use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
use tentaflow_sdk_spec::protocol::ui::slot::{
    CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility, StateEntry,
};
use tentaflow_sdk_spec::protocol::ui::slot_msg::SlotContent;
use tentaflow_sdk_spec::protocol::ui::tokens::{
    ButtonSize, ButtonVariant, ColumnRender, Density, EmptyStateVariant, FlexAlign, Spacing,
    TableSelectMode, TableVariant, TabsVariant, TextAlign, TextStyle, Tone,
};
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiPayload;
use tentaflow_addon_sdk::{
    answer_flow_block, read_json_tool_request, ui_v1, write_json_response, ProcessRecord,
    ProcessRecordState,
};
use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::value::Value as CborValue;
use tentaflow_sdk_spec::protocol::sql::{SqlQueryOneOutput, SqlQueryOutput, SqlValue};

// =============================================================================
// Host function imports
// =============================================================================

#[link(wasm_import_module = "tentaflow")]
extern "C" {
    fn log_info(msg_ptr: i32, msg_len: i32) -> i32;
    fn log_warn(msg_ptr: i32, msg_len: i32) -> i32;
    fn sql_exec_v1(
        query_ptr: i32, query_len: i32,
        params_ptr: i32, params_len: i32,
        out_ptr: i32, out_cap: i32, out_len_ptr: i32,
    ) -> i32;
    fn sql_query_v1(
        query_ptr: i32, query_len: i32,
        params_ptr: i32, params_len: i32,
        out_ptr: i32, out_cap: i32, out_len_ptr: i32,
    ) -> i32;
    fn sql_query_one_v1(
        query_ptr: i32, query_len: i32,
        params_ptr: i32, params_len: i32,
        out_ptr: i32, out_cap: i32, out_len_ptr: i32,
    ) -> i32;
}

// =============================================================================
// Constants
// =============================================================================

const ADDON_ID: &str = "contacts";
const PANEL_ID: &str = "main";
const SLOT_ID: &str = "content";
const BASE_API: &str = "https://wl-api.mf.gov.pl/api/search";
const DEFAULT_LIMIT: i64 = 25;
const MAX_LIMIT: i64 = 100;
const SQL_BUF_SIZE: usize = 65536;
/// The `[[process_form]]` of the manifest.
const CHECK_FORM: &str = "company_check";
const COMPANIES_ROWS: &str = "companies_rows";
const PERSONS_ROWS: &str = "persons_rows";
const OPEN_CHECK: &str = "open_check";
const CHECK_TEMPLATE: &str = "company-check";
const TABLE_ROWS: i64 = 100;

// =============================================================================
// Lifecycle exports
// =============================================================================

#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    log("contacts addon started");
    register_contacts_tools();
    // The shell is NOT rendered here: on_start does not receive the
    // host-assigned panel epoch, so a shell emitted now would carry the default
    // epoch and be rejected on any session whose epoch advanced past 1. The
    // host calls on_panel_open (with the authoritative epoch) on every open,
    // including cold starts, so the shell is rendered there exactly once.
    0
}

/// Canonical render entry: the host invokes this on every panel open (cold and
/// warm) with the epoch of the opening tab. Rendering here - never in on_start -
/// guarantees the PanelShell carries the epoch the host expects.
#[no_mangle]
pub extern "C" fn on_panel_open(
    panel_id_ptr: i32,
    panel_id_len: i32,
    epoch: i64,
    _ctx_ptr: i32,
    _ctx_len: i32,
) -> i32 {
    let panel_id = read_guest_string(panel_id_ptr, panel_id_len);
    if panel_id != PANEL_ID {
        return 0;
    }
    let epoch = epoch as u64;
    send_panel_shell(epoch);
    send_tab_content(epoch, "all");
    0
}

#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn on_event(_event_ptr: i32, _event_len: i32) -> i32 {
    0
}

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
            return write_json_response(
                out_ptr, out_cap, out_len_ptr,
                &json_error(format!("Invalid request: {}", e)),
            );
        }
    };

    let tool_name = request.tool.as_str();
    let params = request.params;
    let result = if let Some(block_type) = tool_name.strip_prefix("block.") {
        answer_flow_block(params, |message| handle_flow_block(block_type, message))
    } else {
        handle_tool(tool_name, &params)
    };

    write_json_response(out_ptr, out_cap, out_len_ptr, &result)
}

/// Core brings the newest state of a company check; a state that could not be
/// stored comes again.
#[no_mangle]
pub extern "C" fn on_process_record(ptr: i32, len: i32) -> i32 {
    let stored = tentaflow_addon_sdk::read_process_record(ptr, len).and_then(|r| store_check(&r));
    match stored {
        Ok(()) => 0,
        Err(e) => {
            log_warning(&format!("company check not stored: {e}"));
            1
        }
    }
}

/// Only a check that ended in the stage `accepted` or `rejected` says anything
/// about the company; one that was withdrawn leaves the earlier outcome.
fn store_check(record: &ProcessRecord) -> Result<(), String> {
    if record.form_id != CHECK_FORM {
        return Ok(());
    }
    let values = tentaflow_sdk_spec::protocol::value_json::entries_to_json(
        record.values.0.iter().map(|(key, value)| (key.as_str(), value)),
    )
    .map_err(|e| e.to_string())?;
    let values = JsonValue::Object(values);
    let ended = matches!(record.state, ProcessRecordState::Completed | ProcessRecordState::Cancelled);
    let outcome = match (record.state, record.stage.as_deref()) {
        (ProcessRecordState::Completed, Some(stage @ ("accepted" | "rejected"))) => Some(stage),
        _ => None,
    };
    let company_id = match &record.external_key {
        Some(id) => id.clone(),
        // Checked before it was a contact: only an accepted company becomes one.
        None if outcome == Some("accepted") => {
            json_str(&save_company(&values)?, "id").ok_or("a saved company without an id")?
        }
        None => return Ok(()),
    };
    sql_exec_raw(
        "UPDATE companies SET checking = ? WHERE id = ?",
        &sql_params(&[SqlParam::I64(i64::from(!ended)), SqlParam::Str(&company_id)]),
    )?;
    let Some(outcome) = outcome else { return Ok(()) };
    // A rejected company keeps no terms of an earlier acceptance.
    let (limit, days) = match outcome {
        "accepted" => (optional_f64(&values, "credit_limit"), optional_f64(&values, "payment_days")),
        _ => (None, None),
    };
    sql_exec_raw(
        "UPDATE companies SET verification = ?, credit_limit = ?, payment_days = ?, updated_at = ? WHERE id = ?",
        &sql_params(&[
            SqlParam::Str(outcome),
            SqlParam::OptF64(limit),
            SqlParam::OptI64(days.map(|days| days as i64)),
            SqlParam::I64(unix_time()),
            SqlParam::Str(&company_id),
        ]),
    )
}

// =============================================================================
// UI - CBOR panel shell + slot content
// =============================================================================

/// Sends one UI message; a refusal (panel closed meanwhile, call superseded)
/// leaves nothing to repaint, so it is logged and dropped.
fn send_ui(payload: &UiPayload) {
    if let Err(e) = ui_v1::render(payload) {
        log_warning(&format!("ui message not delivered: {e}"));
    }
}

fn send_panel_shell(epoch: u64) {
    let mut layout = Tabs {
        variant: TabsVariant::Underlined,
        items: vec![
            tab_item("all", "tab.all"),
            tab_item("companies", "tab.companies"),
            tab_item("checks", "tab.checks"),
            tab_item("persons", "tab.persons"),
            tab_item("relationship-map", "tab.relations"),
            tab_item("smart-lists", "tab.lists"),
        ],
        active_id: bound("active_tab"),
        content_slot: SLOT_ID.into(),
        density: Density::Compact,
    }
    .into_component("root")
    .expect("Tabs encode");
    layout.handlers = Some(HandlerMap(vec![(
        EventKind::Select,
        Handler::Backend {
            action_id: "panel-navigate".into(),
            params: CborMap(vec![]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            // Only the newest tab switch of a burst is worth painting.
            lane: ActionLane::Latest,
            include_state: Vec::new(),
        },
    )]));

    let shell = PanelShell {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: epoch,
        layout,
        slots: vec![SlotDecl {
            id: SLOT_ID.into(),
            semantics: SlotSemantics::MainContent,
            default_state: SlotDefault::Loading,
            cache_policy: CachePolicy::None,
            visibility: SlotVisibility::Always,
            max_payload_bytes: None,
            owner: None,
        }],
        initial_state: vec![
            StateEntry {
                path: state_path("active_tab"),
                value: CborValue::Text("all".into()),
            },
            StateEntry {
                path: state_path("companies_count"),
                value: CborValue::U64(0),
            },
            StateEntry {
                path: state_path("persons_count"),
                value: CborValue::U64(0),
            },
            StateEntry {
                path: state_path("relations_count"),
                value: CborValue::U64(0),
            },
            StateEntry { path: state_path(COMPANIES_ROWS), value: CborValue::Array(vec![]) },
            StateEntry { path: state_path(PERSONS_ROWS), value: CborValue::Array(vec![]) },
            StateEntry { path: state_path(OPEN_CHECK), value: CborValue::Null },
        ],
        initial_commands: vec![],
        ui: None,
        templates: vec![TemplateDecl { id: CHECK_TEMPLATE.into(), root: check_template() }],
        collections: Vec::new(),
        i18n: None,
        shortcuts: Vec::new(),
        palette: None,
        client: None,
        client_unavailable: None,
    };

    send_ui(&UiPayload::PanelShell(shell));
}

fn send_tab_content(epoch: u64, tab: &str) {
    send_tab_with(epoch, tab, Vec::new());
}

/// `extra` is written together with the tab, so the tab never shows without it.
fn send_tab_with(epoch: u64, tab: &str, extra: Vec<StateEntry>) {
    let fragment = build_tab_content(tab);
    let mut overlay = tab_rows(tab);
    overlay.push(StateEntry {
        path: state_path("active_tab"),
        value: CborValue::Text(tab.into()),
    });
    overlay.extend(extra);

    let slot_content = SlotContent {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: epoch,
        slot_id: SLOT_ID.into(),
        fragment,
        state_overlay: Some(overlay),
    };

    send_ui(&UiPayload::SlotContent(slot_content));
    update_stats_state(epoch);
}

fn update_stats_state(epoch: u64) {
    let companies = count_table("companies").unwrap_or(0) as u64;
    let persons = count_table("persons").unwrap_or(0) as u64;
    let relations = count_table("person_relations").unwrap_or(0) as u64;

    let ops = vec![
        PatchOp { path: state_path("companies_count"), op: PatchOpKind::Set { value: CborValue::U64(companies) } },
        PatchOp { path: state_path("persons_count"), op: PatchOpKind::Set { value: CborValue::U64(persons) } },
        PatchOp { path: state_path("relations_count"), op: PatchOpKind::Set { value: CborValue::U64(relations) } },
    ];
    if let Err(e) = ui_v1::render_state_patch(ADDON_ID, PANEL_ID, epoch, ops) {
        log_warning(&format!("stats patch not delivered: {e}"));
    }
}

fn build_tab_content(tab: &str) -> Component {
    match tab {
        "companies" | "company-detail" => build_companies_tab(),
        "checks" => build_checks_tab(),
        "persons" | "person-detail" => build_persons_tab(),
        "relationship-map" => stack_component("tab-relations", &[build_relationship_map_tab()]),
        "smart-lists" => stack_component("tab-lists", &[build_smart_lists_tab()]),
        _ => build_all_tab(),
    }
}

// =============================================================================
// Tab builders - return Component trees
// =============================================================================

fn build_all_tab() -> Component {
    stack_component(
        "tab-all",
        &[
            stats_row(),
            heading_component("heading-companies", "tab.companies"),
            companies_table(),
            heading_component("heading-persons", "tab.persons"),
            persons_table(),
        ],
    )
}

fn build_companies_tab() -> Component {
    stack_component("tab-companies", &[companies_table()])
}

fn build_persons_tab() -> Component {
    stack_component("tab-persons", &[persons_table()])
}

/// List and pages of the company checks; Core shows them with the rights of
/// the person who looks.
fn build_checks_tab() -> Component {
    ProcessRecords { form_id: CHECK_FORM.into(), open_path: Some(state_path(OPEN_CHECK)) }
        .into_component("company-checks")
        .expect("ProcessRecords encode")
}

/// The rows the tables of a tab read.
fn tab_rows(tab: &str) -> Vec<StateEntry> {
    let mut rows = Vec::new();
    if !matches!(tab, "checks" | "persons" | "person-detail" | "relationship-map" | "smart-lists") {
        let companies = search_companies("", TABLE_ROWS).unwrap_or_default();
        rows.push(StateEntry {
            path: state_path(COMPANIES_ROWS),
            value: row_values(&companies, &["id", "display_name", "nip", "address_city", "check", "credit_limit", "payment_days"]),
        });
    }
    if !matches!(tab, "checks" | "companies" | "company-detail" | "relationship-map" | "smart-lists") {
        let persons = search_persons("", TABLE_ROWS).unwrap_or_default();
        rows.push(StateEntry {
            path: state_path(PERSONS_ROWS),
            value: row_values(&persons, &["id", "full_name", "position_title", "company_display_name", "email_primary"]),
        });
    }
    rows
}

fn row_values(rows: &[JsonValue], keys: &[&str]) -> CborValue {
    let row = |row: &JsonValue| {
        let cells = keys.iter().map(|key| (CborValue::Text((*key).into()), cell_value(&row[*key])));
        CborValue::Map(cells.collect())
    };
    CborValue::Array(rows.iter().map(row).collect())
}

fn cell_value(cell: &JsonValue) -> CborValue {
    match cell {
        JsonValue::String(text) => CborValue::Text(text.clone()),
        JsonValue::Number(number) => number.as_f64().map_or(CborValue::Null, CborValue::F64),
        _ => CborValue::Null,
    }
}

fn build_relationship_map_tab() -> Component {
    let company_id = match first_company_id() {
        Ok(Some(id)) => id,
        _ => return empty_state_component("rel-empty", "empty.relations"),
    };

    let graph = match relationship_map_for_company(&company_id) {
        Ok(g) => g,
        Err(_) => return empty_state_component("rel-err", "error.relations"),
    };

    let nodes = graph.get("nodes").and_then(JsonValue::as_array).cloned().unwrap_or_default();
    if nodes.is_empty() {
        return empty_state_component("rel-empty-nodes", "empty.relation_people");
    }

    text_component("rel-map-info", t_with("relations.people", "count", nodes.len() as i64))
}

fn build_smart_lists_tab() -> Component {
    let rows = sql_query_raw(
        "SELECT id, name, kind, is_public FROM smart_lists ORDER BY updated_at DESC LIMIT 24",
        &[],
    );

    match rows {
        Ok(r) if !r.is_empty() => {
            text_component("smart-lists-info", t_with("lists.count", "count", r.len() as i64))
        }
        _ => empty_state_component("smart-empty", "empty.lists"),
    }
}

// =============================================================================
// Component builders
// =============================================================================

fn text_component(id: &str, content: BindRef) -> Component {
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

fn heading_component(id: &str, content_key: &str) -> Component {
    Heading {
        content: t(content_key),
        level: 2,
        tone: None,
        align: None,
    }
    .into_component(id)
    .expect("Heading encode")
}

fn stack_component(id: &str, children: &[Component]) -> Component {
    Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children: children.to_vec(),
        padding: Some(Spacing::Md),
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component(id)
    .expect("Stack encode")
}

fn empty_state_component(id: &str, content_key: &str) -> Component {
    Text {
        content: t(content_key),
        style: TextStyle::Body,
        tone: Some(Tone::Muted),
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

fn stats_row() -> Component {
    let count = |name: &str| I18nArg { name: name.into(), value: bound(&format!("{name}_count")) };
    text_component(
        "stats-row",
        BindRef::I18n {
            key: "stats".into(),
            args: vec![count("companies"), count("persons"), count("relations")],
        },
    )
}

fn companies_table() -> Component {
    let mut check = Button {
        variant: ButtonVariant::Ghost,
        tone: Tone::Neutral,
        label: t("company.check"),
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Default,
        icon_position: None,
    }
    .into_component("check-company")
    .expect("Button encode");
    check.handlers = Some(HandlerMap(vec![(
        EventKind::Click,
        Handler::Backend {
            action_id: "check-company".into(),
            params: CborMap(vec![]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        },
    )]));
    let mut verdict = column("check", "column.check", ColumnRender::CustomTemplate, 2);
    verdict.template_id = Some(CHECK_TEMPLATE.into());
    data_table(
        "companies-table",
        COMPANIES_ROWS,
        "empty.companies",
        vec![
            column("display_name", "column.company", ColumnRender::Text, 4),
            column("nip", "column.nip", ColumnRender::Text, 2),
            column("address_city", "column.city", ColumnRender::Text, 2),
            verdict,
            column("credit_limit", "column.credit_limit", ColumnRender::Number, 2),
            column("payment_days", "column.payment_days", ColumnRender::Number, 2),
        ],
        vec![check],
    )
}

fn persons_table() -> Component {
    data_table(
        "persons-table",
        PERSONS_ROWS,
        "empty.persons",
        vec![
            column("full_name", "column.person", ColumnRender::Text, 3),
            column("position_title", "column.position", ColumnRender::Text, 3),
            column("company_display_name", "column.company", ColumnRender::Text, 3),
            column("email_primary", "column.email", ColumnRender::Text, 3),
        ],
        vec![],
    )
}

fn column(field: &str, header_key: &str, render: ColumnRender, share: u8) -> TableColumn {
    TableColumn {
        id: field.into(),
        header: t(header_key),
        field_path: vec![PathSegment::Key(field.into())],
        width: TableColumnWidth::Fr { value: share },
        align: Some(match render {
            ColumnRender::Number => TextAlign::End,
            _ => TextAlign::Start,
        }),
        render,
        format: None,
        sortable: false,
        hidden_by_default: false,
        sticky_left: false,
        template_id: None,
    }
}

fn data_table(
    id: &str,
    rows_key: &str,
    empty_key: &str,
    columns: Vec<TableColumn>,
    row_actions: Vec<Component>,
) -> Component {
    let empty_state = EmptyState {
        icon: IconRef::Named { name: IconName::Users, size: None, tone: None },
        heading: t(empty_key),
        message: None,
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component(format!("{id}-empty"))
    .expect("EmptyState encode");
    Table {
        columns,
        rows_path: state_path(rows_key),
        row_key_field: "id".into(),
        variant: TableVariant::Default,
        density: Density::Default,
        sortable: false,
        sort_by: None,
        selectable: TableSelectMode::None,
        selected_ids: None,
        sticky_header: true,
        sticky_columns: 0,
        pagination: None,
        empty_state: Some(empty_state),
        row_actions,
        bulk_actions: vec![],
        virtualize: false,
        row_expandable: false,
        expanded_row_template_id: None,
    }
    .into_component(id)
    .expect("Table encode")
}

/// The cell with the state of a company's check.
fn check_template() -> Component {
    let case = |state: &str| MatchCase {
        when: CborValue::Text(state.into()),
        then: t(&format!("check.{state}")),
    };
    text_component(
        "check-state",
        BindRef::Match {
            on: Box::new(BindRef::Bound(StatePath::new(vec![
                PathSegment::Key("__item".into()),
                PathSegment::Key("check".into()),
            ]))),
            cases: vec![case("checking"), case("accepted"), case("rejected")],
            otherwise: Box::new(t("check.none")),
        },
    )
}

// =============================================================================
// CBOR helpers
// =============================================================================

fn tab_item(id: &str, label_key: &str) -> TabItem {
    TabItem {
        id: id.into(),
        label: t(label_key),
        icon: None,
        badge: None,
        locked: false,
        content_template_id: None,
        visible_when: None,
    }
}

/// Text `key` of `i18n/<locale>.json`.
fn t(key: &str) -> BindRef {
    BindRef::I18n { key: key.into(), args: Vec::new() }
}

fn t_with(key: &str, name: &str, value: i64) -> BindRef {
    let value = BindRef::Literal(CborValue::I64(value));
    BindRef::I18n { key: key.into(), args: vec![I18nArg { name: name.into(), value }] }
}

fn bound(key: &str) -> BindRef {
    BindRef::Bound(state_path(key))
}

fn state_path(key: &str) -> StatePath {
    StatePath::new(vec![PathSegment::Key(key.into())])
}

// =============================================================================
// Tool registration
// =============================================================================

fn register_contacts_tools() {
    register_tool_json("search_contacts", "Wyszukuje firmy i osoby po nazwie, NIP, REGON, emailu albo stanowisku.", r#"{"type":"object","properties":{"query":{"type":"string"},"kind":{"type":"string","enum":["company","person"]},"limit":{"type":"number","minimum":1,"maximum":100}}}"#);
    register_tool_json("suggest_companies", "Podpowiada firmy z bazy Contacts do pola formularza.", r#"{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"number","minimum":1,"maximum":100}}}"#);
    register_tool_json("create_company", "Tworzy firmę ręcznie albo po aktualnym lookup online z Wykazu VAT MF.", r#"{"type":"object","properties":{"name":{"type":"string"},"nip":{"type":"string"},"regon":{"type":"string"},"online_lookup":{"type":"boolean"}}}"#);
    register_tool_json("create_person", "Tworzy osobę i opcjonalnie przypina ją do firmy.", r#"{"type":"object","properties":{"full_name":{"type":"string"},"first_name":{"type":"string"},"last_name":{"type":"string"},"email":{"type":"string"},"company_id":{"type":"string"},"position_title":{"type":"string"}}}"#);
    register_tool_json("lookup_company_online", "Pobiera aktualne dane firmy z oficjalnego Wykazu VAT MF bez cache.", r#"{"type":"object","properties":{"nip":{"type":"string"},"regon":{"type":"string"}}}"#);
    register_tool_json("get_company", "Pobiera szczegóły firmy po ID.", r#"{"type":"object","properties":{"company_id":{"type":"string"}},"required":["company_id"]}"#);
    register_tool_json("get_person", "Pobiera szczegóły osoby po ID.", r#"{"type":"object","properties":{"person_id":{"type":"string"}},"required":["person_id"]}"#);
    register_tool_json("attach_person_to_company", "Przypina osobę do firmy z opcjonalnym stanowiskiem.", r#"{"type":"object","properties":{"person_id":{"type":"string"},"company_id":{"type":"string"},"position_title":{"type":"string"}},"required":["person_id","company_id"]}"#);
    register_tool_json("list_persons_in_company", "Listuje osoby przypięte do firmy.", r#"{"type":"object","properties":{"company_id":{"type":"string"},"current_only":{"type":"boolean"}},"required":["company_id"]}"#);
    register_tool_json("get_relationship_map", "Pobiera graf relacji firmy albo osoby.", r#"{"type":"object","properties":{"company_id":{"type":"string"},"person_id":{"type":"string"}}}"#);
    register_tool_json("extract_from_text", "Wyciąga firmy, osoby i relacje z tekstu przez LLM.", r#"{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}"#);
    register_tool_json("compute_person_insights", "Generuje wnioski handlowe dla osoby na podstawie relacji.", r#"{"type":"object","properties":{"person_id":{"type":"string"}},"required":["person_id"]}"#);
}

fn register_tool_json(name: &str, description: &str, schema: &str) {
    match serde_json::from_str::<JsonValue>(schema) {
        Ok(schema) => tentaflow_addon_sdk::register_tool(name, description, schema),
        Err(e) => log_warning(&format!("contacts: schema of {name} is not JSON: {e}")),
    }
}

// =============================================================================
// Tool dispatch
// =============================================================================

fn handle_tool(tool_name: &str, params: &JsonValue) -> JsonValue {
    if tool_name.starts_with("ui.") {
        return handle_ui_action(tool_name, params);
    }
    match tool_name {
        "search_contacts" => handle_search_contacts(params),
        "suggest_companies" => handle_suggest_companies(params),
        "get_company" => handle_get_company(params),
        "get_person" => handle_get_person(params),
        "create_company" => handle_create_company(params),
        "create_person" => handle_create_person(params),
        "attach_person_to_company" => handle_attach_person_to_company(params),
        "list_persons_in_company" => handle_list_persons_in_company(params),
        "get_relationship_map" => handle_get_relationship_map(params),
        "lookup_company_online" => handle_lookup_company_online(params),
        "extract_from_text" => handle_extract_from_text(params),
        "compute_person_insights" => handle_compute_person_insights(params),
        _ => json_error(format!("Nieznane narzędzie: {}", tool_name)),
    }
}

fn handle_ui_action(tool_name: &str, params: &JsonValue) -> JsonValue {
    let action_id = tool_name.rsplit('.').next().unwrap_or("");
    // Every browser tab has its own panel epoch and one pooled instance serves
    // them all, so the reply is addressed with the epoch of THIS action.
    let Some(epoch) = params.get("__panel_epoch").and_then(JsonValue::as_u64) else {
        return json_error("UI action without __panel_epoch");
    };
    match action_id {
        "panel-navigate" => {
            let tab = optional_string(params, "item_id").unwrap_or_else(|| "all".to_string());
            send_tab_content(epoch, &tab);
            serde_json::json!({"ok": true, "panel_id": tab})
        }
        "check-company" => match open_check(params) {
            Ok(record_id) => {
                let open = StateEntry {
                    path: state_path(OPEN_CHECK),
                    value: CborValue::Text(record_id.clone()),
                };
                send_tab_with(epoch, "checks", vec![open]);
                serde_json::json!({"ok": true, "record_id": record_id})
            }
            Err(e) => json_error(e),
        },
        "refresh" => {
            send_tab_content(epoch, "all");
            serde_json::json!({"ok": true})
        }
        "create-company-ui" => match save_company(params) {
            Ok(company) => {
                // A toast that did not show leaves the save itself standing.
                let _ = tentaflow_addon_sdk::notify_with_level(
                    "Firma zapisana",
                    "",
                    tentaflow_addon_sdk::NotifyLevel::Success,
                );
                send_tab_content(epoch, "companies");
                serde_json::json!({"ok": true, "company": company})
            }
            Err(e) => json_error(e),
        },
        "create-person-ui" => match save_person(params) {
            Ok(person) => {
                // A toast that did not show leaves the save itself standing.
                let _ = tentaflow_addon_sdk::notify_with_level(
                    "Osoba zapisana",
                    "",
                    tentaflow_addon_sdk::NotifyLevel::Success,
                );
                send_tab_content(epoch, "persons");
                serde_json::json!({"ok": true, "person": person})
            }
            Err(e) => json_error(e),
        },
        _ => serde_json::json!({"ok": true, "ignored": action_id}),
    }
}

/// Opens the check of a known company, or the one already under way.
fn open_check(params: &JsonValue) -> Result<String, String> {
    let id = required_string(params, "id")?;
    let company = get_company_by_id(&id)?.ok_or("Nie ma takiej firmy")?;
    let known = ["name", "nip", "address_street", "address_city"].into_iter().filter_map(|field| {
        json_str(&company, field).map(|value| (field.to_string(), CborValue::Text(value)))
    });
    let record_id = tentaflow_addon_sdk::process_record_put(CHECK_FORM, &id, CborMap(known.collect()))
        .map_err(|e| e.to_string())?;
    sql_exec_raw("UPDATE companies SET checking = 1 WHERE id = ?", &sql_params(&[SqlParam::Str(&id)]))?;
    Ok(record_id)
}

fn handle_flow_block(block_type: &str, params: &JsonValue) -> JsonValue {
    match block_type {
        "contacts.search_contacts" => handle_search_contacts(params),
        "contacts.find_or_create_company" => handle_find_or_create_company(params),
        "contacts.find_or_create_person" => handle_find_or_create_person(params),
        "contacts.lookup_company_online" => handle_lookup_company_online(params),
        _ => json_error(format!("Nieznany flow block: {}", block_type)),
    }
}

// =============================================================================
// Tool handlers
// =============================================================================

fn handle_search_contacts(params: &JsonValue) -> JsonValue {
    let query = optional_string(params, "query").unwrap_or_default();
    let kind = optional_string(params, "kind");
    let limit = read_limit(params);

    let mut items = Vec::new();
    if kind.as_deref() != Some("person") {
        match search_companies(&query, limit) {
            Ok(mut rows) => items.append(&mut rows),
            Err(e) => return json_error(e),
        }
    }
    if kind.as_deref() != Some("company") {
        match search_persons(&query, limit) {
            Ok(mut rows) => items.append(&mut rows),
            Err(e) => return json_error(e),
        }
    }

    items.truncate(limit as usize);
    serde_json::json!({"ok": true, "items": items, "count": items.len()})
}

/// The answer a `lookup` field of a process form expects.
fn handle_suggest_companies(params: &JsonValue) -> JsonValue {
    let query = optional_string(params, "query").unwrap_or_default();
    match search_companies(&query, read_limit(params)) {
        Ok(companies) => {
            let suggestion = |company: &JsonValue| {
                let hint = ["nip", "address_city"].iter().filter_map(|key| json_str(company, key));
                serde_json::json!({
                    "value": json_str(company, "display_name"),
                    "hint": hint.collect::<Vec<_>>().join(", "),
                })
            };
            serde_json::json!({ "suggestions": companies.iter().map(suggestion).collect::<Vec<_>>() })
        }
        Err(e) => json_error(e),
    }
}

fn handle_get_company(params: &JsonValue) -> JsonValue {
    let company_id = match required_string(params, "company_id") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let company = match get_company_by_id(&company_id) {
        Ok(Some(v)) => v,
        Ok(None) => return json_error("Firma nie istnieje"),
        Err(e) => return json_error(e),
    };
    let persons = match list_persons_for_company(&company_id, false) {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let group = match company_group(&company_id) {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    serde_json::json!({"ok": true, "company": company, "persons": persons, "group": group})
}

fn handle_get_person(params: &JsonValue) -> JsonValue {
    let person_id = match required_string(params, "person_id") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let person = match get_person_by_id(&person_id) {
        Ok(Some(v)) => v,
        Ok(None) => return json_error("Osoba nie istnieje"),
        Err(e) => return json_error(e),
    };
    let relations = match relations_for_person(&person_id) {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    serde_json::json!({"ok": true, "person": person, "relations": relations})
}

fn handle_create_company(params: &JsonValue) -> JsonValue {
    let mut input = params.clone();
    if params.get("online_lookup").and_then(JsonValue::as_bool).unwrap_or(false) {
        match lookup_company_from_params(params) {
            Ok(lookup) => {
                if let Some(company) = lookup.get("company").and_then(JsonValue::as_object) {
                    for (key, value) in company {
                        if !value.is_null() && input.get(key).is_none() {
                            input[key] = value.clone();
                        }
                    }
                }
            }
            Err(e) => return json_error(e),
        }
    }
    match save_company(&input) {
        Ok(company) => serde_json::json!({"ok": true, "company": company}),
        Err(e) => json_error(e),
    }
}

fn handle_find_or_create_company(params: &JsonValue) -> JsonValue {
    match find_company(params) {
        Ok(Some(company)) => serde_json::json!({"ok": true, "company": company, "created": false}),
        Ok(None) => match handle_create_company(params) {
            JsonValue::Object(mut obj) => {
                obj.insert("created".to_string(), JsonValue::Bool(true));
                JsonValue::Object(obj)
            }
            v => v,
        },
        Err(e) => json_error(e),
    }
}

fn handle_create_person(params: &JsonValue) -> JsonValue {
    match save_person(params) {
        Ok(person) => {
            if let Some(company_id) = optional_string(params, "company_id") {
                let attach_params = serde_json::json!({
                    "person_id": person["id"],
                    "company_id": company_id,
                    "position_title": optional_string(params, "position_title")
                });
                if let JsonValue::Object(obj) = handle_attach_person_to_company(&attach_params) {
                    if obj.get("ok").and_then(JsonValue::as_bool) != Some(true) {
                        return JsonValue::Object(obj);
                    }
                }
            }
            serde_json::json!({"ok": true, "person": person})
        }
        Err(e) => json_error(e),
    }
}

fn handle_find_or_create_person(params: &JsonValue) -> JsonValue {
    match find_person(params) {
        Ok(Some(person)) => serde_json::json!({"ok": true, "person": person, "created": false}),
        Ok(None) => match handle_create_person(params) {
            JsonValue::Object(mut obj) => {
                obj.insert("created".to_string(), JsonValue::Bool(true));
                JsonValue::Object(obj)
            }
            v => v,
        },
        Err(e) => json_error(e),
    }
}

fn handle_attach_person_to_company(params: &JsonValue) -> JsonValue {
    let person_id = match required_string(params, "person_id") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let company_id = match required_string(params, "company_id") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let position_title = optional_string(params, "position_title");
    match attach_person_to_company(&person_id, &company_id, position_title.as_deref()) {
        Ok(employment) => serde_json::json!({"ok": true, "employment": employment}),
        Err(e) => json_error(e),
    }
}

fn handle_list_persons_in_company(params: &JsonValue) -> JsonValue {
    let company_id = match required_string(params, "company_id") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let current_only = params.get("current_only").and_then(JsonValue::as_bool).unwrap_or(true);
    match list_persons_for_company(&company_id, current_only) {
        Ok(items) => serde_json::json!({"ok": true, "items": items, "count": items.len()}),
        Err(e) => json_error(e),
    }
}

fn handle_get_relationship_map(params: &JsonValue) -> JsonValue {
    if let Some(company_id) = optional_string(params, "company_id") {
        return match relationship_map_for_company(&company_id) {
            Ok(graph) => serde_json::json!({"ok": true, "graph": graph}),
            Err(e) => json_error(e),
        };
    }
    if let Some(person_id) = optional_string(params, "person_id") {
        return match relationship_map_for_person(&person_id) {
            Ok(graph) => serde_json::json!({"ok": true, "graph": graph}),
            Err(e) => json_error(e),
        };
    }
    json_error("Wymagany company_id albo person_id")
}

fn handle_lookup_company_online(params: &JsonValue) -> JsonValue {
    match lookup_company_from_params(params) {
        Ok(v) => v,
        Err(e) => json_error(e),
    }
}

fn handle_extract_from_text(params: &JsonValue) -> JsonValue {
    let text = match required_string(params, "text") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let prompt = format!(
        "Wyciągnij z tekstu firmy, osoby, stanowiska, relacje raportowania i role sprzedażowe. Zwróć wyłącznie JSON z polami companies, persons, employments, relations, sales_roles. Nie zapisuj danych.\n\nTEKST:\n{}",
        text
    );
    match generate(&prompt) {
        Ok(answer) => serde_json::json!({"ok": true, "mode": "draft", "raw": answer}),
        Err(e) => json_error(format!("Błąd LLM: {}", e)),
    }
}

fn handle_compute_person_insights(params: &JsonValue) -> JsonValue {
    let person_id = match required_string(params, "person_id") {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let person = match get_person_by_id(&person_id) {
        Ok(Some(v)) => v,
        Ok(None) => return json_error("Osoba nie istnieje"),
        Err(e) => return json_error(e),
    };
    let relations = match relations_for_person(&person_id) {
        Ok(v) => v,
        Err(e) => return json_error(e),
    };
    let prompt = format!(
        "Na podstawie danych Contacts wygeneruj maksymalnie 3 konkretne wnioski dla handlowca. Nie wymyślaj danych CRM, kalendarza ani maili. Zwróć JSON array stringów.\n\nOSOBA:\n{}\n\nRELACJE:\n{}",
        compact_json(&person),
        compact_json(&serde_json::json!(relations))
    );
    match generate(&prompt) {
        Ok(answer) => serde_json::json!({"ok": true, "mode": "suggest", "insights_raw": answer}),
        Err(e) => json_error(format!("Błąd LLM: {}", e)),
    }
}

// =============================================================================
// Data persistence - save/find
// =============================================================================

fn save_company(input: &JsonValue) -> Result<JsonValue, String> {
    let nip = optional_digits(input, "nip");
    let regon = optional_digits(input, "regon");
    let name = optional_string(input, "name")
        .or_else(|| optional_string(input, "display_name"))
        .ok_or_else(|| "Wymagana nazwa firmy albo online_lookup po NIP/REGON".to_string())?;
    let dn = display_name(&name);
    let id = company_id(&name, nip.as_deref(), regon.as_deref());
    let now = unix_time();
    let address_street = optional_string(input, "address_street")
        .or_else(|| optional_string(input, "address"));

    let params = sql_params(&[
        SqlParam::Str(&id),
        SqlParam::Str(&name),
        SqlParam::Str(&dn),
        SqlParam::OptStr(nip.as_deref()),
        SqlParam::OptStr(regon.as_deref()),
        SqlParam::OptStr(optional_digits(input, "krs").as_deref()),
        SqlParam::OptStr(optional_string(input, "vat_id").as_deref()),
        SqlParam::OptStr(address_street.as_deref()),
        SqlParam::OptStr(optional_string(input, "address_city").as_deref()),
        SqlParam::OptStr(optional_string(input, "address_postal").as_deref()),
        SqlParam::Str(optional_string(input, "address_country").as_deref().unwrap_or("PL")),
        SqlParam::OptStr(optional_string(input, "website").as_deref()),
        SqlParam::OptStr(optional_string(input, "phone_main").as_deref()),
        SqlParam::OptStr(optional_string(input, "email_main").as_deref()),
        SqlParam::OptStr(optional_string(input, "industry").as_deref()),
        SqlParam::OptI64(optional_i64(input, "size_employees")),
        SqlParam::OptStr(optional_string(input, "parent_company_id").as_deref()),
        SqlParam::OptF64(optional_f64(input, "parent_share_pct")),
        SqlParam::I64(now),
        SqlParam::I64(now),
        SqlParam::Str(optional_string(input, "source").as_deref().unwrap_or("manual")),
    ]);

    sql_exec_raw(
        "INSERT INTO companies (
            id, name, display_name, nip, regon, krs, vat_id, address_street, address_city,
            address_postal, address_country, website, phone_main, email_main, industry,
            size_employees, parent_company_id, parent_share_pct, created_at, updated_at, source
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            display_name = excluded.display_name,
            nip = COALESCE(excluded.nip, companies.nip),
            regon = COALESCE(excluded.regon, companies.regon),
            krs = COALESCE(excluded.krs, companies.krs),
            vat_id = COALESCE(excluded.vat_id, companies.vat_id),
            address_street = COALESCE(excluded.address_street, companies.address_street),
            address_city = COALESCE(excluded.address_city, companies.address_city),
            address_postal = COALESCE(excluded.address_postal, companies.address_postal),
            address_country = excluded.address_country,
            website = COALESCE(excluded.website, companies.website),
            phone_main = COALESCE(excluded.phone_main, companies.phone_main),
            email_main = COALESCE(excluded.email_main, companies.email_main),
            industry = COALESCE(excluded.industry, companies.industry),
            size_employees = COALESCE(excluded.size_employees, companies.size_employees),
            parent_company_id = COALESCE(excluded.parent_company_id, companies.parent_company_id),
            parent_share_pct = COALESCE(excluded.parent_share_pct, companies.parent_share_pct),
            updated_at = excluded.updated_at,
            source = excluded.source",
        &params,
    )?;
    get_company_by_id(&id)?.ok_or_else(|| "Nie można odczytać zapisanej firmy".to_string())
}

fn save_person(input: &JsonValue) -> Result<JsonValue, String> {
    let (first_name, last_name, full_name) = person_names(input)?;
    let email = optional_string(input, "email")
        .or_else(|| optional_string(input, "email_primary"))
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty());
    let id = person_id(&full_name, email.as_deref());
    let now = unix_time();

    let params = sql_params(&[
        SqlParam::Str(&id),
        SqlParam::Str(&first_name),
        SqlParam::Str(&last_name),
        SqlParam::Str(&full_name),
        SqlParam::OptStr(email.as_deref()),
        SqlParam::OptStr(optional_string(input, "phone_primary").as_deref()),
        SqlParam::OptStr(optional_string(input, "linkedin_url").as_deref()),
        SqlParam::Str(optional_string(input, "kind").as_deref().unwrap_or("external")),
        SqlParam::OptStr(optional_string(input, "user_id").as_deref()),
        SqlParam::OptStr(optional_string(input, "company_id").as_deref()),
        SqlParam::OptStr(optional_string(input, "position_title").as_deref()),
        SqlParam::OptStr(optional_string(input, "language").as_deref()),
        SqlParam::OptI64(optional_i64(input, "rodo_consent_at")),
        SqlParam::OptStr(optional_string(input, "notes").as_deref()),
        SqlParam::I64(now),
        SqlParam::I64(now),
        SqlParam::Str(optional_string(input, "source").as_deref().unwrap_or("manual")),
    ]);

    sql_exec_raw(
        "INSERT INTO persons (
            id, first_name, last_name, full_name, email_primary, phone_primary, linkedin_url,
            kind, user_id, current_employer_company_id, current_position_in_company, language,
            rodo_consent_at, notes, created_at, updated_at, source
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET
            first_name = excluded.first_name,
            last_name = excluded.last_name,
            full_name = excluded.full_name,
            email_primary = COALESCE(excluded.email_primary, persons.email_primary),
            phone_primary = COALESCE(excluded.phone_primary, persons.phone_primary),
            linkedin_url = COALESCE(excluded.linkedin_url, persons.linkedin_url),
            kind = excluded.kind,
            user_id = COALESCE(excluded.user_id, persons.user_id),
            current_employer_company_id = COALESCE(excluded.current_employer_company_id, persons.current_employer_company_id),
            current_position_in_company = COALESCE(excluded.current_position_in_company, persons.current_position_in_company),
            language = COALESCE(excluded.language, persons.language),
            rodo_consent_at = COALESCE(excluded.rodo_consent_at, persons.rodo_consent_at),
            notes = COALESCE(excluded.notes, persons.notes),
            updated_at = excluded.updated_at,
            source = excluded.source",
        &params,
    )?;

    if let Some(ref email_value) = email {
        let email_id = format!("email:{}", stable_slug(email_value));
        let ep = sql_params(&[
            SqlParam::Str(&email_id),
            SqlParam::Str(&id),
            SqlParam::Str(email_value),
            SqlParam::I64(1),
            SqlParam::I64(now),
        ]);
        sql_exec_raw(
            "INSERT INTO person_emails (id, person_id, value, is_primary, created_at)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(value) DO UPDATE SET person_id = excluded.person_id, is_primary = 1",
            &ep,
        )?;
    }
    get_person_by_id(&id)?.ok_or_else(|| "Nie można odczytać zapisanej osoby".to_string())
}

fn attach_person_to_company(
    person_id: &str,
    company_id: &str,
    position_title: Option<&str>,
) -> Result<JsonValue, String> {
    if get_person_by_id(person_id)?.is_none() {
        return Err("Osoba nie istnieje".to_string());
    }
    if get_company_by_id(company_id)?.is_none() {
        return Err("Firma nie istnieje".to_string());
    }
    let id = format!("employment:{}:{}", stable_slug(person_id), stable_slug(company_id));
    let now = unix_time();

    let params = sql_params(&[
        SqlParam::Str(&id),
        SqlParam::Str(person_id),
        SqlParam::Str(company_id),
        SqlParam::OptStr(position_title),
        SqlParam::I64(now),
        SqlParam::I64(now),
    ]);
    sql_exec_raw(
        "INSERT INTO company_persons
            (id, person_id, company_id, position_title, is_current, is_primary, created_at, updated_at)
        VALUES (?, ?, ?, ?, 1, 1, ?, ?)
        ON CONFLICT(person_id, company_id) WHERE is_current = 1
        DO UPDATE SET position_title = COALESCE(excluded.position_title, company_persons.position_title), updated_at = excluded.updated_at",
        &params,
    )?;

    let update_params = sql_params(&[
        SqlParam::Str(company_id),
        SqlParam::OptStr(position_title),
        SqlParam::I64(now),
        SqlParam::Str(person_id),
    ]);
    sql_exec_raw(
        "UPDATE persons
        SET current_employer_company_id = ?, current_position_in_company = COALESCE(?, current_position_in_company), updated_at = ?
        WHERE id = ?",
        &update_params,
    )?;

    Ok(serde_json::json!({
        "id": id,
        "person_id": person_id,
        "company_id": company_id,
        "position_title": position_title
    }))
}

fn find_company(params: &JsonValue) -> Result<Option<JsonValue>, String> {
    if let Some(nip) = optional_digits(params, "nip") {
        return query_company_by_field("nip", &nip);
    }
    if let Some(regon) = optional_digits(params, "regon") {
        return query_company_by_field("regon", &regon);
    }
    if let Some(name) = optional_string(params, "name") {
        return query_company_by_field("display_name", &display_name(&name));
    }
    Ok(None)
}

fn find_person(params: &JsonValue) -> Result<Option<JsonValue>, String> {
    if let Some(email) = optional_string(params, "email") {
        let normalized = email.trim().to_lowercase();
        return query_person_by_field("email_primary", &normalized);
    }
    let (_, _, full_name) = person_names(params)?;
    query_person_by_field("full_name", &full_name)
}

// =============================================================================
// Data access - SQL queries
// =============================================================================

fn search_companies(query: &str, limit: i64) -> Result<Vec<JsonValue>, String> {
    let like = format!("%{}%", query.trim());
    let params = sql_params(&[
        SqlParam::Str(&like),
        SqlParam::Str(&like),
        SqlParam::Str(&like),
        SqlParam::Str(&like),
        SqlParam::I64(limit),
    ]);
    let rows = sql_query_raw(
        "SELECT id, name, display_name, nip, regon, address_city, address_street, website, industry,
            CASE WHEN checking = 1 THEN 'checking' ELSE verification END, credit_limit, payment_days
        FROM companies
        WHERE is_active = 1 AND (? = '%%' OR name LIKE ? OR nip LIKE ? OR regon LIKE ?)
        ORDER BY display_name
        LIMIT ?",
        &params,
    )?;
    Ok(rows.iter().map(|r| company_search_row(r)).collect())
}

fn search_persons(query: &str, limit: i64) -> Result<Vec<JsonValue>, String> {
    let like = format!("%{}%", query.trim());
    let params = sql_params(&[
        SqlParam::Str(&like),
        SqlParam::Str(&like),
        SqlParam::Str(&like),
        SqlParam::Str(&like),
        SqlParam::I64(limit),
    ]);
    let rows = sql_query_raw(
        "SELECT p.id, p.full_name, p.email_primary, p.phone_primary, p.current_position_in_company,
            p.current_employer_company_id, c.display_name
        FROM persons p
        LEFT JOIN companies c ON c.id = p.current_employer_company_id
        WHERE p.is_active = 1 AND (? = '%%' OR p.full_name LIKE ? OR p.email_primary LIKE ? OR p.current_position_in_company LIKE ?)
        ORDER BY p.full_name
        LIMIT ?",
        &params,
    )?;
    Ok(rows.iter().map(|r| person_search_row(r)).collect())
}

fn get_company_by_id(id: &str) -> Result<Option<JsonValue>, String> {
    let params = sql_params(&[SqlParam::Str(id)]);
    let row = sql_query_one_raw(
        "SELECT id, name, display_name, nip, regon, krs, vat_id, address_street, address_city,
            address_postal, address_country, website, phone_main, email_main, industry,
            size_employees, parent_company_id, parent_share_pct, is_active, created_at, updated_at, source,
            CASE WHEN checking = 1 THEN 'checking' ELSE verification END, credit_limit, payment_days
        FROM companies WHERE id = ?",
        &params,
    )?;
    Ok(row.as_ref().map(|r| company_full_row(r)))
}

fn get_person_by_id(id: &str) -> Result<Option<JsonValue>, String> {
    let params = sql_params(&[SqlParam::Str(id)]);
    let row = sql_query_one_raw(
        "SELECT p.id, p.first_name, p.last_name, p.full_name, p.email_primary, p.phone_primary,
            p.linkedin_url, p.kind, p.user_id, p.current_employer_company_id, c.display_name,
            p.current_position_in_company, p.language, p.rodo_consent_at, p.notes, p.is_active,
            p.created_at, p.updated_at, p.source
        FROM persons p
        LEFT JOIN companies c ON c.id = p.current_employer_company_id
        WHERE p.id = ?",
        &params,
    )?;
    Ok(row.as_ref().map(|r| person_full_row(r)))
}

fn query_company_by_field(field: &str, value: &str) -> Result<Option<JsonValue>, String> {
    let query = match field {
        "nip" => "SELECT id FROM companies WHERE nip = ? LIMIT 1",
        "regon" => "SELECT id FROM companies WHERE regon = ? LIMIT 1",
        "display_name" => "SELECT id FROM companies WHERE display_name = ? LIMIT 1",
        _ => return Err("Niepoprawne pole wyszukiwania firmy".to_string()),
    };
    let params = sql_params(&[SqlParam::Str(value)]);
    let row = sql_query_one_raw(query, &params)?;
    match row.and_then(|r| row_str(&r, 0)) {
        Some(id) => get_company_by_id(&id),
        None => Ok(None),
    }
}

fn query_person_by_field(field: &str, value: &str) -> Result<Option<JsonValue>, String> {
    let query = match field {
        "email_primary" => "SELECT id FROM persons WHERE email_primary = ? LIMIT 1",
        "full_name" => "SELECT id FROM persons WHERE full_name = ? LIMIT 1",
        _ => return Err("Niepoprawne pole wyszukiwania osoby".to_string()),
    };
    let params = sql_params(&[SqlParam::Str(value)]);
    let row = sql_query_one_raw(query, &params)?;
    match row.and_then(|r| row_str(&r, 0)) {
        Some(id) => get_person_by_id(&id),
        None => Ok(None),
    }
}

fn first_company_id() -> Result<Option<String>, String> {
    let row = sql_query_one_raw(
        "SELECT id FROM companies WHERE is_active = 1 ORDER BY updated_at DESC LIMIT 1",
        &[],
    )?;
    Ok(row.and_then(|r| row_str(&r, 0)))
}

fn list_persons_for_company(company_id: &str, current_only: bool) -> Result<Vec<JsonValue>, String> {
    let params = sql_params(&[SqlParam::Str(company_id)]);
    let query = if current_only {
        "SELECT p.id, p.full_name, p.email_primary, p.phone_primary, cp.position_title, cp.department,
            cp.is_current, p.current_position_in_company
        FROM company_persons cp
        JOIN persons p ON p.id = cp.person_id
        WHERE cp.company_id = ? AND cp.is_current = 1
        ORDER BY p.full_name"
    } else {
        "SELECT p.id, p.full_name, p.email_primary, p.phone_primary, cp.position_title, cp.department,
            cp.is_current, p.current_position_in_company
        FROM company_persons cp
        JOIN persons p ON p.id = cp.person_id
        WHERE cp.company_id = ?
        ORDER BY cp.is_current DESC, p.full_name"
    };
    let rows = sql_query_raw(query, &params)?;
    Ok(rows.iter().map(|r| company_person_row(r)).collect())
}

fn relations_for_person(person_id: &str) -> Result<Vec<JsonValue>, String> {
    let params = sql_params(&[SqlParam::Str(person_id), SqlParam::Str(person_id)]);
    let rows = sql_query_raw(
        "SELECT r.id, r.source_person_id, sp.full_name, r.target_person_id, tp.full_name,
            r.company_id, c.display_name, r.relation_type, r.strength, r.evidence
        FROM person_relations r
        JOIN persons sp ON sp.id = r.source_person_id
        JOIN persons tp ON tp.id = r.target_person_id
        LEFT JOIN companies c ON c.id = r.company_id
        WHERE r.source_person_id = ? OR r.target_person_id = ?
        ORDER BY r.relation_type, sp.full_name, tp.full_name",
        &params,
    )?;
    Ok(rows.iter().map(|r| relation_row(r)).collect())
}

fn company_group(company_id: &str) -> Result<JsonValue, String> {
    let params = sql_params(&[SqlParam::Str(company_id), SqlParam::Str(company_id)]);
    let rows = sql_query_raw(
        "SELECT id, display_name, parent_company_id, parent_share_pct
        FROM companies
        WHERE id = ? OR parent_company_id = ?
        ORDER BY parent_company_id IS NOT NULL, display_name",
        &params,
    )?;
    Ok(serde_json::json!({
        "nodes": rows.iter().map(|r| company_group_row(r)).collect::<Vec<_>>()
    }))
}

fn relationship_map_for_company(company_id: &str) -> Result<JsonValue, String> {
    let persons = list_persons_for_company(company_id, true)?;
    let params = sql_params(&[SqlParam::Str(company_id)]);
    let rel_rows = sql_query_raw(
        "SELECT r.id, r.source_person_id, sp.full_name, r.target_person_id, tp.full_name,
            r.company_id, c.display_name, r.relation_type, r.strength, r.evidence
        FROM person_relations r
        JOIN persons sp ON sp.id = r.source_person_id
        JOIN persons tp ON tp.id = r.target_person_id
        LEFT JOIN companies c ON c.id = r.company_id
        WHERE r.company_id = ?
        ORDER BY r.relation_type",
        &params,
    )?;
    let edges: Vec<JsonValue> = rel_rows.iter().map(|r| relation_row(r)).collect();
    Ok(serde_json::json!({
        "scope": "company",
        "company_id": company_id,
        "nodes": persons,
        "edges": edges
    }))
}

fn relationship_map_for_person(person_id: &str) -> Result<JsonValue, String> {
    let person = get_person_by_id(person_id)?.ok_or_else(|| "Osoba nie istnieje".to_string())?;
    let relations = relations_for_person(person_id)?;
    Ok(serde_json::json!({
        "scope": "person",
        "person": person,
        "edges": relations
    }))
}

fn count_table(table: &str) -> Result<i64, String> {
    let query = match table {
        "companies" => "SELECT COUNT(*) FROM companies",
        "persons" => "SELECT COUNT(*) FROM persons",
        "person_relations" => "SELECT COUNT(*) FROM person_relations",
        _ => return Err("Niepoprawna tabela statystyk".to_string()),
    };
    let row = sql_query_one_raw(query, &[])?;
    Ok(row.and_then(|r| row_i64(&r, 0)).unwrap_or(0))
}

// =============================================================================
// HTTP lookup - MF VAT API
// =============================================================================

fn lookup_company_from_params(params: &JsonValue) -> Result<JsonValue, String> {
    let date = read_date(params);
    if let Some(nip) = optional_digits(params, "nip") {
        if nip.len() != 10 {
            return Err("NIP musi mieć 10 cyfr".to_string());
        }
        return lookup_single("nip", &nip, &date);
    }
    if let Some(regon) = optional_digits(params, "regon") {
        if regon.len() != 9 && regon.len() != 14 {
            return Err("REGON musi mieć 9 albo 14 cyfr".to_string());
        }
        return lookup_single("regon", &regon, &date);
    }
    Err("Wymagany nip albo regon".to_string())
}

fn lookup_single(kind: &str, identifier: &str, date: &str) -> Result<JsonValue, String> {
    let url = format!("{}/{}/{}?date={}", BASE_API, kind, identifier, date);
    let raw_body = http_get_request(&url)?;
    let raw: JsonValue = serde_json::from_str(&raw_body)
        .map_err(|e| format!("Niepoprawna odpowiedź JSON MF: {}", e))?;
    let result = raw.get("result").cloned().unwrap_or_else(|| serde_json::json!({}));
    let subject = result.get("subject").cloned().unwrap_or(JsonValue::Null);
    if subject.is_null() {
        return Ok(serde_json::json!({
            "ok": true,
            "online": true,
            "cached": false,
            "found": false,
            "date": date,
            "request_id": string_at(&result, "requestId"),
            "raw": raw
        }));
    }
    Ok(serde_json::json!({
        "ok": true,
        "online": true,
        "cached": false,
        "found": true,
        "date": date,
        "request_id": string_at(&result, "requestId"),
        "company": normalize_mf_subject(&subject),
        "raw": raw
    }))
}

fn normalize_mf_subject(subject: &JsonValue) -> JsonValue {
    let address = string_at(subject, "workingAddress")
        .or_else(|| string_at(subject, "residenceAddress"));
    serde_json::json!({
        "name": string_at(subject, "name"),
        "display_name": string_at(subject, "name").map(|v| display_name(&v)),
        "nip": string_at(subject, "nip").map(|v| digits_only(&v)),
        "regon": string_at(subject, "regon").map(|v| digits_only(&v)),
        "krs": string_at(subject, "krs").map(|v| digits_only(&v)),
        "address_street": address,
        "address_country": "PL",
        "source": "mf_vat_whitelist"
    })
}

// =============================================================================
// Row mappers
// =============================================================================

fn company_search_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "kind": "company",
        "name": row.get(1),
        "display_name": row.get(2),
        "nip": row.get(3),
        "regon": row.get(4),
        "address_city": row.get(5),
        "address_street": row.get(6),
        "website": row.get(7),
        "industry": row.get(8),
        "check": row.get(9),
        "credit_limit": row.get(10),
        "payment_days": row.get(11)
    })
}

fn person_search_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "kind": "person",
        "full_name": row.get(1),
        "email_primary": row.get(2),
        "phone_primary": row.get(3),
        "position_title": row.get(4),
        "company_id": row.get(5),
        "company_display_name": row.get(6)
    })
}

fn company_full_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "kind": "company",
        "name": row.get(1),
        "display_name": row.get(2),
        "nip": row.get(3),
        "regon": row.get(4),
        "krs": row.get(5),
        "vat_id": row.get(6),
        "address_street": row.get(7),
        "address_city": row.get(8),
        "address_postal": row.get(9),
        "address_country": row.get(10),
        "website": row.get(11),
        "phone_main": row.get(12),
        "email_main": row.get(13),
        "industry": row.get(14),
        "size_employees": row.get(15),
        "parent_company_id": row.get(16),
        "parent_share_pct": row.get(17),
        "is_active": row.get(18),
        "created_at": row.get(19),
        "updated_at": row.get(20),
        "source": row.get(21),
        "check": row.get(22),
        "credit_limit": row.get(23),
        "payment_days": row.get(24)
    })
}

fn person_full_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "kind": "person",
        "first_name": row.get(1),
        "last_name": row.get(2),
        "full_name": row.get(3),
        "email_primary": row.get(4),
        "phone_primary": row.get(5),
        "linkedin_url": row.get(6),
        "person_kind": row.get(7),
        "user_id": row.get(8),
        "current_employer_company_id": row.get(9),
        "current_employer_display_name": row.get(10),
        "current_position_in_company": row.get(11),
        "language": row.get(12),
        "rodo_consent_at": row.get(13),
        "notes": row.get(14),
        "is_active": row.get(15),
        "created_at": row.get(16),
        "updated_at": row.get(17),
        "source": row.get(18)
    })
}

fn company_person_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "kind": "person",
        "full_name": row.get(1),
        "email_primary": row.get(2),
        "phone_primary": row.get(3),
        "position_title": row.get(4).or(row.get(7)),
        "department": row.get(5),
        "is_current": row.get(6)
    })
}

fn relation_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "source_person_id": row.get(1),
        "source_person_name": row.get(2),
        "target_person_id": row.get(3),
        "target_person_name": row.get(4),
        "company_id": row.get(5),
        "company_display_name": row.get(6),
        "relation_type": row.get(7),
        "strength": row.get(8),
        "evidence": row.get(9)
    })
}

fn company_group_row(row: &Vec<JsonValue>) -> JsonValue {
    serde_json::json!({
        "id": row.get(0),
        "display_name": row.get(1),
        "parent_company_id": row.get(2),
        "parent_share_pct": row.get(3)
    })
}

// =============================================================================
// Host function wrappers
// =============================================================================

fn log(msg: &str) {
    unsafe { log_info(msg.as_ptr() as i32, msg.len() as i32); }
}

fn log_warning(msg: &str) {
    unsafe { log_warn(msg.as_ptr() as i32, msg.len() as i32); }
}


fn http_get_request(url: &str) -> Result<String, String> {
    let response = tentaflow_addon_sdk::http_get(url).map_err(|e| e.to_string())?;
    if let Some(error) = response.error {
        return Err(error);
    }
    if !(200..300).contains(&response.status) {
        return Err(format!("HTTP status {}", response.status));
    }
    String::from_utf8(response.body).map_err(|_| "HTTP response not valid UTF-8".to_string())
}

fn generate(prompt: &str) -> Result<String, String> {
    tentaflow_addon_sdk::generate(prompt).map_err(|e| e.to_string())
}

// =============================================================================
// SQL host function wrappers
// =============================================================================

#[derive(Clone)]
enum SqlParam<'a> {
    Str(&'a str),
    OptStr(Option<&'a str>),
    I64(i64),
    OptI64(Option<i64>),
    OptF64(Option<f64>),
}

/// CBOR params of the sql_* host functions (`tentaflow_sdk_spec::protocol::sql`).
fn sql_params(items: &[SqlParam]) -> Vec<u8> {
    let values: Vec<SqlValue> = items.iter().map(|p| match p {
        SqlParam::Str(s) | SqlParam::OptStr(Some(s)) => SqlValue::String(s.to_string()),
        SqlParam::I64(v) | SqlParam::OptI64(Some(v)) => SqlValue::I64(*v),
        SqlParam::OptF64(Some(v)) => SqlValue::F64(*v),
        SqlParam::OptStr(None) | SqlParam::OptI64(None) | SqlParam::OptF64(None) => SqlValue::Null,
    }).collect();
    minicbor::to_vec(&values).unwrap_or_default()
}

/// A result cell as the JSON value the tool replies carry.
fn cell_to_json(cell: SqlValue) -> JsonValue {
    match cell {
        SqlValue::Null | SqlValue::Bytes(_) => JsonValue::Null,
        SqlValue::Bool(b) => JsonValue::Bool(b),
        SqlValue::I64(v) => JsonValue::from(v),
        SqlValue::F64(v) => JsonValue::from(v),
        SqlValue::String(s) => JsonValue::String(s),
    }
}

fn sql_exec_raw(query: &str, params: &[u8]) -> Result<(), String> {
    let mut buf = vec![0u8; 256];
    let mut out_len: i32 = 0;

    let rc = unsafe {
        sql_exec_v1(
            query.as_ptr() as i32, query.len() as i32,
            params.as_ptr() as i32, params.len() as i32,
            buf.as_mut_ptr() as i32, buf.len() as i32,
            &mut out_len as *mut i32 as i32,
        )
    };

    if rc != 0 {
        return Err(format!("SQL exec error, code={}", rc));
    }
    Ok(())
}

fn sql_query_raw(query: &str, params: &[u8]) -> Result<Vec<Vec<JsonValue>>, String> {
    let mut buf = vec![0u8; SQL_BUF_SIZE];
    let mut out_len: i32 = 0;

    let rc = unsafe {
        sql_query_v1(
            query.as_ptr() as i32, query.len() as i32,
            params.as_ptr() as i32, params.len() as i32,
            buf.as_mut_ptr() as i32, buf.len() as i32,
            &mut out_len as *mut i32 as i32,
        )
    };

    if rc != 0 {
        return Err(format!("SQL query error, code={}", rc));
    }
    if out_len < 0 || out_len as usize > buf.len() {
        return Err("SQL response length out of range".to_string());
    }

    let reply: SqlQueryOutput = minicbor::decode(&buf[..out_len as usize])
        .map_err(|e| format!("SQL response parse error: {}", e))?;
    Ok(reply
        .rows
        .into_iter()
        .map(|row| row.into_iter().map(cell_to_json).collect())
        .collect())
}

fn sql_query_one_raw(query: &str, params: &[u8]) -> Result<Option<Vec<JsonValue>>, String> {
    let mut buf = vec![0u8; SQL_BUF_SIZE];
    let mut out_len: i32 = 0;

    let rc = unsafe {
        sql_query_one_v1(
            query.as_ptr() as i32, query.len() as i32,
            params.as_ptr() as i32, params.len() as i32,
            buf.as_mut_ptr() as i32, buf.len() as i32,
            &mut out_len as *mut i32 as i32,
        )
    };

    if rc != 0 {
        return Err(format!("SQL query_one error, code={}", rc));
    }
    if out_len < 0 || out_len as usize > buf.len() {
        return Err("SQL response length out of range".to_string());
    }

    let reply: SqlQueryOneOutput = minicbor::decode(&buf[..out_len as usize])
        .map_err(|e| format!("SQL response parse error: {}", e))?;
    Ok(reply.row.map(|row| row.into_iter().map(cell_to_json).collect()))
}

fn row_str(row: &Vec<JsonValue>, index: usize) -> Option<String> {
    row.get(index).and_then(JsonValue::as_str).map(|s| s.to_string())
}

fn row_i64(row: &Vec<JsonValue>, index: usize) -> Option<i64> {
    row.get(index).and_then(JsonValue::as_i64)
}

// =============================================================================
// Utility functions
// =============================================================================

fn person_names(input: &JsonValue) -> Result<(String, String, String), String> {
    let full = optional_string(input, "full_name");
    let first = optional_string(input, "first_name");
    let last = optional_string(input, "last_name");
    match (first, last, full) {
        (Some(first_name), Some(last_name), _) => {
            let full_name = format!("{} {}", first_name, last_name).trim().to_string();
            Ok((first_name, last_name, full_name))
        }
        (first_name, last_name, Some(full_name)) => {
            let (parsed_first, parsed_last) = split_full_name(&full_name);
            Ok((
                first_name.unwrap_or(parsed_first),
                last_name.unwrap_or(parsed_last),
                full_name,
            ))
        }
        _ => Err("Wymagane full_name albo first_name i last_name".to_string()),
    }
}

fn split_full_name(full_name: &str) -> (String, String) {
    let mut parts = full_name.split_whitespace();
    let first = parts.next().unwrap_or("").to_string();
    let last = parts.collect::<Vec<_>>().join(" ");
    (first, last)
}

fn company_id(name: &str, nip: Option<&str>, regon: Option<&str>) -> String {
    if let Some(v) = nip {
        return format!("company:nip:{}", v);
    }
    if let Some(v) = regon {
        return format!("company:regon:{}", v);
    }
    format!("company:name:{}", stable_slug(name))
}

fn person_id(full_name: &str, email: Option<&str>) -> String {
    if let Some(v) = email {
        return format!("person:email:{}", stable_slug(v));
    }
    format!("person:name:{}", stable_slug(full_name))
}

fn display_name(name: &str) -> String {
    let trimmed = name.trim();
    let without_suffix = trimmed
        .replace(" SPOLKA Z OGRANICZONA ODPOWIEDZIALNOSCIA", "")
        .replace(" SP. Z O.O.", "")
        .replace(" S.A.", "")
        .replace(" SA", "");
    if without_suffix.trim().is_empty() {
        trimmed.to_string()
    } else {
        without_suffix.trim().to_string()
    }
}

fn stable_slug(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn optional_string(params: &JsonValue, key: &str) -> Option<String> {
    params.get(key)
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

fn required_string(params: &JsonValue, key: &str) -> Result<String, String> {
    optional_string(params, key).ok_or_else(|| format!("Parametr {} jest wymagany", key))
}

fn optional_digits(params: &JsonValue, key: &str) -> Option<String> {
    optional_string(params, key)
        .map(|v| digits_only(&v))
        .filter(|v| !v.is_empty())
}

fn optional_i64(params: &JsonValue, key: &str) -> Option<i64> {
    params.get(key).and_then(JsonValue::as_i64)
}

fn optional_f64(params: &JsonValue, key: &str) -> Option<f64> {
    params.get(key).and_then(JsonValue::as_f64)
}

fn read_limit(params: &JsonValue) -> i64 {
    params.get("limit")
        .and_then(JsonValue::as_i64)
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT)
}

fn read_date(params: &JsonValue) -> String {
    optional_string(params, "date").unwrap_or_else(current_utc_date)
}

fn current_utc_date() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    civil_from_days(days)
}

fn civil_from_days(days_since_epoch: i64) -> String {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{:04}-{:02}-{:02}", year, m, d)
}

fn digits_only(value: &str) -> String {
    value.chars().filter(|c| c.is_ascii_digit()).collect()
}

fn unix_time() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn string_at(value: &JsonValue, key: &str) -> Option<String> {
    value.get(key)
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

fn json_str(value: &JsonValue, key: &str) -> Option<String> {
    value.get(key)
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

fn compact_json(value: &JsonValue) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string())
}

fn json_error(message: impl Into<String>) -> JsonValue {
    serde_json::json!({"ok": false, "error": message.into()})
}

// =============================================================================
// Guest memory I/O
// =============================================================================

fn read_guest_string(ptr: i32, len: i32) -> String {
    if len <= 0 {
        return String::new();
    }
    let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    String::from_utf8_lossy(slice).into_owned()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_only_removes_formatting() {
        assert_eq!(digits_only("PL 734-286-71-48"), "7342867148");
    }

    #[test]
    fn stable_slug_is_deterministic() {
        assert_eq!(stable_slug("Jan Kowalski / CFO"), "jan-kowalski-cfo");
    }

    #[test]
    fn split_full_name_keeps_compound_last_name() {
        assert_eq!(
            split_full_name("Anna Maria Kowalska"),
            ("Anna".to_string(), "Maria Kowalska".to_string())
        );
    }

    #[test]
    fn civil_date_for_unix_epoch() {
        assert_eq!(civil_from_days(0), "1970-01-01");
    }

    #[test]
    fn display_name_strips_legal_form() {
        assert_eq!(display_name("ACME SP. Z O.O."), "ACME");
        assert_eq!(display_name("BETA S.A."), "BETA");
    }
}
