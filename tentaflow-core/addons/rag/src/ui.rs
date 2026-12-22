// =============================================================================
// Plik: addons/rag/src/ui.rs
// Opis: Pelne GUI addona RAG (MemGraphRAG) przez binarny protokol CBOR (sdk-runtime).
//       Panel `main` jako Split (sidebar baz wiedzy | workspace czat-first). Sidebar
//       to klikalne karty kolekcji; workspace to naglowek bazy + NavTabs (Czat,
//       Dokumenty, Graf, Konflikty). Komponenty emitowane DEKLARATYWNIE typami SDK
//       (tentaflow_sdk_spec::protocol::ui::*); zero HTML/JS. Akcje UI (Handler ->
//       action_id) wracaja do hosta jako tool "ui.main.<action>", a host wola
//       crate::ui::handle_ui_action, ktory uderza w read/write tooly z lib.rs i
//       odswieza panel przez SlotContent / StatePatch. Sidebar i workspace to dwa
//       osobne sloty (Split renderuje puste data-slot-id, tresc kazdego idzie
//       osobnym SlotContent). Historia czatu zyje w KV (`chat_log:{collection_id}`),
//       bo addon nie czyta stanu panelu hosta - dymki buduje z KV przy renderze.
//       Every user-visible text is a `BindRef::I18n` key of `i18n/<locale>.json`,
//       resolved by the browser in the viewer's locale; data (names, answers,
//       excerpts, status codes) stays literal.
// =============================================================================

use serde_json::{json, Value as JsonValue};

use tentaflow_addon_sdk::{log, ui_v1};
use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::a11y::{Accessibility, EventKind, Visibility};
use tentaflow_sdk_spec::protocol::ui::actions::Button;
use tentaflow_sdk_spec::protocol::ui::bind::{BindRef, PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::component::{Component, HandlerMap, TestId};
use tentaflow_sdk_spec::protocol::ui::data::tables::List;
use tentaflow_sdk_spec::protocol::ui::data::{Avatar, Badge, Heading, Markdown, Table, Tag, Text};
use tentaflow_sdk_spec::protocol::ui::form::{FileInput, Input, Select, Textarea};
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, FailurePolicy, Handler};
use tentaflow_sdk_spec::protocol::ui::icon_name::IconName;
use tentaflow_sdk_spec::protocol::ui::inline::{
    AvatarRef, BorderToken, DimensionToken, I18nArg, IconRef, NavTab, SelectOption, SelectValue,
    SplitSize, TableColumn, TableColumnWidth,
};
use tentaflow_sdk_spec::protocol::ui::layout::{
    Box, Card, Cluster, Divider, NavTabs, ScrollContainer, SectionCard, Split, Stack,
};
use tentaflow_sdk_spec::protocol::ui::molecules::EmptyState;
use tentaflow_sdk_spec::protocol::ui::panel::{PanelShell, TemplateDecl};
use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
use tentaflow_sdk_spec::protocol::ui::slot::{
    CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility, StateEntry,
};
use tentaflow_sdk_spec::protocol::ui::slot_msg::SlotContent;
use tentaflow_sdk_spec::protocol::ui::tokens::{
    AvatarShape, AvatarSize, BackgroundToken, BadgeVariant, ButtonSize, ButtonVariant, CardVariant,
    ColumnRender, Density, DividerOrientation, DividerVariant, EmptyStateVariant, FlexAlign,
    FlexJustify, InputSize, InputType, LinkTarget, MarkdownFeature, NavTabsVariant, RadiusToken,
    ScrollOrientation, ShadowToken, Spacing, TableSelectMode, TableVariant, TagSize, TextAlign,
    TextStyle, Tone,
};
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiPayload;
use tentaflow_sdk_spec::protocol::value::Value as CborValue;

// =============================================================================
// Stale i identyfikatory
// =============================================================================

pub const ADDON_ID: &str = "rag";
pub const PANEL_ID: &str = "main";
/// Slot sidebara (lista baz wiedzy) Splitu shellu.
const SLOT_SIDEBAR: &str = "sidebar";
/// Slot workspace (naglowek bazy + zakladki) Splitu shellu.
const SLOT_WORKSPACE: &str = "workspace";
pub const DEFAULT_TAB: &str = "chat";

// Zakladki workspace (NavTabs). Kolekcje nie ma juz zakladki - ich role pelni sidebar.
const TAB_DOCUMENTS: &str = "documents";
const TAB_CHAT: &str = "chat";
const TAB_GRAPH: &str = "graph";
const TAB_CONFLICTS: &str = "conflicts";

// Sciezki stanu panelu (StatePath::Key). Tabele czytaja wiersze z *_rows; pola
// formularzy bind-uja sie do *_input; wybrana kolekcja steruje workspace.
const SP_ACTIVE_TAB: &str = "active_tab";
const SP_NEW_COLLECTION: &str = "new_collection_name";
const SP_SIDEBAR_SEARCH: &str = "sidebar_search";
const SP_CREATE_OPEN: &str = "create_open";
const SP_SELECTED_COLLECTION: &str = "selected_collection";
const SP_SELECTED_COLLECTION_NAME: &str = "selected_collection_name";
const SP_WS_DOCCOUNT: &str = "ws_doc_count";
const SP_DOCUMENT_ROWS: &str = "document_rows";
/// Counts of the collection's ingest (`total`, `ingested`, `pending`,
/// `failed`, `graph_partial`) and which of the two texts shows (`ready` /
/// `missing`).
const SP_INGEST_SUMMARY: &str = "ingest_summary";
const SP_CHAT_INPUT: &str = "chat_input";
const SP_CHAT_MESSAGES: &str = "chat_messages";
/// Answer of the question in flight: Core writes the streamed text here and
/// holds `SP_ASK_STREAMING` true until the stream ends.
const SP_ASK_ANSWER: &str = "ask_answer";
const SP_ASK_STREAMING: &str = "ask_streaming";
const SP_GRAPH_QUERY: &str = "graph_query";
/// Name of the explored entity; `SP_GRAPH_CENTER_SHOWN` shows its line.
const SP_GRAPH_CENTER: &str = "graph_center";
const SP_GRAPH_CENTER_SHOWN: &str = "graph_center_shown";
const SP_NEIGHBOR_ROWS: &str = "neighbor_rows";
const SP_FACT_ROWS: &str = "fact_rows";
const SP_CONFLICT_STATUS: &str = "conflict_status_filter";
const SP_CONFLICT_ROWS: &str = "conflict_rows";
/// The conflict opened in the detail section (`conflict_detail_state`).
const SP_CONFLICT_DETAIL: &str = "conflict_detail";
/// One boolean per status line message (`Status::flag`), true for the one shown.
const SP_STATUS: &str = "status";
/// Arguments of the shown status message, by name.
const SP_STATUS_ARGS: &str = "status_args";

/// Template of a document row's graph cell (`custom_template` column).
const TEMPLATE_DOC_GRAPH: &str = "doc-graph-flag";
/// Template of one fact of the opened conflict.
const TEMPLATE_CONFLICT_MEMBER: &str = "conflict-member";

// `data-testid`s of the ask flow, for browser tests.
const TEST_QUESTION_INPUT: &str = "rag-question-input";
const TEST_ASK_BUTTON: &str = "rag-ask";
/// The answer streaming in, until its completion keeps it in the history.
const TEST_ANSWER_LIVE: &str = "rag-answer-live";
/// Text of a kept answer (every bubble; the last one is the newest).
const TEST_ANSWER: &str = "rag-answer";
const TEST_SOURCES_TITLE: &str = "rag-sources-title";
const TEST_SOURCES: &str = "rag-sources";
/// Sciezka stanu panelu wiazaca Select przelacznika "Baza grafowa" w zakladce Kolekcje.
/// Wartosc "1"/"0" (string) odzwierciedla aktualny config instancji (graph_enabled).
const SP_GRAPH_ENABLED: &str = "graph_enabled_toggle";

// =============================================================================
// Call context (panel epoch and user of the call in progress)
// =============================================================================

/// Panel epoch of the call in progress. Every browser tab has its own epoch and
/// one pooled instance serves them all, so this is set at the start of EVERY
/// UI call (panel open, action) from what the host passed, never carried over
/// from an earlier call. State revisions are the host's to assign.
static mut PANEL_EPOCH: u64 = 0;

/// Tozsamosc uzytkownika biezacego wywolania (z request JSON `user_id`, ktore host
/// nadaje per-call w `call_tool`). Instancja WASM jest pulowana per-(addon,user),
/// ale KV hosta jest scope'owane TYLKO po addon_id - wiec bez tego pola wartosci
/// pol formularza przeciekalyby miedzy userami/sesjami tej samej instancji. Trzymane
/// jako String, bo `on_request` ustawia je na poczatku kazdego wywolania UI.
static mut SESSION_USER_ID: Option<String> = None;

fn panel_epoch() -> u64 {
    unsafe { PANEL_EPOCH }
}

/// Ustawia tozsamosc usera dla biezacego wywolania UI. Wolane z `handle_ui_action`
/// na poczatku kazdej akcji (host przekazuje `user_id` w request JSON). Pusty/None
/// => sesja anonimowa (klucz "anon"), zeby nie kolidowac z realnymi userami.
pub fn set_session_user(user_id: Option<&str>) {
    let normalized = user_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // Zapis przez surowy wskaznik (bez tworzenia &mut do static mut - unika UB i
    // lintu static_mut_refs); WASM addon jest jednowatkowy w obrebie wywolania.
    unsafe {
        *std::ptr::addr_of_mut!(SESSION_USER_ID) = normalized;
    }
}

/// Identyfikator sesji do kluczowania KV pol formularza: `{user_id}:{panel_epoch}`.
/// `panel_epoch` izoluje rownolegle panele tego samego usera (np. dwie karty), a
/// `user_id` izoluje roznych userow tej samej instancji. Brak usera => "anon".
fn session_id() -> String {
    // Klon przez surowy wskaznik (bez wspoldzielonej referencji do static mut).
    let user = unsafe { (*std::ptr::addr_of!(SESSION_USER_ID)).clone() }
        .unwrap_or_else(|| "anon".to_string());
    format!("{user}:{}", panel_epoch())
}

/// Klucz KV pola formularza scope'owany na biezaca sesje panelu. Eliminuje
/// cross-session bleed: KV hosta jest per-addon, wiec sam `field` bylby wspoldzielony
/// przez wszystkich userow i wszystkie otwarcia panelu tej instancji.
fn session_key(field: &str) -> String {
    format!("f:{}:{field}", session_id())
}

/// Sets the panel epoch of the call in progress: the epoch `on_panel_open`
/// received or the host-validated `__panel_epoch` of a UI action. Field keys
/// (`session_key`) and every emitted message use it. Form fields of a closed
/// or reopened tab are not collected here: a pooled instance cannot tell
/// which other tab's epoch is dead, and deleting by the previous call's epoch
/// would wipe a live tab's fields. They sit in the `Ephemeral` tier (RAM-only,
/// oldest evicted under the per-addon cap).
pub fn set_call_epoch(epoch: u64) {
    unsafe {
        PANEL_EPOCH = epoch;
    }
}

// =============================================================================
// Wysylka CBOR
// =============================================================================

/// Sends one UI message; a refusal (tab closed meanwhile, call superseded by a
/// newer one) leaves nothing to repaint, so it is logged and dropped.
fn send_ui(payload: &UiPayload) {
    if let Err(e) = ui_v1::render(payload) {
        log::warn(&format!("rag: ui message not delivered: {e}"));
    }
}

fn state_path(key: &str) -> StatePath {
    StatePath::new(vec![PathSegment::Key(key.into())])
}

/// A path below the top-level key `parent` (`status.<flag>`): the flag is one
/// segment whatever characters it holds.
fn child_path(parent: &str, child: &str) -> StatePath {
    StatePath::new(vec![
        PathSegment::Key(parent.into()),
        PathSegment::Key(child.into()),
    ])
}

/// Data shown as is (names, answers, excerpts); UI text goes through `t`.
fn lit(text: &str) -> BindRef {
    BindRef::Literal(CborValue::Text(text.into()))
}

fn bound(key: &str) -> BindRef {
    BindRef::Bound(state_path(key))
}

fn bound_child(parent: &str, child: &str) -> BindRef {
    BindRef::Bound(child_path(parent, child))
}

/// Path relative to the item a template renders.
fn item(field: &str) -> BindRef {
    bound_child("__item", field)
}

/// Text `key` of the panel's i18n table.
fn t(key: &str) -> BindRef {
    t_with(key, Vec::new())
}

/// Text `key` with its `{name}` arguments (a literal or a path each).
fn t_with(key: &str, args: Vec<(&str, BindRef)>) -> BindRef {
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

/// Shows `c` only while `visible` resolves to true. The renderer hides an
/// element only on an explicit `false`, so every such flag is written as a
/// boolean, never left absent.
fn shown_when(mut c: Component, visible: BindRef) -> Component {
    c.visibility = Some(Visibility {
        visible: Some(visible),
        ..Visibility::default()
    });
    c
}

/// Sets `test_id` (rendered as `data-testid`) for browser tests.
fn tested(mut c: Component, test_id: &str) -> Component {
    c.test_id = TestId::new(test_id).ok();
    c
}

/// Nadaje komponentowi dostepna nazwe (ARIA label) przez pole `a11y`. Renderer
/// wymaga jej dla pol formularza bez widocznego `label` (inaczej `tf-input`/`tf-select`
/// odrzucaja caly SlotContent z bledem "without 'label' field requires a11y.label").
fn with_a11y_label(mut c: Component, label_key: &str) -> Component {
    c.a11y = Some(Accessibility {
        label: Some(t(label_key)),
        ..Accessibility::default()
    });
    c
}

// =============================================================================
// PanelShell - NavTabs (5 zakladek) + host slotu tresci
// =============================================================================

fn nav_tab(id: &str, label_key: &str) -> NavTab {
    nav_tab_locked(id, label_key, false)
}

/// Zakladka NavTabs z opcjonalnym zamkiem. Graf i Konflikty sa `locked` gdy warstwa
/// grafu jest wylaczona (czysty RAG wektorowy nie ma grafu ani konfliktow do pokazania):
/// uzytkownik widzi, ze funkcja istnieje, ale jest niedostepna do czasu zalaczenia
/// grafu w zakladce Kolekcje.
fn nav_tab_locked(id: &str, label_key: &str, locked: bool) -> NavTab {
    NavTab {
        id: id.into(),
        label: t(label_key),
        icon: None,
        badge: None,
        panel_id: None,
        locked,
    }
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

/// Handler `set-field` na zmianie wartosci pola formularza. Klik submita NIE niesie
/// wartosci inputow (eventDispatcher: params = {...handler.params, ...dom_event.detail},
/// a klik ma pusty detail), wiec jedyny dzialajacy wzorzec to controlled-by-backend:
/// kazdy Input/Textarea/Select dostaje on-change -> action `set-field`. Renderer
/// emituje `change` z detail `{value}` (form-text/select-renderer), eventDispatcher
/// dokleja `value` do params, a `field` (klucz pola) niesiemy w handler.params.
/// Backend zapisuje value w instancyjnym KV (Durable) pod kluczem pola; submit czyta
/// zebrane pola ze stanu.
fn set_field_handler(event: EventKind, field_key: &str) -> (EventKind, Handler) {
    (
        event,
        Handler::Backend {
            action_id: "set-field".into(),
            params: CborMap(vec![("field".into(), CborValue::Text(field_key.into()))]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        },
    )
}

pub fn send_panel_shell() {
    send_ui(&UiPayload::PanelShell(build_shell()));

    // Split renderuje puste sloty - wypchnij tresc obu osobnym SlotContent.
    send_sidebar();
    send_workspace(&active_tab());
}

fn build_shell() -> PanelShell {
    // Split: 22% sidebar (baz wiedzy) | 78% workspace (czat-first). Renderer zostawia
    // dwa puste data-slot-id; tresc kazdego panelu idzie osobnym SlotContent ponizej.
    let layout = Split {
        orientation: tentaflow_sdk_spec::protocol::ui::tokens::SplitOrientation::Horizontal,
        primary_size: SplitSize::Percent { value: 22.0 },
        min_primary: 220,
        max_primary: 420,
        resizable: true,
        primary_slot: SLOT_SIDEBAR.into(),
        secondary_slot: SLOT_WORKSPACE.into(),
        collapse_below: None,
        divider: None,
        grow: None,
        size_path: None,
    }
    .into_component("root")
    .expect("kodowanie Split root");

    PanelShell {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: panel_epoch(),
        layout,
        slots: vec![
            SlotDecl {
                id: SLOT_SIDEBAR.into(),
                semantics: SlotSemantics::SidePanel,
                default_state: SlotDefault::Loading,
                cache_policy: CachePolicy::None,
                visibility: SlotVisibility::Always,
                max_payload_bytes: None,
                owner: None,
            },
            SlotDecl {
                id: SLOT_WORKSPACE.into(),
                semantics: SlotSemantics::MainContent,
                default_state: SlotDefault::Loading,
                cache_policy: CachePolicy::None,
                visibility: SlotVisibility::Always,
                max_payload_bytes: None,
                owner: None,
            },
        ],
        initial_state: initial_state_entries(),
        initial_commands: vec![],
        ui: None,
        templates: vec![
            TemplateDecl {
                id: TEMPLATE_DOC_GRAPH.into(),
                root: doc_graph_template(),
            },
            TemplateDecl {
                id: TEMPLATE_CONFLICT_MEMBER.into(),
                root: conflict_member_template(),
            },
        ],
        collections: Vec::new(),
        // Core fills the table from `i18n/` for the viewer's locale.
        i18n: None,
        shortcuts: Vec::new(),
        palette: None,
        client: None,
        client_unavailable: None,
    }
}

/// Stan poczatkowy panelu - wszystkie sciezki, ktorych dotykaja bind-y/tabele,
/// musza istniec od startu (inaczej tabele renderuja sie puste, a inputy bez wartosci).
fn initial_state_entries() -> Vec<StateEntry> {
    let empty_arr = || CborValue::Array(vec![]);
    let empty_str = || CborValue::Text("".into());
    vec![
        StateEntry {
            path: state_path(SP_ACTIVE_TAB),
            value: CborValue::Text(DEFAULT_TAB.into()),
        },
        StateEntry {
            path: state_path(SP_NEW_COLLECTION),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_SIDEBAR_SEARCH),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_CREATE_OPEN),
            value: CborValue::Text("0".into()),
        },
        StateEntry {
            path: state_path(SP_SELECTED_COLLECTION),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_SELECTED_COLLECTION_NAME),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_WS_DOCCOUNT),
            value: CborValue::I64(0),
        },
        StateEntry {
            path: state_path(SP_DOCUMENT_ROWS),
            value: empty_arr(),
        },
        StateEntry {
            path: state_path(SP_INGEST_SUMMARY),
            value: cbor_from_json(&ingest_summary_state(IngestSummary::NotRead)),
        },
        StateEntry {
            path: state_path(SP_CHAT_INPUT),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_CHAT_MESSAGES),
            value: empty_arr(),
        },
        StateEntry {
            path: state_path(SP_ASK_ANSWER),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_ASK_STREAMING),
            value: CborValue::Bool(false),
        },
        StateEntry {
            path: state_path(SP_GRAPH_QUERY),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_GRAPH_CENTER),
            value: empty_str(),
        },
        StateEntry {
            path: state_path(SP_GRAPH_CENTER_SHOWN),
            value: CborValue::Bool(false),
        },
        StateEntry {
            path: state_path(SP_NEIGHBOR_ROWS),
            value: empty_arr(),
        },
        StateEntry {
            path: state_path(SP_FACT_ROWS),
            value: empty_arr(),
        },
        StateEntry {
            path: state_path(SP_CONFLICT_STATUS),
            value: CborValue::Text("open".into()),
        },
        StateEntry {
            path: state_path(SP_CONFLICT_ROWS),
            value: empty_arr(),
        },
        StateEntry {
            path: state_path(SP_CONFLICT_DETAIL),
            value: cbor_from_json(&conflict_detail_state(None)),
        },
        StateEntry {
            path: state_path(SP_STATUS),
            value: status_flags(None),
        },
        StateEntry {
            path: state_path(SP_STATUS_ARGS),
            value: CborValue::Map(Vec::new()),
        },
        StateEntry {
            path: state_path(SP_GRAPH_ENABLED),
            value: CborValue::Text(if ui_graph_enabled() { "1" } else { "0" }.into()),
        },
    ]
}

/// Aktualna zakladka workspace z KV sesji (domyslnie czat). Sterowanie nawigacja
/// trzymamy w polu sesyjnym, by re-push workspace po akcjach trafial w wlasciwy widok.
fn active_tab() -> String {
    field_value(SP_ACTIVE_TAB).unwrap_or_else(|| DEFAULT_TAB.to_string())
}

// =============================================================================
// SlotContent - sidebar + workspace (dwa osobne sloty Splitu)
// =============================================================================

/// Wypycha tresc sidebara (lista baz wiedzy). Overlay niesie pola sterowane bindami
/// (search + flaga inline-create), zeby input zachowal wartosc po re-renderze.
pub fn send_sidebar() {
    let overlay = vec![
        StateEntry {
            path: state_path(SP_SIDEBAR_SEARCH),
            value: CborValue::Text(field_value(SP_SIDEBAR_SEARCH).unwrap_or_default()),
        },
        StateEntry {
            path: state_path(SP_CREATE_OPEN),
            value: CborValue::Text(if create_open() { "1" } else { "0" }.into()),
        },
        StateEntry {
            path: state_path(SP_NEW_COLLECTION),
            value: CborValue::Text(field_value(SP_NEW_COLLECTION).unwrap_or_default()),
        },
    ];
    send_ui(&UiPayload::SlotContent(SlotContent {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: panel_epoch(),
        slot_id: SLOT_SIDEBAR.into(),
        fragment: sidebar_view(),
        state_overlay: Some(overlay),
    }));
}

/// Wypycha tresc workspace dla zadanej zakladki. Utrwala aktywna zakladke w KV sesji
/// (zrodlo prawdy dla re-pushy) i dolacza overlay danych/pol tej zakladki.
pub fn send_workspace(tab: &str) {
    set_kv(SP_ACTIVE_TAB, tab);
    let mut overlay = vec![StateEntry {
        path: state_path(SP_ACTIVE_TAB),
        value: CborValue::Text(tab.into()),
    }];
    overlay.extend(workspace_data_overlay(tab));
    overlay.extend(workspace_field_overlay(tab));

    send_ui(&UiPayload::SlotContent(SlotContent {
        addon_id: ADDON_ID.into(),
        panel_id: PANEL_ID.into(),
        panel_epoch: panel_epoch(),
        slot_id: SLOT_WORKSPACE.into(),
        fragment: workspace_view(tab),
        state_overlay: Some(overlay),
    }));
}

/// Dane (wiersze tabel) ladowane razem z fragmentem workspace - tabele czytaja je
/// ze sciezek stanu (rows_path), wiec overlay musi je dostarczyc przy renderze.
fn workspace_data_overlay(tab: &str) -> Vec<StateEntry> {
    let collection = selected_collection();
    if collection.is_empty() {
        return vec![];
    }
    match tab {
        TAB_DOCUMENTS => vec![
            StateEntry {
                path: state_path(SP_DOCUMENT_ROWS),
                value: load_document_rows(&collection),
            },
            StateEntry {
                path: state_path(SP_INGEST_SUMMARY),
                value: load_ingest_summary(&collection),
            },
        ],
        TAB_CONFLICTS => vec![StateEntry {
            path: state_path(SP_CONFLICT_ROWS),
            value: load_conflict_rows(&conflict_status_filter()),
        }],
        _ => vec![],
    }
}

/// HYDRATACJA pol formularza workspace: wstawia aktualna per-sesyjna wartosc pola (z
/// KV) do renderowanej sciezki stanu, zeby UI pokazywal to samo co backend. Naglowek
/// workspace (nazwa bazy + licznik dokumentow + przelacznik grafu) tez jest sterowany.
fn workspace_field_overlay(tab: &str) -> Vec<StateEntry> {
    let hydrate = |field: &str, default: &str| StateEntry {
        path: state_path(field),
        value: CborValue::Text(field_value(field).unwrap_or_else(|| default.to_string())),
    };
    let mut entries = vec![
        hydrate(SP_SELECTED_COLLECTION_NAME, ""),
        StateEntry {
            path: state_path(SP_WS_DOCCOUNT),
            value: CborValue::I64(stored_doc_count()),
        },
        StateEntry {
            path: state_path(SP_GRAPH_ENABLED),
            value: CborValue::Text(if ui_graph_enabled() { "1" } else { "0" }.into()),
        },
    ];
    match tab {
        TAB_CHAT => entries.push(hydrate(SP_CHAT_INPUT, "")),
        TAB_GRAPH => entries.push(hydrate(SP_GRAPH_QUERY, "")),
        TAB_CONFLICTS => entries.push(hydrate(SP_CONFLICT_STATUS, "open")),
        _ => {}
    }
    entries
}

// =============================================================================
// Sidebar - lista baz wiedzy (klikalne karty)
// =============================================================================

/// Czy panel inline-create kolekcji jest otwarty (KV sesji "1"/"0").
fn create_open() -> bool {
    field_value(SP_CREATE_OPEN)
        .map(|v| v == "1")
        .unwrap_or(false)
}

/// Filtr listy baz w sidebarze (substring, lowercase). Pusty => brak filtra.
fn sidebar_filter() -> String {
    field_value(SP_SIDEBAR_SEARCH)
        .unwrap_or_default()
        .to_lowercase()
}

/// Widok sidebara: naglowek + przycisk "Nowa", wyszukiwarka, lista kart kolekcji.
/// Karty buduje JAWNIE (Sidebar.items sa plaskie - nie obsluguja bogatych itemow).
fn sidebar_view() -> Component {
    let title = heading("sb-title", "sidebar.title");
    let mut new_btn = Button {
        variant: ButtonVariant::Ghost,
        tone: Tone::Primary,
        label: t("sidebar.new"),
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Compact,
        icon_position: None,
    }
    .into_component("sb-new")
    .expect("kodowanie Button new");
    new_btn.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::Click,
        "start-create-collection",
        ActionLane::Serial,
    )]));
    let header = cluster_between("sb-header", vec![title, new_btn]);

    let mut search = Input {
        r#type: InputType::Text,
        bind_path: state_path(SP_SIDEBAR_SEARCH),
        placeholder: Some(t("sidebar.search.placeholder")),
        label: None,
        hint: None,
        leading_icon: None,
        trailing_icon: None,
        prefix: None,
        suffix: None,
        validators: vec![],
        max_length: Some(128),
        min_length: None,
        pattern: None,
        autocomplete: None,
        input_mode: None,
        disabled: None,
        readonly: None,
        error: None,
        size: InputSize::Md,
        variant: None,
    }
    .into_component("sb-search")
    .expect("kodowanie Input search");
    // HandlerMap dopuszcza JEDEN handler na EventKind, wiec zapis wartosci i
    // re-render listy lacza sie w jedna akcje: `filter-collections` niesie `field`
    // i sam zapisuje value do KV przed przerenderowaniem sidebara.
    search.handlers = Some(HandlerMap(vec![(
        EventKind::Change,
        Handler::Backend {
            action_id: "filter-collections".into(),
            params: CborMap(vec![(
                "field".into(),
                CborValue::Text(SP_SIDEBAR_SEARCH.into()),
            )]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            // Each keystroke carries the whole filter text: the newest one is
            // all that matters.
            lane: ActionLane::Latest,
            include_state: Vec::new(),
        },
    )]));
    let search = with_a11y_label(search, "sidebar.search.label");

    let collections = list_collections_data();
    let filter = sidebar_filter();
    let selected = selected_collection();
    let graph_on = ui_graph_enabled();
    let cards: Vec<Component> = collections
        .iter()
        .filter(|c| {
            filter.is_empty()
                || c.get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&filter)
        })
        .enumerate()
        .map(|(i, c)| collection_card(i, c, &selected, graph_on))
        .collect();

    let list: Component = if cards.is_empty() {
        empty_state(
            "sb-empty",
            IconName::Database,
            "sidebar.empty.title",
            Some("sidebar.empty.message"),
            EmptyStateVariant::Compact,
            None,
        )
    } else {
        ScrollContainer {
            orientation: ScrollOrientation::Vertical,
            height: DimensionToken::Full,
            max_height: None,
            children: cards,
            sticky_header_slot: None,
            virtualize: false,
            // gap:Sm wymusza display:flex z odstepem miedzy kartami - naprawia
            // stykajace sie pionowo karty kolekcji (gola lista nie ma zadnego gapu).
            gap: Some(Spacing::Sm),
        }
        .into_component("sb-scroll")
        .expect("kodowanie ScrollContainer sidebar")
    };

    let mut children = vec![header, search, list];
    if create_open() {
        children.push(sidebar_create_card());
    }
    // Sidebar zwarty: gap:Sm (nie Md) - naglowek, search i lista trzymaja sie ciasno.
    sidebar_stack("tab-sidebar", children)
}

/// Pojedyncza klikalna karta kolekcji w sidebarze: nazwa + licznik dokumentow +
/// Badge statusu grafu. Aktywna karta (id == wybrana kolekcja) dostaje akcent.
fn collection_card(index: usize, c: &JsonValue, selected: &str, graph_on: bool) -> Component {
    let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let name = c.get("name").and_then(|v| v.as_str()).unwrap_or(id);
    let docs = c
        .get("document_count")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let active = !id.is_empty() && id == selected;

    let info = Stack {
        gap: Spacing::Xxs,
        align: FlexAlign::Start,
        children: vec![
            strong_text(&format!("cc-name-{index}"), lit(name)),
            muted_caption(
                &format!("cc-docs-{index}"),
                t_with(
                    "collection.doc_count",
                    vec![("count", BindRef::Literal(CborValue::I64(docs)))],
                ),
            ),
        ],
        padding: None,
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component(format!("cc-info-{index}"))
    .expect("kodowanie Stack card info");

    let badge = Badge {
        variant: BadgeVariant::Dot,
        tone: if graph_on {
            Tone::Success
        } else {
            Tone::Neutral
        },
        label: t(if graph_on {
            "collection.mode.graph"
        } else {
            "collection.mode.vector"
        }),
        icon: None,
        count: None,
        // Dot badge nie pokazuje liczby, ale renderer (data-stat-labels-renderer.js:495)
        // wymaga `max > 0` dla KAZDEGO wariantu Badge - stad sentinel 99.
        max: 99,
        pulse: false,
    }
    .into_component(format!("cc-badge-{index}"))
    .expect("kodowanie Badge card");

    // Wiersz karty: lewa kolumna info rosnie (box_grow), Badge zostaje staly po prawej
    // i pionowo wysrodkowany (align:Center). wrap:false (cluster_row_between) gwarantuje,
    // ze Badge nie spada pod nazwe ani sie nie lamie przy ciasnym sidebarze.
    let row = cluster_row_between(
        &format!("cc-row-{index}"),
        vec![box_grow(&format!("cc-info-grow-{index}"), info), badge],
    );

    // Aktywna karta: wypelnienie + akcent + lekki cien (wyrazny stan „selected").
    // Nieaktywna: tlo `Muted` (8% jasnosci) zamiast `Subtle` (4%, karty znikaly) -
    // powierzchnia musi byc wyczuwalna jako karta; hairline-ramka domyka ksztalt.
    let (variant, accent, shadow, border, background) = if active {
        (
            CardVariant::Filled,
            Some(Tone::Primary),
            ShadowToken::Subtle,
            BorderToken::Accent {
                tone: Tone::Primary,
            },
            BackgroundToken::Accent,
        )
    } else {
        (
            CardVariant::Outlined,
            None,
            ShadowToken::None,
            BorderToken::Hairline,
            BackgroundToken::Muted,
        )
    };
    let mut card = Card {
        variant,
        // padding:Sm zamiast Md - karta ~48-52px (gesta lista) zamiast 75px.
        padding: Spacing::Sm,
        gap: Spacing::Xs,
        radius: RadiusToken::Md,
        shadow,
        border,
        background,
        accent,
        children: vec![row],
        interactive: true,
        clickable: true,
        style: None,
    }
    .into_component(format!("cc-{index}"))
    .expect("kodowanie Card kolekcji");
    card.handlers = Some(HandlerMap(vec![(
        EventKind::Click,
        Handler::Backend {
            action_id: "open-collection".into(),
            params: CborMap(vec![("id".into(), CborValue::Text(id.into()))]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            // Selection: a newer click makes an older one moot.
            lane: ActionLane::Latest,
            include_state: Vec::new(),
        },
    )]));
    card
}

/// Inline-karta tworzenia kolekcji na dole sidebara (gdy SP_CREATE_OPEN == "1").
fn sidebar_create_card() -> Component {
    let name = text_input(
        "sb-new-name",
        SP_NEW_COLLECTION,
        None,
        "sidebar.create.placeholder",
    );
    let create = action_button(
        "sb-create-ok",
        "sidebar.create.submit",
        "create-collection",
        ButtonVariant::Primary,
        Tone::Primary,
    );
    let cancel = action_button(
        "sb-create-cancel",
        "sidebar.create.cancel",
        "cancel-create-collection",
        ButtonVariant::Ghost,
        Tone::Neutral,
    );
    let actions = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: vec![create, cancel],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("sb-create-actions")
    .expect("kodowanie Cluster create");

    Card {
        variant: CardVariant::Outlined,
        padding: Spacing::Sm,
        gap: Spacing::Sm,
        radius: RadiusToken::Md,
        shadow: ShadowToken::None,
        border: BorderToken::Thin,
        background: BackgroundToken::Subtle,
        accent: None,
        children: vec![name, actions],
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component("sb-create")
    .expect("kodowanie Card create")
}

// =============================================================================
// Workspace - naglowek bazy + NavTabs + widok aktywnej zakladki
// =============================================================================

/// Widok workspace. Bez wybranej bazy => EmptyState zachecajacy do wyboru/utworzenia.
/// Z baza => naglowek (nazwa + licznik + przelacznik grafu + usun) + NavTabs + tresc.
fn workspace_view(tab: &str) -> Component {
    if selected_collection().is_empty() {
        let new_btn = action_button(
            "ws-empty-new",
            "workspace.empty.new",
            "start-create-collection",
            ButtonVariant::Primary,
            Tone::Primary,
        );
        // Default (nie Illustrated) - mniej pustej przestrzeni, zwarty stos
        // ikona+tytul+podtytul+CTA wysrodkowany przez sam komponent EmptyState.
        return empty_state(
            "ws-empty",
            IconName::Database,
            "workspace.empty.title",
            Some("workspace.empty.message"),
            EmptyStateVariant::Default,
            Some(new_btn),
        );
    }

    let header = workspace_header();
    let divider = Divider {
        orientation: DividerOrientation::Horizontal,
        variant: DividerVariant::Subtle,
        spacing: Spacing::Sm,
        label: None,
    }
    .into_component("ws-divider")
    .expect("kodowanie Divider");
    let nav = workspace_nav(tab);
    let content = match tab {
        TAB_DOCUMENTS => documents_tab(),
        TAB_GRAPH => graph_tab(),
        TAB_CONFLICTS => conflicts_tab(),
        _ => chat_view(),
    };

    stack("tab-workspace", vec![header, divider, nav, content])
}

/// Naglowek workspace: nazwa bazy + Tag z liczba dokumentow + Select grafu + Usun.
fn workspace_header() -> Component {
    // Heading bind do nazwy wybranej bazy (czysta nazwa, bez prefiksu "Kolekcja:").
    let name = bound_heading("ws-name", SP_SELECTED_COLLECTION_NAME);

    let doc_tag = Tag {
        tone: Tone::Info,
        label: t_with(
            "collection.doc_count",
            vec![("count", bound(SP_WS_DOCCOUNT))],
        ),
        size: TagSize::Sm,
    }
    .into_component("ws-doctag")
    .expect("kodowanie Tag doccount");

    let mut graph_toggle = Select {
        bind_path: state_path(SP_GRAPH_ENABLED),
        options: graph_enabled_options(),
        placeholder: None,
        label: None,
        searchable: false,
        clearable: false,
        virtualize: false,
        disabled: None,
        size: InputSize::Sm,
        groups: None,
    }
    .into_component("ws-graph-toggle")
    .expect("kodowanie Select graph");
    graph_toggle.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::Change,
        "set-graph-enabled",
        ActionLane::Serial,
    )]));
    let graph_toggle = with_a11y_label(graph_toggle, "workspace.graph_toggle.label");

    let delete = action_button(
        "ws-delete",
        "workspace.delete",
        "delete-collection",
        ButtonVariant::Ghost,
        Tone::Critical,
    );

    let left = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: vec![name, doc_tag],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("ws-header-left")
    .expect("kodowanie Cluster header left");
    let right = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::End,
        children: vec![graph_toggle, delete],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("ws-header-right")
    .expect("kodowanie Cluster header right");

    cluster_between("ws-header", vec![left, right])
}

/// NavTabs workspace. Graf/Konflikty sa locked, gdy warstwa grafu jest wylaczona.
fn workspace_nav(_tab: &str) -> Component {
    let graph_on = ui_graph_enabled();
    let mut nav = NavTabs {
        items: vec![
            nav_tab(TAB_CHAT, "tab.chat"),
            nav_tab(TAB_DOCUMENTS, "tab.documents"),
            nav_tab_locked(TAB_GRAPH, "tab.graph", !graph_on),
            nav_tab_locked(TAB_CONFLICTS, "tab.conflicts", !graph_on),
        ],
        active_id: bound(SP_ACTIVE_TAB),
        variant: NavTabsVariant::Underlined,
        scroll_overflow: true,
    }
    .into_component("ws-nav")
    .expect("kodowanie NavTabs workspace");
    // Only the newest tab switch of a burst is worth painting.
    nav.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::Select,
        "panel-navigate",
        ActionLane::Latest,
    )]));
    nav
}

// =============================================================================
// Czat - dymki z historii (KV) + pasek wejscia
// =============================================================================

/// Widok czatu: przewijalna lista dymkow z historii KV + pinowany pasek wejscia.
fn chat_view() -> Component {
    let collection = selected_collection();
    let log = load_chat_log(&collection);

    let mut bubbles: Vec<Component> = log
        .iter()
        .enumerate()
        .filter_map(|(i, m)| message_bubble(i, m))
        .collect();
    // The question in flight answers into the panel state Core streams into.
    let now = crate::now_unix_ms();
    if pending_ask().is_some_and(|p| ask_collection(&p) == collection && !ask_expired(&p, now)) {
        bubbles.push(assistant_bubble(
            log.len(),
            vec![tested(
                markdown(&format!("msg-md-{}", log.len()), bound(SP_ASK_ANSWER)),
                TEST_ANSWER_LIVE,
            )],
        ));
    }

    let scroll: Component = if bubbles.is_empty() {
        empty_state(
            "chat-empty",
            IconName::Chat,
            "chat.empty.title",
            Some("chat.empty.message"),
            EmptyStateVariant::Default,
            None,
        )
    } else {
        ScrollContainer {
            orientation: ScrollOrientation::Vertical,
            height: DimensionToken::Full,
            max_height: None,
            children: bubbles,
            sticky_header_slot: None,
            virtualize: false,
            // Rowny rytm miedzy dymkami rozmowy (md = wyrazne rozdzielenie tur).
            gap: Some(Spacing::Md),
        }
        .into_component("chat-scroll")
        .expect("kodowanie ScrollContainer chat")
    };

    let mut input = Textarea {
        bind_path: state_path(SP_CHAT_INPUT),
        placeholder: Some(t("chat.input.placeholder")),
        label: None,
        hint: None,
        validators: vec![],
        max_length: Some(4096),
        min_length: None,
        disabled: None,
        readonly: None,
        error: None,
        size: InputSize::Md,
        rows: 2,
        autoresize: true,
        max_rows: Some(8),
        monospace: false,
        variant: None,
    }
    .into_component("chat-input")
    .expect("kodowanie Textarea chat");
    input.handlers = Some(HandlerMap(vec![
        set_field_handler(EventKind::Change, SP_CHAT_INPUT),
        set_field_handler(EventKind::Submit, SP_CHAT_INPUT),
    ]));
    let input = tested(
        with_a11y_label(input, "chat.input.label"),
        TEST_QUESTION_INPUT,
    );

    let send = tested(
        action_button(
            "chat-send",
            "chat.send",
            "ask-question",
            ButtonVariant::Primary,
            Tone::Primary,
        ),
        TEST_ASK_BUTTON,
    );
    let input_bar = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::End,
        justify: FlexJustify::Start,
        children: vec![box_grow("chat-input-grow", input), send],
        // Pole tekstowe rosnie (box_grow), przycisk „Wyslij" zostaje staly po prawej;
        // bez zawijania, by pasek wejscia byl jednym spojnym rzedem przyklejonym na dole.
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("chat-input-bar")
    .expect("kodowanie Cluster input bar");

    // Czat: lista dymkow rosnie (box_grow), pasek wejscia przyklejony na dole.
    // justify:SpaceBetween rozpycha scroll i pasek na pelna wysokosc zakladki.
    Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children: vec![box_grow("chat-scroll-grow", scroll), input_bar],
        padding: Some(Spacing::Md),
        justify: Some(FlexJustify::SpaceBetween),
        style: None,
        responsive: None,
    }
    .into_component("tab-chat")
    .expect("kodowanie Stack chat")
}

/// Bubble of one history entry (`{role, content, notice?, citations?}`); an
/// entry without a role is skipped. user => karta wyrownana do prawej z
/// akcentem; assistant => avatar + karta wyrownana do lewej.
fn message_bubble(index: usize, entry: &JsonValue) -> Option<Component> {
    let role = entry.get("role").and_then(|v| v.as_str()).unwrap_or("");
    let content = entry.get("content").and_then(|v| v.as_str()).unwrap_or("");
    match role {
        "" => None,
        "user" => Some(user_bubble(index, content)),
        _ => Some(assistant_bubble(index, assistant_body(index, entry))),
    }
}

fn user_bubble(index: usize, content: &str) -> Component {
    let card = Card {
        variant: CardVariant::Filled,
        padding: Spacing::Sm,
        gap: Spacing::Xs,
        radius: RadiusToken::Lg,
        shadow: ShadowToken::None,
        border: BorderToken::None,
        background: BackgroundToken::Accent,
        accent: Some(Tone::Primary),
        children: vec![body_text(&format!("msg-u-{index}"), lit(content))],
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component(format!("msg-card-{index}"))
    .expect("kodowanie Card user");
    Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Start,
        justify: FlexJustify::End,
        children: vec![card],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component(format!("msg-{index}"))
    .expect("kodowanie Cluster user bubble")
}

/// Content of a kept answer: its text (data), the notice it carries (an i18n
/// key, see `ChatNotice`) and the sources it cites.
fn assistant_body(index: usize, entry: &JsonValue) -> Vec<Component> {
    let mut body = Vec::new();
    let content = entry.get("content").and_then(|v| v.as_str()).unwrap_or("");
    if !content.is_empty() {
        body.push(tested(
            markdown(&format!("msg-md-{index}"), lit(content)),
            TEST_ANSWER,
        ));
    }
    if let Some(notice) = entry
        .get("notice")
        .and_then(|v| v.as_str())
        .and_then(ChatNotice::from_key)
    {
        let id = format!("msg-notice-{index}");
        body.push(if notice.is_note() {
            muted_caption(&id, t(notice.key()))
        } else {
            body_text(&id, t(notice.key()))
        });
    }
    let sources = entry
        .get("citations")
        .and_then(|c| c.as_array())
        .map(|c| sources_markdown(c))
        .unwrap_or_default();
    if !sources.is_empty() {
        body.push(tested(
            strong_text(&format!("msg-src-title-{index}"), t("chat.sources")),
            TEST_SOURCES_TITLE,
        ));
        body.push(tested(
            markdown(&format!("msg-src-{index}"), lit(&sources)),
            TEST_SOURCES,
        ));
    }
    body
}

/// Assistant bubble around `body`: avatar + card, left-aligned.
fn assistant_bubble(index: usize, body: Vec<Component>) -> Component {
    let avatar = Avatar {
        source: AvatarRef::Initials {
            initials: "AI".into(),
        },
        size: AvatarSize::Sm,
        shape: AvatarShape::Circle,
        status: None,
        tone: Some(Tone::Primary),
    }
    .into_component(format!("msg-av-{index}"))
    .expect("kodowanie Avatar");
    let card = Card {
        variant: CardVariant::Filled,
        padding: Spacing::Sm,
        gap: Spacing::Xs,
        radius: RadiusToken::Lg,
        shadow: ShadowToken::None,
        border: BorderToken::None,
        // Muted (8%) zamiast Subtle (4%) - dymek asystenta ma byc wyrazna
        // powierzchnia odrozniona od tla panelu, podobnie jak karty kolekcji.
        background: BackgroundToken::Muted,
        accent: None,
        children: body,
        interactive: false,
        clickable: false,
        style: None,
    }
    .into_component(format!("msg-card-{index}"))
    .expect("kodowanie Card assistant");
    Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Start,
        justify: FlexJustify::Start,
        // Avatar staly, dymek rosnie - bez zawijania, by avatar nie odskakiwal pod tresc.
        children: vec![avatar, box_grow(&format!("msg-grow-{index}"), card)],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component(format!("msg-{index}"))
    .expect("kodowanie Cluster assistant bubble")
}

fn markdown(id: &str, content: BindRef) -> Component {
    Markdown {
        content,
        allowed_features: vec![
            MarkdownFeature::Heading,
            MarkdownFeature::List,
            MarkdownFeature::CodeBlock,
            MarkdownFeature::CodeInline,
            MarkdownFeature::Blockquote,
            MarkdownFeature::Emphasis,
            MarkdownFeature::Strong,
            MarkdownFeature::Link,
        ],
        max_height_px: None,
        link_target: LinkTarget::BlankViaCommand,
    }
    .into_component(id)
    .expect("kodowanie Markdown chat")
}

// =============================================================================
// Buildery komponentow (typowane SDK)
// =============================================================================

fn heading(id: &str, key: &str) -> Component {
    Heading {
        content: t(key),
        level: 3,
        tone: None,
        align: None,
    }
    .into_component(id)
    .expect("kodowanie Heading")
}

/// Naglowek z trescia bind-owana do sciezki stanu (nazwa wybranej bazy).
fn bound_heading(id: &str, key: &str) -> Component {
    Heading {
        content: bound(key),
        level: 3,
        tone: None,
        align: None,
    }
    .into_component(id)
    .expect("kodowanie Heading bound")
}

/// Cluster z trescia rozsunieta na krawedzie (space-between) - naglowki sidebara/workspace.
fn cluster_between(id: &str, children: Vec<Component>) -> Component {
    Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::SpaceBetween,
        children,
        // Naglowki sidebara/workspace nie moga sie zawijac - tytul i akcje zostaja
        // w jednym rzedzie nawet przy ciasnej szerokosci.
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component(id)
    .expect("kodowanie Cluster between")
}

/// Cluster jednorzedowy (bez zawijania): info rosnie po lewej, element staly po prawej.
/// Uzywany w karcie kolekcji, zeby Badge nie spadal pod nazwe ani sie nie lamie.
fn cluster_row_between(id: &str, children: Vec<Component>) -> Component {
    Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::SpaceBetween,
        children,
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component(id)
    .expect("kodowanie Cluster row")
}

/// Box rosnacy (flex-grow) wokol dziecka - w wierszu „info ⟷ badge" pozwala kolumnie
/// informacji zajac cala wolna szerokosc, a element po prawej zostaje staly.
fn box_grow(id: &str, child: Component) -> Component {
    Box {
        width: None,
        grow: Some(true),
        align_self: None,
        padding: None,
        margin: None,
        children: vec![child],
        style: None,
        direction: None,
        gap: None,
        align: None,
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component(id)
    .expect("kodowanie Box grow")
}

/// SectionCard grupujacy sekcje workspace: spojny padding/gap, naglowek + opcjonalny
/// podtytul/akcje, jednolita ramka. Daje sekcjom „oddech" bez recznych Spacerow.
fn section_card(
    id: &str,
    title_key: &str,
    subtitle_key: Option<&str>,
    header_actions: Vec<Component>,
    body: Vec<Component>,
) -> Component {
    SectionCard {
        title: t(title_key),
        subtitle: subtitle_key.map(t),
        header_actions,
        header_divider: true,
        body,
        footer: None,
        padding: Spacing::Md,
        gap: Spacing::Md,
        variant: CardVariant::Outlined,
        radius: RadiusToken::Lg,
        shadow: ShadowToken::Subtle,
        border: BorderToken::Hairline,
        background: BackgroundToken::None,
        accent: None,
        style: None,
    }
    .into_component(id)
    .expect("kodowanie SectionCard")
}

/// EmptyState z opcjonalnym przyciskiem akcji glownej. Ikona nazwana (sprite SDK).
fn empty_state(
    id: &str,
    icon: IconName,
    heading_key: &str,
    message_key: Option<&str>,
    variant: EmptyStateVariant,
    primary: Option<Component>,
) -> Component {
    EmptyState {
        icon: IconRef::Named {
            name: icon,
            size: None,
            tone: None,
        },
        heading: t(heading_key),
        message: message_key.map(t),
        primary_action: primary,
        secondary_action: None,
        variant,
    }
    .into_component(id)
    .expect("kodowanie EmptyState")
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
    .expect("kodowanie Text")
}

/// Pogrubiony tekst (np. nazwa kolekcji w karcie) - wyrazna hierarchia wzgledem
/// sekundarnego podpisu „N dok".
fn strong_text(id: &str, content: BindRef) -> Component {
    Text {
        content,
        style: TextStyle::BodyStrong,
        tone: None,
        align: None,
        wrap: None,
        max_lines: Some(1),
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(id)
    .expect("kodowanie Text strong")
}

fn muted_caption(id: &str, content: BindRef) -> Component {
    Text {
        content,
        style: TextStyle::Caption,
        tone: Some(Tone::Muted),
        align: None,
        wrap: None,
        max_lines: None,
        format: None,
        streaming: None,
        highlights: None,
    }
    .into_component(id)
    .expect("kodowanie Text caption")
}

fn stack(id: &str, children: Vec<Component>) -> Component {
    Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children,
        padding: Some(Spacing::Md),
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component(id)
    .expect("kodowanie Stack")
}

/// Zwarty stos sidebara: gap:Sm i padding:Sm - sidebar ma byc gesty (naglowek,
/// search, lista kart blisko siebie), inaczej niz luzny workspace (`stack` gap:Md).
fn sidebar_stack(id: &str, children: Vec<Component>) -> Component {
    Stack {
        gap: Spacing::Sm,
        align: FlexAlign::Stretch,
        children,
        padding: Some(Spacing::Sm),
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component(id)
    .expect("kodowanie Stack sidebar")
}

/// Pionowy stos sekcji workspace bez wlasnego paddingu - sekcje (SectionCard) maja
/// juz swoj padding, wiec zewnetrzny stos daje tylko rytm `md` miedzy nimi.
fn section_stack(id: &str, children: Vec<Component>) -> Component {
    Stack {
        gap: Spacing::Md,
        align: FlexAlign::Stretch,
        children,
        padding: Some(Spacing::Md),
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component(id)
    .expect("kodowanie Stack sekcji")
}

fn action_button(
    id: &str,
    label_key: &str,
    action_id: &str,
    variant: ButtonVariant,
    tone: Tone,
) -> Component {
    let mut button = Button {
        variant,
        tone,
        label: t(label_key),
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
    .expect("kodowanie Button");
    button.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::Click,
        action_id,
        ActionLane::Serial,
    )]));
    button
}

/// Text field bound to `bind_key`. Without a visible label the placeholder
/// text also names the field for assistive technology.
fn text_input(
    id: &str,
    bind_key: &str,
    label_key: Option<&str>,
    placeholder_key: &str,
) -> Component {
    let mut input = Input {
        r#type: InputType::Text,
        bind_path: state_path(bind_key),
        placeholder: Some(t(placeholder_key)),
        label: label_key.map(t),
        hint: None,
        leading_icon: None,
        trailing_icon: None,
        prefix: None,
        suffix: None,
        validators: vec![],
        max_length: Some(512),
        min_length: None,
        pattern: None,
        autocomplete: None,
        input_mode: None,
        disabled: None,
        readonly: None,
        error: None,
        size: InputSize::Md,
        variant: None,
    }
    .into_component(id)
    .expect("kodowanie Input");
    // Controlled-by-backend: na `change` (commit/blur) i `submit` (Enter) zapisujemy
    // wartosc do KV; klik submita nie niesie wartosci, wiec to jedyna sciezka.
    input.handlers = Some(HandlerMap(vec![
        set_field_handler(EventKind::Change, bind_key),
        set_field_handler(EventKind::Submit, bind_key),
    ]));
    match label_key {
        Some(_) => input,
        None => with_a11y_label(input, placeholder_key),
    }
}

/// Kolumna tabeli czytajaca pole `field` z wiersza (field_path rooted at row).
fn col(id: &str, header_key: &str, field: &str, width: TableColumnWidth) -> TableColumn {
    TableColumn {
        id: id.into(),
        header: t(header_key),
        field_path: vec![PathSegment::Key(field.into())],
        width,
        render: ColumnRender::Text,
        format: None,
        align: Some(TextAlign::Start),
        sortable: false,
        hidden_by_default: false,
        sticky_left: false,
        template_id: None,
    }
}

/// Tabela czytajaca wiersze ze sciezki stanu `rows_key`. row_actions to przyciski
/// per-wiersz (Handler -> action_id); host przekazuje klucz wiersza w params.
fn table(
    id: &str,
    rows_key: &str,
    row_key_field: &str,
    columns: Vec<TableColumn>,
    row_actions: Vec<Component>,
) -> Component {
    Table {
        columns,
        rows_path: state_path(rows_key),
        row_key_field: row_key_field.into(),
        variant: TableVariant::Default,
        density: Density::Default,
        sortable: false,
        sort_by: None,
        selectable: TableSelectMode::None,
        selected_ids: None,
        sticky_header: true,
        sticky_columns: 0,
        pagination: None,
        empty_state: None,
        row_actions,
        bulk_actions: vec![],
        virtualize: false,
        row_expandable: false,
        expanded_row_template_id: None,
    }
    .into_component(id)
    .expect("kodowanie Table")
}

/// Przycisk akcji per-wiersz (Table.row_actions). Host wola "ui.main.<action>" z
/// kluczem wiersza (row_key_field) w params.
fn row_action(id: &str, label_key: &str, action_id: &str, tone: Tone) -> Component {
    let mut button = Button {
        variant: ButtonVariant::Ghost,
        tone,
        label: t(label_key),
        icon_leading: None,
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Compact,
        icon_position: None,
    }
    .into_component(id)
    .expect("kodowanie Button row-action");
    button.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::Click,
        action_id,
        ActionLane::Serial,
    )]));
    button
}

// =============================================================================
// Zakladka - Dokumenty + status ingestu
// =============================================================================

fn documents_tab() -> Component {
    let summary_args = ["total", "ingested", "pending", "failed", "graph_partial"]
        .into_iter()
        .map(|name| (name, bound_child(SP_INGEST_SUMMARY, name)))
        .collect();
    let summary = shown_when(
        muted_caption("doc-ingest-summary", t_with("docs.summary", summary_args)),
        bound_child(SP_INGEST_SUMMARY, "ready"),
    );
    let summary_missing = shown_when(
        muted_caption("doc-ingest-summary-missing", t("docs.summary_missing")),
        bound_child(SP_INGEST_SUMMARY, "missing"),
    );

    // FileInput: upload PDF/obraz/tekst. Po wyborze plikow renderer hosta robi
    // chunked-upload kazdego pliku do document store instancji, a NA KONIEC emituje
    // event `upload_complete` z detail `{doc_ref, filename, mime, name, size}`.
    // Nasluchujemy go handlerem -> action `ingest-uploaded` -> pelny ingest
    // (parse->chunk->embedding) na wybranej kolekcji. `doc_ref` to id bloba czytelny
    // przez document_get (ta sama warstwa co `doc_id_blob` w ingest_document).
    let mut upload = FileInput {
        bind_path: state_path("upload_files"),
        accept: vec![
            "application/pdf".into(),
            "image/png".into(),
            "image/jpeg".into(),
            "image/webp".into(),
            "text/plain".into(),
            "text/markdown".into(),
            "application/json".into(),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".into(),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document".into(),
        ],
        max_size_bytes: 64 * 1024 * 1024,
        // 64: pozwala wgrac caly korpus jednym wyborem (jedna akcja = zero
        // nadpisywania pending uploadow; przy 10 batchowanie z GUI gubilo pliki).
        max_files: 64,
        multiple: true,
        drag_and_drop: true,
        capture: None,
        upload_action_id: "ingest-uploaded".into(),
        file_store: None,
        cancel_when: None,
        lane: None,
        label: Some(t("docs.upload.label")),
        hint: Some(t("docs.upload.hint")),
    }
    .into_component("doc-upload")
    .expect("kodowanie FileInput");
    // Ingest per plik wyzwalany dopiero po zakonczeniu uploadu (upload_complete).
    upload.handlers = Some(HandlerMap(vec![backend_handler(
        EventKind::UploadComplete,
        "ingest-uploaded",
        ActionLane::Serial,
    )]));

    let refresh = action_button(
        "doc-refresh",
        "docs.refresh",
        "refresh-documents",
        ButtonVariant::Secondary,
        Tone::Neutral,
    );

    let graph_col = TableColumn {
        render: ColumnRender::CustomTemplate,
        template_id: Some(TEMPLATE_DOC_GRAPH.into()),
        ..col(
            "d-graph",
            "docs.col.graph",
            "graph_partial",
            TableColumnWidth::Fr { value: 1 },
        )
    };
    let tbl = table(
        "doc-table",
        SP_DOCUMENT_ROWS,
        "id",
        vec![
            col(
                "d-name",
                "docs.col.name",
                "filename",
                TableColumnWidth::Fr { value: 3 },
            ),
            col(
                "d-mime",
                "docs.col.type",
                "mime",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "d-chunks",
                "docs.col.chunks",
                "chunk_count",
                TableColumnWidth::Fr { value: 1 },
            ),
            col(
                "d-ents",
                "docs.col.entities",
                "entity_count",
                TableColumnWidth::Fr { value: 1 },
            ),
            col(
                "d-rels",
                "docs.col.relations",
                "relation_count",
                TableColumnWidth::Fr { value: 1 },
            ),
            graph_col,
            col(
                "d-status",
                "docs.col.status",
                "status",
                TableColumnWidth::Fr { value: 1 },
            ),
        ],
        vec![row_action(
            "doc-delete",
            "docs.delete",
            "delete-document",
            Tone::Critical,
        )],
    );

    // Sekcja „Wgraj dokumenty": dropzone + podsumowanie statusu ingestu.
    let ingest_section = section_card(
        "doc-ingest-section",
        "docs.ingest.title",
        Some("docs.ingest.subtitle"),
        vec![],
        vec![upload, summary, summary_missing, status_line("doc-status")],
    );

    // Sekcja „Dokumenty": akcja odswiezenia w naglowku, tabela z oddechem ponizej.
    let list_section = section_card(
        "doc-list-section",
        "docs.list.title",
        None,
        vec![refresh],
        vec![tbl],
    );

    section_stack("tab-documents", vec![ingest_section, list_section])
}

/// Graph cell of a document row: whether its graph is partial or full.
fn doc_graph_template() -> Component {
    Box {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: vec![
            shown_when(
                body_text("dg-partial", t("docs.graph.partial")),
                item("graph_partial"),
            ),
            shown_when(
                body_text("dg-full", t("docs.graph.full")),
                item("graph_full"),
            ),
        ],
        style: None,
        direction: None,
        gap: None,
        align: None,
        justify: None,
        responsive: None,
        collapse_priority: None,
    }
    .into_component("dg")
    .expect("kodowanie Box graph cell")
}

// =============================================================================
// Zakladka - Graf (explorer)
// =============================================================================

fn graph_tab() -> Component {
    let query = text_input(
        "graph-query",
        SP_GRAPH_QUERY,
        Some("graph.query.label"),
        "graph.query.placeholder",
    );
    let explore = action_button(
        "graph-explore",
        "graph.explore",
        "explore-graph",
        ButtonVariant::Primary,
        Tone::Neutral,
    );
    let center = shown_when(
        body_text(
            "graph-center",
            t_with("graph.center", vec![("name", bound(SP_GRAPH_CENTER))]),
        ),
        bound(SP_GRAPH_CENTER_SHOWN),
    );

    let neighbors = table(
        "graph-neighbors",
        SP_NEIGHBOR_ROWS,
        "key",
        vec![
            col(
                "n-name",
                "graph.col.neighbor",
                "name",
                TableColumnWidth::Fr { value: 3 },
            ),
            col(
                "n-rel",
                "graph.col.relation",
                "rel",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "n-weight",
                "graph.col.weight",
                "weight",
                TableColumnWidth::Fr { value: 1 },
            ),
        ],
        vec![row_action(
            "n-open",
            "graph.neighbor.open",
            "explore-neighbor",
            Tone::Primary,
        )],
    );

    let facts = table(
        "graph-facts",
        SP_FACT_ROWS,
        "fact_key",
        vec![
            col(
                "f-src",
                "graph.col.source",
                "source",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "f-rel",
                "graph.col.relation",
                "rel",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "f-tgt",
                "graph.col.target",
                "target",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "f-prov",
                "graph.col.provenance",
                "provenance_document_id",
                TableColumnWidth::Fr { value: 2 },
            ),
        ],
        vec![],
    );

    // Sekcja eksploracji: pole encji + przycisk w jednym rzedzie (pole rosnie),
    // ponizej nazwa biezacej encji i status.
    let explore_row = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::End,
        justify: FlexJustify::Start,
        children: vec![box_grow("graph-query-grow", query), explore],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("graph-explore-row")
    .expect("kodowanie Cluster graph explore");

    let explore_section = section_card(
        "graph-explore-section",
        "graph.explore.title",
        Some("graph.explore.subtitle"),
        vec![],
        vec![explore_row, center, status_line("graph-status")],
    );

    let neighbors_section = section_card(
        "graph-neighbors-section",
        "graph.neighbors.title",
        None,
        vec![],
        vec![neighbors],
    );
    let facts_section = section_card(
        "graph-facts-section",
        "graph.facts.title",
        None,
        vec![],
        vec![facts],
    );

    section_stack(
        "tab-graph",
        vec![explore_section, neighbors_section, facts_section],
    )
}

// =============================================================================
// Zakladka 5 - Konflikty (panel D7)
// =============================================================================

fn conflicts_tab() -> Component {
    let mut status_select = Select {
        bind_path: state_path(SP_CONFLICT_STATUS),
        options: conflict_status_options(),
        placeholder: Some(t("conflicts.status.placeholder")),
        label: Some(t("conflicts.status.label")),
        searchable: false,
        clearable: false,
        virtualize: false,
        disabled: None,
        size: InputSize::Md,
        groups: None,
    }
    .into_component("conf-status")
    .expect("kodowanie Select status");
    status_select.handlers = Some(HandlerMap(vec![set_field_handler(
        EventKind::Change,
        SP_CONFLICT_STATUS,
    )]));

    let refresh = action_button(
        "conf-refresh",
        "conflicts.filter",
        "filter-conflicts",
        ButtonVariant::Secondary,
        Tone::Neutral,
    );

    // Reczne wyzwolenie agentow (admin).
    let [scan, resolve, merge] = Agent::ALL.map(|agent| {
        action_button(
            agent.button_id(),
            agent.button_key(),
            agent.action_id(),
            ButtonVariant::Ghost,
            Tone::Neutral,
        )
    });
    let admin_row = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::Center,
        justify: FlexJustify::Start,
        children: vec![scan, resolve, merge],
        wrap: Some(true),
        overflow_indicator: None,
    }
    .into_component("conf-admin-row")
    .expect("kodowanie Stack admin");

    let tbl = table(
        "conf-table",
        SP_CONFLICT_ROWS,
        "dedup_key",
        vec![
            col(
                "k-type",
                "conflicts.col.type",
                "conflict_type",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "k-head",
                "conflicts.col.head",
                "head_id",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "k-rel",
                "conflicts.col.relation",
                "rel",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "k-members",
                "conflicts.col.facts",
                "member_count",
                TableColumnWidth::Fr { value: 1 },
            ),
            col(
                "k-status",
                "conflicts.col.status",
                "status",
                TableColumnWidth::Fr { value: 2 },
            ),
            col(
                "k-decision",
                "conflicts.col.decision",
                "decision_action",
                TableColumnWidth::Fr { value: 2 },
            ),
        ],
        vec![
            row_action(
                "k-detail",
                "conflicts.detail",
                "conflict-detail",
                Tone::Primary,
            ),
            row_action(
                "k-approve",
                "conflicts.approve",
                "approve-escalated",
                Tone::Success,
            ),
        ],
    );

    let detail = conflict_detail_view();

    // Pasek filtra: select statusu (rosnie) + przycisk „Filtruj".
    let filter_row = Cluster {
        gap: Spacing::Sm,
        align: FlexAlign::End,
        justify: FlexJustify::Start,
        children: vec![box_grow("conf-status-grow", status_select), refresh],
        wrap: Some(false),
        overflow_indicator: None,
    }
    .into_component("conf-filter-row")
    .expect("kodowanie Cluster conf filter");

    // Sekcja sterowania: filtr + reczne wyzwalacze agentow + biezacy status.
    let controls_section = section_card(
        "conf-controls-section",
        "conflicts.controls.title",
        Some("conflicts.controls.subtitle"),
        vec![],
        vec![filter_row, admin_row, status_line("conf-status-msg")],
    );

    let list_section = section_card(
        "conf-list-section",
        "conflicts.list.title",
        None,
        vec![],
        vec![tbl],
    );
    let detail_section = section_card(
        "conf-detail-section",
        "conflicts.detail.title",
        None,
        vec![],
        vec![detail],
    );

    section_stack(
        "tab-conflicts",
        vec![controls_section, list_section, detail_section],
    )
}

/// Detail of the opened conflict, read from `SP_CONFLICT_DETAIL`
/// (`conflict_detail_state`); hidden until one is opened.
fn conflict_detail_view() -> Component {
    let field = |name: &str| bound_child(SP_CONFLICT_DETAIL, name);
    let summary = shown_when(
        body_text(
            "conf-detail-summary",
            t_with(
                "conflicts.detail.summary",
                ["type", "head", "rel", "status"]
                    .into_iter()
                    .map(|name| (name, field(name)))
                    .collect(),
            ),
        ),
        field("shown"),
    );
    let decision = shown_when(
        body_text(
            "conf-detail-decision",
            t_with(
                "conflicts.detail.decision",
                vec![("action", field("decision"))],
            ),
        ),
        field("has_decision"),
    );
    let facts = shown_when(
        body_text(
            "conf-detail-facts",
            t_with(
                "conflicts.detail.facts",
                vec![("count", field("fact_count"))],
            ),
        ),
        field("has_members"),
    );
    let members = List {
        items_path: child_path(SP_CONFLICT_DETAIL, "members"),
        item_template_id: TEMPLATE_CONFLICT_MEMBER.into(),
        divider: false,
        density: Density::Compact,
        virtualize: false,
        empty_state: None,
        max_visible: None,
        collection_id: None,
        query: None,
        row_height_px: None,
        selected_path: None,
        orientation: None,
    }
    .into_component("conf-detail-members")
    .expect("kodowanie List members");
    Stack {
        gap: Spacing::Xs,
        align: FlexAlign::Stretch,
        children: vec![summary, decision, facts, members],
        padding: None,
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component("conf-detail")
    .expect("kodowanie Stack conflict detail")
}

/// One fact of the opened conflict with up to two passages of its evidence.
fn conflict_member_template() -> Component {
    let ends = || {
        ["head", "rel", "tail"]
            .into_iter()
            .map(|name| (name, item(name)))
            .collect()
    };
    let evidence = |n: u8| {
        shown_when(
            muted_caption(
                &format!("cm-evidence-{n}"),
                t_with(
                    "conflicts.detail.evidence",
                    vec![("passage", item(&format!("evidence_{n}")))],
                ),
            ),
            item(&format!("has_evidence_{n}")),
        )
    };
    Stack {
        gap: Spacing::Xxs,
        align: FlexAlign::Stretch,
        children: vec![
            shown_when(
                body_text("cm-active", t_with("conflicts.detail.fact_active", ends())),
                item("active"),
            ),
            shown_when(
                body_text(
                    "cm-inactive",
                    t_with("conflicts.detail.fact_inactive", ends()),
                ),
                item("inactive"),
            ),
            evidence(1),
            evidence(2),
        ],
        padding: None,
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component("cm")
    .expect("kodowanie Stack conflict member")
}

// =============================================================================
// Ladowanie danych (wiersze tabel) - wolane przez read tooly z lib.rs
// =============================================================================

/// Wybor kolekcji/filtr trzymamy w KV scope'owanym na biezaca sesje panelu
/// (`session_key`), by przetrwaly miedzy wywolaniami on_request - statyki WASM nie
/// sa niezawodnie wspoldzielone miedzy wywolaniami modulu w runtime hosta. Klucz
/// per-sesja => wybor jednego usera nie nadpisuje wyboru innego na tej instancji.
fn selected_collection() -> String {
    crate::state_get(&session_key(SP_SELECTED_COLLECTION))
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default()
}

/// Czy warstwa grafu (MemGraphRAG) jest wlaczona dla tej instancji. Czyta TEN SAM
/// instancyjny klucz KV, ktorego uzywa `lib.rs::graph_enabled()` (config instancji, nie
/// pole sesji - wiec BEZ session_key). UI bramkuje nim widocznosc zakladek Graf/Konflikty
/// i stan przelacznika; backend (`graph_enabled()`) pozostaje jedynym zrodlem prawdy dla
/// logiki ingest/query/tools.
fn ui_graph_enabled() -> bool {
    crate::state_get(crate::GRAPH_ENABLED_STATE_KEY)
        .ok()
        .flatten()
        .map(|b| {
            let s = String::from_utf8_lossy(&b);
            let s = s.trim();
            s.eq_ignore_ascii_case("1") || s.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

fn conflict_status_filter() -> String {
    crate::state_get(&session_key(SP_CONFLICT_STATUS))
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "open".to_string())
}

fn cbor_from_json(v: &JsonValue) -> CborValue {
    match v {
        JsonValue::Null => CborValue::Null,
        JsonValue::Bool(b) => CborValue::Bool(*b),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                CborValue::I64(i)
            } else if let Some(u) = n.as_u64() {
                CborValue::U64(u)
            } else {
                CborValue::F64(n.as_f64().unwrap_or(0.0))
            }
        }
        JsonValue::String(s) => CborValue::Text(s.clone()),
        JsonValue::Array(a) => CborValue::Array(a.iter().map(cbor_from_json).collect()),
        JsonValue::Object(o) => CborValue::Map(
            o.iter()
                .map(|(k, val)| (CborValue::Text(k.clone()), cbor_from_json(val)))
                .collect(),
        ),
    }
}

fn rows_to_cbor(rows: Vec<JsonValue>) -> CborValue {
    CborValue::Array(rows.iter().map(cbor_from_json).collect())
}

/// Surowa lista kolekcji (id, name, document_count, created_at) z read-toola.
/// Sidebar buduje z niej jawne karty (filtr + akcent aktywnej).
fn list_collections_data() -> Vec<JsonValue> {
    let res = crate::handle_list_collections();
    res.get("data")
        .and_then(|d| d.get("collections"))
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default()
}

/// Liczba dokumentow w kolekcji (z read-toola) jako tekst do Tag-a w naglowku workspace.
fn collection_doc_count(id: &str) -> i64 {
    list_collections_data()
        .iter()
        .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
        .and_then(|c| c.get("document_count").and_then(|v| v.as_i64()))
        .unwrap_or(0)
}

// =============================================================================
// Historia czatu w KV (`chat_log:{collection_id}`) - addon nie czyta stanu panelu,
// wiec dymki buduje z KV. Wartosc to JSON array {id, role, content}.
// =============================================================================

/// Klucz KV historii czatu danej bazy (per-sesja, jak pozostale pola panelu).
fn chat_log_key(collection_id: &str) -> String {
    session_key(&format!("chat_log:{collection_id}"))
}

/// Wczytuje historie czatu bazy z KV (pusta gdy brak/niepoprawny JSON).
fn load_chat_log(collection_id: &str) -> Vec<JsonValue> {
    if collection_id.is_empty() {
        return vec![];
    }
    crate::state_get(&chat_log_key(collection_id))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<Vec<JsonValue>>(&b).ok())
        .unwrap_or_default()
}

/// Dopisuje pytanie usera do historii czatu bazy w KV (Ephemeral).
fn append_question(collection_id: &str, question: &str) {
    push_chat_entry(
        collection_id,
        json!({ "role": "user", "content": question }),
    );
}

/// Appends an answer: its text (data), the i18n key of its notice and the
/// sources it cites (`{n, name, location, excerpt}`). The key, not a rendered
/// text, is kept: bubbles are rebuilt from this history on every render and
/// resolved by the browser, so each viewer reads them in their own locale.
fn append_answer(
    collection_id: &str,
    content: &str,
    notice: Option<ChatNotice>,
    citations: Vec<JsonValue>,
) {
    let mut entry = json!({ "role": "assistant", "content": content, "citations": citations });
    if let Some(notice) = notice {
        entry["notice"] = json!(notice.key());
    }
    push_chat_entry(collection_id, entry);
}

fn push_chat_entry(collection_id: &str, mut entry: JsonValue) {
    let mut log = load_chat_log(collection_id);
    entry["id"] = json!(log.len());
    log.push(entry);
    if let Ok(bytes) = serde_json::to_vec(&log) {
        let _ = crate::state_set(
            &chat_log_key(collection_id),
            &bytes,
            crate::StateTier::Ephemeral,
        );
    }
}

fn load_document_rows(collection_id: &str) -> CborValue {
    let res = crate::handle_list_documents(&json!({ "collection_id": collection_id }));
    let docs = res
        .get("data")
        .and_then(|d| d.get("documents"))
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    let rows: Vec<JsonValue> = docs
        .iter()
        .map(|d| {
            let partial = d
                .get("graph_partial")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            json!({
                "id": d.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "filename": d.get("filename").and_then(|v| v.as_str()).unwrap_or(""),
                "mime": d.get("mime").and_then(|v| v.as_str()).unwrap_or(""),
                "chunk_count": d.get("chunk_count").and_then(|v| v.as_i64()).unwrap_or(0),
                "entity_count": d.get("entity_count").and_then(|v| v.as_i64()).unwrap_or(0),
                "relation_count": d.get("relation_count").and_then(|v| v.as_i64()).unwrap_or(0),
                // Two flags, because the cell template shows a text per flag.
                "graph_partial": partial,
                "graph_full": !partial,
                "status": d.get("status").and_then(|v| v.as_str()).unwrap_or(""),
            })
        })
        .collect();
    rows_to_cbor(rows)
}

fn load_ingest_summary(collection_id: &str) -> CborValue {
    let res = crate::handle_collection_ingest_status(&json!({ "collection_id": collection_id }));
    let summary = match res.get("data") {
        Some(counts) => IngestSummary::Counts(counts),
        None => IngestSummary::Missing,
    };
    cbor_from_json(&ingest_summary_state(summary))
}

/// What the ingest summary line shows.
enum IngestSummary<'a> {
    /// No collection read yet: no line.
    NotRead,
    /// The status tool returned no data.
    Missing,
    /// The status tool's counts.
    Counts(&'a JsonValue),
}

/// State of the summary line: the counts and which of its two texts shows.
fn ingest_summary_state(summary: IngestSummary) -> JsonValue {
    let counts = match summary {
        IngestSummary::Counts(d) => Some(d),
        _ => None,
    };
    let mut state = json!({
        "ready": counts.is_some(),
        "missing": matches!(summary, IngestSummary::Missing),
    });
    for name in ["total", "ingested", "pending", "failed", "graph_partial"] {
        state[name] = json!(counts
            .and_then(|d| d.get(name))
            .and_then(|v| v.as_i64())
            .unwrap_or(0));
    }
    state
}

fn load_conflict_rows(status: &str) -> CborValue {
    let mut params = json!({ "limit": 100 });
    if !status.is_empty() && status != "all" {
        params["status"] = json!(status);
    }
    let res = crate::handle_list_conflicts(&params);
    let conflicts = res
        .get("data")
        .and_then(|d| d.get("conflicts"))
        .and_then(|c| c.as_array())
        .cloned()
        .unwrap_or_default();
    let rows: Vec<JsonValue> = conflicts
        .iter()
        .map(|c| {
            let decision_action = c
                .get("decision")
                .and_then(|d| d.get("action"))
                .and_then(|a| a.as_str())
                .unwrap_or("-");
            json!({
                "dedup_key": c.get("dedup_key").and_then(|v| v.as_str()).unwrap_or(""),
                "id": c.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                "conflict_type": c.get("conflict_type").and_then(|v| v.as_str()).unwrap_or(""),
                "head_id": c.get("head_id").and_then(|v| v.as_str()).unwrap_or(""),
                "rel": c.get("rel").and_then(|v| v.as_str()).unwrap_or(""),
                "member_count": c.get("member_count").and_then(|v| v.as_i64()).unwrap_or(0),
                "status": c.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                "decision_action": decision_action,
            })
        })
        .collect();
    rows_to_cbor(rows)
}

fn conflict_status_options() -> Vec<SelectOption> {
    [
        "open",
        "resolving",
        "escalated",
        "resolved_auto",
        "resolved_merge_pending",
        "all",
    ]
    .into_iter()
    .map(|value| select_option(value, &format!("conflicts.option.{value}")))
    .collect()
}

/// Opcje przelacznika warstwy grafu. Wartosci "1"/"0" odpowiadaja parsowaniu w
/// `lib.rs::parse_graph_enabled` ("1"/"true" => on); zapisujemy "1"/"0" dla zwiezlosci.
fn graph_enabled_options() -> Vec<SelectOption> {
    vec![
        select_option("0", "workspace.graph_toggle.off"),
        select_option("1", "workspace.graph_toggle.on"),
    ]
}

fn select_option(value: &str, label_key: &str) -> SelectOption {
    SelectOption {
        value: SelectValue::Text(value.to_string()),
        label: t(label_key),
        icon: None,
        disabled: false,
        group_id: None,
        description: None,
    }
}

// =============================================================================
// Akcje UI - host wola "ui.main.<action>" -> tu -> read/write tool -> StatePatch
// =============================================================================

pub fn handle_ui_action(action_id: &str, params: &JsonValue) -> JsonValue {
    // Completion of the bound answer stream; host-only like the job ones below.
    if let Some(token) = action_id.strip_prefix(ASK_DONE_PREFIX) {
        return done_ask(token, params);
    }
    match action_id {
        "set-field" => action_set_field(params),
        "ingest-uploaded" => action_ingest_uploaded(params),
        "panel-navigate" => {
            let tab = params
                .get("item_id")
                .or_else(|| params.get("panel_id"))
                .or_else(|| params.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_TAB)
                .to_string();
            send_workspace(&tab);
            json!({"ok": true, "tab": tab})
        }
        "start-create-collection" => {
            set_kv(SP_CREATE_OPEN, "1");
            send_sidebar();
            json!({"ok": true})
        }
        "cancel-create-collection" => {
            set_kv(SP_CREATE_OPEN, "0");
            set_kv(SP_NEW_COLLECTION, "");
            send_sidebar();
            json!({"ok": true})
        }
        "filter-collections" => {
            // Jeden handler `change` na inpucie: najpierw utrwala value pola (jak
            // `set-field`), potem przerenderowuje sidebar wg aktualnego filtra.
            action_set_field(params);
            send_sidebar();
            json!({"ok": true})
        }
        "set-graph-enabled" => action_set_graph_enabled(params),
        "create-collection" => action_create_collection(params),
        "delete-collection" => action_delete_collection(params),
        "open-collection" => action_open_collection(params),
        "refresh-documents" => {
            send_workspace(TAB_DOCUMENTS);
            json!({"ok": true})
        }
        "delete-document" => action_delete_document(params),
        "ask-question" => action_ask(params),
        "explore-graph" => action_explore_graph(params, false),
        "explore-neighbor" => action_explore_graph(params, true),
        "filter-conflicts" => {
            // Wartosc selecta zostala juz zapisana do KV przez `set-field` (on-change);
            // filtr tylko przerenderowuje zakladke wg aktualnego SP_CONFLICT_STATUS.
            send_workspace(TAB_CONFLICTS);
            json!({"ok": true})
        }
        "conflict-detail" => action_conflict_detail(params),
        "approve-escalated" => action_approve_escalated(params),
        "run-conflict-scan" => action_run_agent(Agent::ConflictScan),
        "run-conflict-resolve" => action_run_agent(Agent::ConflictResolve),
        "run-entity-merge-scan" => action_run_agent(Agent::EntityMerge),
        // Completion actions of background jobs: host-only, never declared by
        // the panel, so a browser cannot call them.
        DONE_AGENT => done_agent(params),
        DONE_DELETE_COLLECTION => done_delete_collection(params),
        DONE_DELETE_DOCUMENT => done_delete_document(params),
        other => json!({"ok": true, "ignored": other}),
    }
}

/// Akcja `set-graph-enabled`: utrwala config warstwy grafu (per-instancja) i
/// przerenderowuje CALY shell, bo zmiana wlacza/wylacza zakladki Graf/Konflikty (locked).
/// Wartosc "1"/"true" => on, reszta => off - `lib.rs::graph_enabled()` to JEDYNE zrodlo
/// prawdy dla logiki; tu zapisujemy ten sam klucz instancyjny (Durable, NIE per-sesja:
/// to ustawienie instancji, ma przetrwac restart i obowiazywac wszystkich userow panelu).
fn action_set_graph_enabled(params: &JsonValue) -> JsonValue {
    let raw = params
        .get("value")
        .and_then(|v| v.as_str())
        .unwrap_or("0")
        .trim();
    let on = raw.eq_ignore_ascii_case("1") || raw.eq_ignore_ascii_case("true");
    let stored = if on { "1" } else { "0" };
    if let Err(e) = crate::state_set(
        crate::GRAPH_ENABLED_STATE_KEY,
        stored.as_bytes(),
        crate::StateTier::Durable,
    ) {
        return json!({"ok": false, "error": format!("graph setting not stored: {e:?}")});
    }
    // Re-render: sidebar (Badge grafu na kartach) + workspace (NavTabs Graf/Konflikty
    // zmieniaja stan locked, przelacznik pokazuje nowa wartosc) na aktualnej zakladce.
    send_sidebar();
    send_workspace(&active_tab());
    json!({"ok": true, "graph_enabled": on})
}

/// Zapis wartosci pola formularza do KV scope'owanego na biezaca sesje panelu
/// (`f:{user}:{epoch}:{field}`). Ephemeral: wartosci pol to stan jednej sesji UI,
/// nie ma sensu utrwalac ich na dysku ani dzielic miedzy sesjami - RAM-only znika
/// z instancja i nie zostawia osieroconych wpisow po restarcie.
fn set_kv(field: &str, value: &str) {
    let _ = crate::state_set(
        &session_key(field),
        value.as_bytes(),
        crate::StateTier::Ephemeral,
    );
}

/// Odczyt zebranej wartosci pola formularza z KV biezacej sesji (zapisanej przez
/// `set-field` on-change). Submit czyta wartosci STAD, bo klik submita nie niesie
/// wartosci inputow. Pusty/biały ciag -> None. Klucz per-sesja => brak przeciekow.
fn field_value(field: &str) -> Option<String> {
    crate::state_get(&session_key(field))
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Akcja `set-field`: zapisuje wartosc pola (input/textarea/select) do KV pod
/// kluczem `field` (z handler.params). Wartosc przychodzi w `value` (detail eventu
/// `change`). Pusty `value` tez zapisujemy (czysci pole) - dzieki temu skasowanie
/// tresci jest widoczne dla submita. NIE przerenderowuje panelu (bind reaktywny
/// trzyma widok inputu; re-render zabilby focus przy kazdym keystroke/commit).
fn action_set_field(params: &JsonValue) -> JsonValue {
    let field = match params.get("field").and_then(|v| v.as_str()) {
        Some(f) if !f.is_empty() => f,
        None => return json!({"ok": false, "error": "missing 'field'"}),
        _ => return json!({"ok": false, "error": "empty 'field'"}),
    };
    if !is_known_field(field) {
        return json!({"ok": false, "error": format!("unknown field: {field}")});
    }
    let value = params.get("value").and_then(|v| v.as_str()).unwrap_or("");
    set_kv(field, value.trim());
    json!({"ok": true, "field": field})
}

/// Allowlista pol formularza, ktore `set-field` moze zapisac do KV. Zapobiega
/// zapisaniu dowolnego klucza KV przez spreparowany action param.
fn is_known_field(field: &str) -> bool {
    matches!(
        field,
        SP_NEW_COLLECTION | SP_SIDEBAR_SEARCH | SP_CHAT_INPUT | SP_GRAPH_QUERY | SP_CONFLICT_STATUS
    )
}

/// Czysty parser detailu eventu `upload_complete` -> (doc_ref, mime, filename).
/// Renderer emituje `{doc_ref, filename, mime, name, size}`; `name` jest aliasem
/// `filename`. A missing required field gives the status to show.
fn parse_upload_detail(params: &JsonValue) -> Result<(String, String, String), Status> {
    let doc_ref = params
        .get("doc_ref")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or(Status::UploadNoRef)?;
    let mime = params
        .get("mime")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or(Status::UploadNoMime)?;
    let filename = params
        .get("filename")
        .or_else(|| params.get("name"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("dokument");
    Ok((doc_ref.to_string(), mime.to_string(), filename.to_string()))
}

/// Chirurgiczne odswiezenie widoku dokumentow (tabela + summary + licznik) przez
/// StatePatch - BEZ re-pushu calego slotu workspace. `send_workspace` odbudowuje
/// caly fragment zakladki (upload + lista), co niszczy `tf-file-input` w trakcie
/// uploadu i przerywa masowy upload (pliki po 2. gina po cichu). Tabela bind-uje sie
/// do `SP_DOCUMENT_ROWS`, wiec patch tego pola odswieza WYLACZNIE liste; kontrolka
/// uploadu (bind `upload_files`) zostaje nietknieta i sekwencja uploadu trwa dalej.
fn patch_documents_view(collection: &str) {
    let count = collection_doc_count(collection);
    // KV utrzymany dla hydratacji przy pelnym renderze zakladki; patch dla live UI.
    set_kv(SP_WS_DOCCOUNT, &count.to_string());
    patch_set(SP_WS_DOCCOUNT, CborValue::I64(count));
    patch_set(SP_DOCUMENT_ROWS, load_document_rows(collection));
    patch_set(SP_INGEST_SUMMARY, load_ingest_summary(collection));
}

/// Akcja `ingest-uploaded`: wpiecie uploadu (upload_complete -> ingest). FileInput
/// emituje `upload_complete` z detail `{doc_ref, filename, mime, name, size}` PO
/// chunked-uploadzie hosta do document store; `doc_ref` to id bloba czytelny przez
/// document_get. Uruchamiamy pelny ingest na wybranej kolekcji (parse->chunk->embedding).
fn action_ingest_uploaded(params: &JsonValue) -> JsonValue {
    let collection = selected_collection();
    if collection.is_empty() {
        show_status(Status::IngestNoCollection);
        return json!({"ok": false, "error": "no collection selected"});
    }
    let (doc_ref, mime, filename) = match parse_upload_detail(params) {
        Ok(parts) => parts,
        Err(status) => {
            show_status(status);
            return json!({"ok": false, "error": status.key()});
        }
    };

    // Enqueue-only: zwraca natychmiast (status 'queued'), pipeline mieli w tle
    // scheduled worker `ingest_drain`. Dzieki temu upload_complete nie blokuje
    // polaczenia i masowy upload wielu plikow przechodzi bez czekania na ingest.
    let res = crate::handle_ingest_document(&json!({
        "collection_id": collection,
        "doc_id_blob": doc_ref,
        "filename": filename,
        "mime": mime,
    }));
    if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        let status = res
            .get("data")
            .and_then(|d| d.get("status"))
            .and_then(|s| s.as_str())
            .unwrap_or("");
        let shown = if status == "duplicate" {
            Status::IngestDuplicate
        } else {
            Status::IngestQueued
        };
        show_status_with(shown, vec![("filename", text_arg(&filename))]);
    } else {
        match tool_error(&res) {
            Some(error) => show_status_with(
                Status::IngestFailed,
                vec![
                    ("filename", text_arg(&filename)),
                    ("error", text_arg(error)),
                ],
            ),
            None => show_status_with(
                Status::IngestFailedUnknown,
                vec![("filename", text_arg(&filename))],
            ),
        }
    }
    // Chirurgiczne odswiezenie listy (nowy dokument jako 'pending') - NIE wolno
    // re-pushowac calej zakladki, bo zabija to file-input trwajacego uploadu.
    patch_documents_view(&collection);
    res
}

fn action_create_collection(_params: &JsonValue) -> JsonValue {
    // Wartosc inputu czytamy z KV (zapisana przez `set-field`), bo klik submita
    // nie niesie wartosci pola.
    let name = match field_value(SP_NEW_COLLECTION) {
        Some(n) => n,
        None => {
            show_status(Status::CreateNoName);
            return json!({"ok": false, "error": "no name"});
        }
    };
    let res = crate::handle_create_collection(&json!({ "name": name }));
    if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        show_status_with(Status::CreateDone, vec![("name", text_arg(&name))]);
        // Zamknij inline-create i wyczysc pole nazwy; nowa kolekcja staje sie aktywna,
        // wiec ustaw wybor i otworz workspace na czacie.
        set_kv(SP_NEW_COLLECTION, "");
        set_kv(SP_CREATE_OPEN, "0");
        if let Some(id) = res
            .get("data")
            .and_then(|d| d.get("collection_id"))
            .and_then(|v| v.as_str())
        {
            select_collection(id, &name);
        }
        send_sidebar();
        send_workspace(TAB_CHAT);
    } else {
        show_tool_error(&res);
        send_sidebar();
    }
    res
}

fn action_delete_collection(_params: &JsonValue) -> JsonValue {
    // Usuwamy AKTUALNIE wybrana baze (przycisk w naglowku workspace), nie wiersz tabeli.
    let id = selected_collection();
    if id.is_empty() {
        return json!({"ok": false, "error": "no collection selected"});
    }
    // Deleting vectors chunk by chunk grows with the collection, so it runs as
    // a job. The queue mark set here hides the collection at once and keeps
    // the drain off it while the job waits; a deletion the job cannot finish
    // is completed by the ingest drain.
    let table = crate::DeletionTable::Collections;
    let stamp = match crate::queue_deletion(table, &id) {
        Ok(Some(stamp)) => stamp,
        Ok(None) => {
            show_status(Status::CollectionGone);
            send_sidebar();
            return json!({"ok": false, "error": "no collection"});
        }
        Err(e) => {
            show_status_with(Status::DeleteStartFailed, vec![("error", text_arg(&e))]);
            return json!({"ok": false, "error": e});
        }
    };
    let job = match start_job(
        JOB_DELETE_COLLECTION,
        json!({ "collection_id": id }),
        DONE_DELETE_COLLECTION,
    ) {
        Ok(job) => job,
        Err(e) => {
            crate::unqueue_deletion(table, &id, stamp);
            show_job_start_error(&e);
            return json!({"ok": false, "error": e.to_string()});
        }
    };
    show_status(Status::CollectionDeleting);
    // Wyczysc wybor - workspace wroci do EmptyState.
    set_kv(SP_SELECTED_COLLECTION, "");
    set_kv(SP_SELECTED_COLLECTION_NAME, "");
    set_kv(SP_WS_DOCCOUNT, "");
    send_sidebar();
    send_workspace(TAB_CHAT);
    json!({"ok": true, "job_id": job})
}

fn action_open_collection(params: &JsonValue) -> JsonValue {
    let id = match row_key(params, "id") {
        Some(id) => id,
        None => return json!({"ok": false, "error": "missing collection_id"}),
    };
    let name = collection_name(&id).unwrap_or_else(|| id.clone());
    select_collection(&id, &name);
    // Re-push sidebar (akcent aktywnej karty) + workspace na czacie (domyslna zakladka).
    send_sidebar();
    send_workspace(TAB_CHAT);
    json!({"ok": true, "collection_id": id})
}

/// Ustawia wybrana baze w KV sesji: id, czysta nazwa i licznik dokumentow do naglowka.
fn select_collection(id: &str, name: &str) {
    set_kv(SP_SELECTED_COLLECTION, id);
    set_kv(SP_SELECTED_COLLECTION_NAME, name);
    refresh_ws_doc_count(id);
}

/// Odswieza licznik dokumentow wybranej bazy (Tag w naglowku workspace).
fn refresh_ws_doc_count(id: &str) {
    let count = collection_doc_count(id);
    set_kv(SP_WS_DOCCOUNT, &count.to_string());
}

/// Document count of the selected collection kept for the header tag.
fn stored_doc_count() -> i64 {
    field_value(SP_WS_DOCCOUNT)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn action_delete_document(params: &JsonValue) -> JsonValue {
    let id = match row_key(params, "id") {
        Some(id) => id,
        None => return json!({"ok": false, "error": "missing document_id"}),
    };
    // The queue mark hides the document at once and keeps the drain from
    // ingesting or deleting it while the job waits; vectors and graph rows
    // go in the job.
    let table = crate::DeletionTable::Documents;
    let stamp = match crate::queue_deletion(table, &id) {
        Ok(Some(stamp)) => stamp,
        Ok(None) => {
            show_status(Status::DocumentGone);
            patch_documents_view(&selected_collection());
            return json!({"ok": false, "error": "no document"});
        }
        Err(e) => {
            show_status_with(Status::DeleteStartFailed, vec![("error", text_arg(&e))]);
            return json!({"ok": false, "error": e});
        }
    };
    let res = match start_job(
        JOB_DELETE_DOCUMENT,
        json!({ "document_id": id }),
        DONE_DELETE_DOCUMENT,
    ) {
        Ok(job) => {
            show_status(Status::DocumentDeleting);
            json!({"ok": true, "job_id": job})
        }
        Err(e) => {
            crate::unqueue_deletion(table, &id, stamp);
            show_job_start_error(&e);
            json!({"ok": false, "error": e.to_string()})
        }
    };
    patch_documents_view(&selected_collection());
    res
}

fn action_ask(_params: &JsonValue) -> JsonValue {
    // Pytanie z KV (zapisane przez `set-field`); kolekcja z aktualnego wyboru sidebara.
    let question = match field_value(SP_CHAT_INPUT) {
        Some(q) => q,
        None => {
            show_status(Status::AskNoQuestion);
            return json!({"ok": false, "error": "no question"});
        }
    };
    let collection = selected_collection();
    if collection.is_empty() {
        show_status(Status::AskNoCollection);
        return json!({"ok": false, "error": "no collection"});
    }
    // One question per tab at a time: answers are appended to the history in
    // the order they finish, so a second one would interleave with the first.
    let now = crate::now_unix_ms();
    if let Some(earlier) = pending_ask() {
        if !ask_expired(&earlier, now) {
            show_status(Status::AskBusy);
            return json!({"ok": false, "error": "question in flight"});
        }
        // Its binding ended without a completion: close the question so the
        // history does not end on it.
        append_answer(
            ask_collection(&earlier),
            "",
            Some(ChatNotice::Lost),
            Vec::new(),
        );
    }
    if let Err(e) = crate::check_collection_live(&collection) {
        match &e {
            crate::CollectionUnavailable::Missing => show_status(Status::AskCollectionMissing),
            crate::CollectionUnavailable::CheckFailed(error) => show_status_with(
                Status::AskCollectionCheckFailed,
                vec![("error", text_arg(error))],
            ),
        }
        return json!({"ok": false, "error": e.to_string()});
    }

    // The query flow runs in Core and Core streams its answer into the panel
    // state, so this action returns at once; `ask_done-<token>` keeps the
    // answer and its sources once the stream ends.
    let token = next_ask_token(now);
    let options = crate::ask_options(&collection, None);
    let bound = tentaflow_addon_sdk::generate_stream_start(
        &question,
        Some(crate::QUERY_FLOW_MODEL),
        options,
    )
    .and_then(|stream| {
        stream.bind_to_panel(
            state_path(SP_ASK_ANSWER),
            state_path(SP_ASK_STREAMING),
            None,
            Some(&format!("{ASK_DONE_PREFIX}{token}")),
        )
    });
    if let Err(e) = bound {
        match e {
            crate::AbiError::QuotaExceeded => show_status(Status::AskQuota),
            other => show_status_with(
                Status::AskStartFailed,
                vec![("error", text_arg(&format!("{other:?}")))],
            ),
        }
        return json!({"ok": false, "error": format!("{e:?}")});
    }
    set_kv(
        SP_ASK_PENDING,
        &json!({ "token": token, "collection_id": collection, "started_ms": now as u64 })
            .to_string(),
    );

    // Dopisz pytanie usera do historii i wyczysc pole wejscia (UI + KV).
    append_question(&collection, &question);
    set_kv(SP_CHAT_INPUT, "");
    show_status(Status::AskRunning);
    send_workspace(TAB_CHAT);
    json!({"ok": true})
}

fn action_explore_graph(params: &JsonValue, from_neighbor: bool) -> JsonValue {
    // Z sasiada bierzemy node_id (klucz wiersza), z pola tekstowego entity_query.
    let req = if from_neighbor {
        match row_key(params, "key").or_else(|| row_key(params, "id")) {
            Some(node_id) => json!({ "node_id": node_id }),
            None => return json!({"ok": false, "error": "no neighbour node_id"}),
        }
    } else {
        // Zapytanie tekstowe czytane z KV (zapisane przez `set-field` on-change).
        match field_value(SP_GRAPH_QUERY) {
            Some(q) => json!({ "entity_query": q }),
            None => {
                show_status(Status::GraphNoQuery);
                return json!({"ok": false, "error": "no query"});
            }
        }
    };

    let res = crate::handle_graph_explore(&req);
    if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        show_tool_error(&res);
        patch_set(SP_GRAPH_CENTER_SHOWN, CborValue::Bool(false));
        patch_set(SP_NEIGHBOR_ROWS, CborValue::Array(vec![]));
        patch_set(SP_FACT_ROWS, CborValue::Array(vec![]));
        return res;
    }
    let data = res.get("data").cloned().unwrap_or(json!({}));
    let center_name = data
        .get("center")
        .and_then(|c| c.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("");
    let neighbors = data
        .get("neighbors")
        .and_then(|n| n.as_array())
        .cloned()
        .unwrap_or_default();
    let facts = data
        .get("facts")
        .and_then(|f| f.as_array())
        .cloned()
        .unwrap_or_default();

    let neighbor_rows: Vec<JsonValue> = neighbors
        .iter()
        .map(|n| {
            json!({
                "key": n.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "name": n.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                "rel": n.get("rel").and_then(|v| v.as_str()).unwrap_or(""),
                "weight": fmt_score(n.get("weight")),
            })
        })
        .collect();
    let fact_rows: Vec<JsonValue> = facts
        .iter()
        .map(|f| {
            json!({
                "fact_key": f.get("fact_key").and_then(|v| v.as_str()).unwrap_or(""),
                "source": f.get("source").and_then(|v| v.as_str()).unwrap_or(""),
                "rel": f.get("rel").and_then(|v| v.as_str()).unwrap_or(""),
                "target": f.get("target").and_then(|v| v.as_str()).unwrap_or(""),
                "provenance_document_id": f.get("provenance_document_id").and_then(|v| v.as_str()).unwrap_or("-"),
            })
        })
        .collect();

    patch_set(SP_GRAPH_CENTER, CborValue::Text(center_name.into()));
    patch_set(SP_GRAPH_CENTER_SHOWN, CborValue::Bool(true));
    patch_set(SP_NEIGHBOR_ROWS, rows_to_cbor(neighbor_rows));
    patch_set(SP_FACT_ROWS, rows_to_cbor(fact_rows));
    show_status_with(
        Status::GraphFound,
        vec![
            ("neighbors", CborValue::U64(neighbors.len() as u64)),
            ("facts", CborValue::U64(facts.len() as u64)),
        ],
    );
    res
}

fn action_conflict_detail(params: &JsonValue) -> JsonValue {
    let dedup_key = match row_key(params, "dedup_key") {
        Some(k) => k,
        None => return json!({"ok": false, "error": "no dedup_key"}),
    };
    let res = crate::handle_conflict_detail(&json!({ "dedup_key": dedup_key }));
    if !res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        show_tool_error(&res);
        return res;
    }
    let d = res.get("data").cloned().unwrap_or(json!({}));
    patch_set(
        SP_CONFLICT_DETAIL,
        cbor_from_json(&conflict_detail_state(Some(&d))),
    );
    show_status(Status::ConflictLoaded);
    res
}

fn action_approve_escalated(params: &JsonValue) -> JsonValue {
    // Reczne zatwierdzenie eskalowanego: zwyciezca = pierwszy aktywny fakt grupy
    // (keep_winner). Gdy grupa nie ma jednoznacznego zwyciezcy, admin uzywa
    // szczegolow + recznego wywolania resolve_escalated; tu szybka sciezka.
    let dedup_key = match row_key(params, "dedup_key") {
        Some(k) => k,
        None => return json!({"ok": false, "error": "no dedup_key"}),
    };
    let detail = crate::handle_conflict_detail(&json!({ "dedup_key": dedup_key }));
    let data = detail.get("data").cloned().unwrap_or(json!({}));
    let status = data.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if status != "escalated" {
        show_status(Status::ConflictNotEscalated);
        return json!({"ok": false, "error": "conflict not escalated"});
    }
    let conflict_id = data.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let winner = data
        .get("members")
        .and_then(|m| m.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|f| f.get("active").and_then(|a| a.as_bool()).unwrap_or(false))
        })
        .and_then(|f| f.get("fact_key").and_then(|k| k.as_str()))
        .map(|s| s.to_string());
    let winner = match winner {
        Some(w) => w,
        None => {
            show_status(Status::ConflictNoWinner);
            return json!({"ok": false, "error": "no winner"});
        }
    };
    let res = crate::handle_resolve_escalated(&json!({
        "conflict_id": conflict_id,
        "action": "keep_winner",
        "winner_fact_key": winner,
    }));
    if res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        show_status(Status::ConflictResolved);
        send_workspace(TAB_CONFLICTS);
    } else {
        show_tool_error(&res);
    }
    res
}

fn action_run_agent(agent: Agent) -> JsonValue {
    // A_res calls the model once per conflict and the scans walk the whole
    // ledger: a job, reporting back through `agent-done`.
    match start_job(JOB_AGENT, json!({ "tool": agent.tool() }), DONE_AGENT) {
        Ok(job) => {
            show_status(agent.status(AgentStage::Running));
            json!({"ok": true, "job_id": job})
        }
        Err(JobStartError::Quota) => {
            show_status(agent.status(AgentStage::Quota));
            json!({"ok": false, "error": JobStartError::Quota.to_string()})
        }
        Err(JobStartError::Failed(e)) => {
            show_status_with(
                agent.status(AgentStage::StartFailed),
                vec![("error", text_arg(&e))],
            );
            json!({"ok": false, "error": e})
        }
    }
}

// =============================================================================
// Agents of the conflicts tab
// =============================================================================

/// An agent the conflicts tab runs by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Agent {
    /// A_det: conflict detection over the fact ledger.
    ConflictScan,
    /// A_res: adjudication of open conflicts.
    ConflictResolve,
    /// A_uni: merge of duplicate entities.
    EntityMerge,
}

/// Where an agent run stands, for its status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentStage {
    Running,
    Done,
    Error,
    ErrorUnknown,
    Quota,
    StartFailed,
}

impl Agent {
    const ALL: [Agent; 3] = [
        Agent::ConflictScan,
        Agent::ConflictResolve,
        Agent::EntityMerge,
    ];

    /// Tool the job runs; also how the job's params and result name the agent.
    fn tool(self) -> &'static str {
        match self {
            Agent::ConflictScan => "conflict_scan",
            Agent::ConflictResolve => "conflict_resolve",
            Agent::EntityMerge => "entity_merge_scan",
        }
    }

    fn from_tool(tool: &str) -> Option<Agent> {
        Agent::ALL.into_iter().find(|a| a.tool() == tool)
    }

    fn action_id(self) -> &'static str {
        match self {
            Agent::ConflictScan => "run-conflict-scan",
            Agent::ConflictResolve => "run-conflict-resolve",
            Agent::EntityMerge => "run-entity-merge-scan",
        }
    }

    fn button_id(self) -> &'static str {
        match self {
            Agent::ConflictScan => "conf-scan",
            Agent::ConflictResolve => "conf-resolve",
            Agent::EntityMerge => "conf-merge",
        }
    }

    fn button_key(self) -> &'static str {
        match self {
            Agent::ConflictScan => "conflicts.agent.scan",
            Agent::ConflictResolve => "conflicts.agent.resolve",
            Agent::EntityMerge => "conflicts.agent.merge",
        }
    }

    fn status(self, stage: AgentStage) -> Status {
        use AgentStage as S;
        match (self, stage) {
            (Agent::ConflictScan, S::Running) => Status::ScanRunning,
            (Agent::ConflictScan, S::Done) => Status::ScanDone,
            (Agent::ConflictScan, S::Error) => Status::ScanError,
            (Agent::ConflictScan, S::ErrorUnknown) => Status::ScanErrorUnknown,
            (Agent::ConflictScan, S::Quota) => Status::ScanQuota,
            (Agent::ConflictScan, S::StartFailed) => Status::ScanStartFailed,
            (Agent::ConflictResolve, S::Running) => Status::ResolveRunning,
            (Agent::ConflictResolve, S::Done) => Status::ResolveDone,
            (Agent::ConflictResolve, S::Error) => Status::ResolveError,
            (Agent::ConflictResolve, S::ErrorUnknown) => Status::ResolveErrorUnknown,
            (Agent::ConflictResolve, S::Quota) => Status::ResolveQuota,
            (Agent::ConflictResolve, S::StartFailed) => Status::ResolveStartFailed,
            (Agent::EntityMerge, S::Running) => Status::MergeRunning,
            (Agent::EntityMerge, S::Done) => Status::MergeDone,
            (Agent::EntityMerge, S::Error) => Status::MergeError,
            (Agent::EntityMerge, S::ErrorUnknown) => Status::MergeErrorUnknown,
            (Agent::EntityMerge, S::Quota) => Status::MergeQuota,
            (Agent::EntityMerge, S::StartFailed) => Status::MergeStartFailed,
        }
    }
}

// =============================================================================
// Background jobs (`job.<name>`) and their completion actions
// =============================================================================

/// Param carrying the starting tab's epoch into a job: the job writes that
/// tab's session fields, and Core addresses the job's messages to that tab.
pub const JOB_EPOCH_PARAM: &str = "panel_epoch";

const JOB_AGENT: &str = "agent";
const JOB_DELETE_COLLECTION: &str = "delete-collection";
const JOB_DELETE_DOCUMENT: &str = "delete-document";

/// Completion action ids. None may appear in a component or handler of the
/// panel: Core refuses a completion the browser could call.
const DONE_AGENT: &str = "agent-done";
const DONE_DELETE_COLLECTION: &str = "delete-collection-done";
const DONE_DELETE_DOCUMENT: &str = "delete-document-done";

/// Why a job did not start.
#[derive(Debug, PartialEq)]
enum JobStartError {
    /// Too many jobs queued for the addon.
    Quota,
    /// Any other refusal, as the host reported it.
    Failed(String),
}

impl std::fmt::Display for JobStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobStartError::Quota => f.write_str("job quota exceeded"),
            JobStartError::Failed(e) => f.write_str(e),
        }
    }
}

/// Status line of a job that did not start (deletions; agents name themselves).
fn show_job_start_error(error: &JobStartError) {
    match error {
        JobStartError::Quota => show_status(Status::JobQuota),
        JobStartError::Failed(e) => {
            show_status_with(Status::JobStartFailed, vec![("error", text_arg(e))])
        }
    }
}

/// Starts job `name` for the current tab.
fn start_job(
    name: &str,
    mut params: JsonValue,
    on_complete: &str,
) -> Result<String, JobStartError> {
    params[JOB_EPOCH_PARAM] = json!(panel_epoch());
    tentaflow_addon_sdk::job_start(name, &params, Some(on_complete))
        .map(|id| id.as_str().to_string())
        .map_err(|e| match e {
            crate::AbiError::QuotaExceeded => JobStartError::Quota,
            other => JobStartError::Failed(format!("{other:?}")),
        })
}

/// Runs job handler `job.<name>`. Session user and epoch are already set.
pub fn handle_job(name: &str, params: &JsonValue) -> JsonValue {
    match name {
        JOB_AGENT => job_agent(params),
        JOB_DELETE_COLLECTION => {
            crate::handle_delete_collection(params, crate::DeletionStart::QueuedJob)
        }
        JOB_DELETE_DOCUMENT => {
            crate::handle_delete_document(params, crate::DeletionStart::QueuedJob)
        }
        other => json!({"ok": false, "error": format!("unknown job: {other}")}),
    }
}

fn job_agent(params: &JsonValue) -> JsonValue {
    let tool = params
        .get("tool")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let mut res = match Agent::from_tool(tool) {
        Some(Agent::ConflictScan) => crate::handle_conflict_scan(&json!({})),
        Some(Agent::ConflictResolve) => crate::handle_conflict_resolve(&json!({})),
        Some(Agent::EntityMerge) => crate::handle_entity_merge_scan(&json!({})),
        None => json!({"ok": false, "error": "unknown agent"}),
    };
    // The completion names the agent in its status line.
    res["tool"] = json!(tool);
    res
}

/// How a job ended, read from its completion params.
#[derive(Debug)]
enum JobEnd {
    /// The handler returned; its JSON result.
    Returned(JsonValue),
    /// The handler ran past 10 min.
    TimedOut,
    /// The handler failed; the host's error text, when it gave one.
    Failed(Option<String>),
}

fn job_end(params: &JsonValue) -> JobEnd {
    match params
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
    {
        "ok" => JobEnd::Returned(params.get("result").cloned().unwrap_or(JsonValue::Null)),
        "timed_out" => JobEnd::TimedOut,
        _ => JobEnd::Failed(
            params
                .get("error")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        ),
    }
}

/// Whether a returned job result reports success.
fn result_ok(res: &JsonValue) -> bool {
    res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false)
}

// =============================================================================
// The question in flight (bound answer stream) and its completion
// =============================================================================

/// Prefix of the completion action of a question; the token after it names
/// the question, so a late completion of an older one is told apart.
const ASK_DONE_PREFIX: &str = "ask_done-";

/// Session key of the question in flight: `{token, collection_id, started_ms}`.
const SP_ASK_PENDING: &str = "ask_pending";

/// Session key of the last token handed out.
const SP_ASK_SEQ: &str = "ask_seq";

/// A binding Core ends without a completion (panel reset, addon stopped)
/// leaves its question pending; Core ends every binding within 180 s, so one
/// older than this has no completion coming and no longer blocks a new one.
const ASK_PENDING_TTL_MS: u128 = 200_000;

/// The question in flight in this tab, if any.
fn pending_ask() -> Option<JsonValue> {
    crate::state_get(&session_key(SP_ASK_PENDING))
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<JsonValue>(&b).ok())
        .filter(|v| !ask_token(v).is_empty())
}

fn ask_token(pending: &JsonValue) -> &str {
    pending
        .get("token")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
}

fn ask_collection(pending: &JsonValue) -> &str {
    pending
        .get("collection_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
}

fn ask_expired(pending: &JsonValue, now_ms: u128) -> bool {
    let started = pending
        .get("started_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u128;
    now_ms.saturating_sub(started) > ASK_PENDING_TTL_MS
}

/// A token unique within the tab's session: a counter, plus the time so a
/// restarted instance (counter back at 0) cannot reuse one.
fn next_ask_token(now_ms: u128) -> String {
    let seq = field_value(SP_ASK_SEQ)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    set_kv(SP_ASK_SEQ, &seq.to_string());
    format!("{now_ms}-{seq}")
}

/// Why an answer stream ended short of a whole answer (`finish_reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopReason {
    /// The model's own answer length limit.
    Length,
    /// Core's 64 KiB text cap.
    Cap,
    /// No progress for 60 s.
    Stall,
    /// The 180 s answer deadline.
    Deadline,
    /// Replaced by a newer stream.
    Replaced,
    /// Generation failed (any reason Core does not name).
    Error,
}

impl StopReason {
    const ALL: [StopReason; 6] = [
        StopReason::Length,
        StopReason::Cap,
        StopReason::Stall,
        StopReason::Deadline,
        StopReason::Replaced,
        StopReason::Error,
    ];

    /// The reason a `finish_reason` names; one Core does not name is an error.
    fn parse(finish_reason: &str) -> StopReason {
        StopReason::ALL
            .into_iter()
            .find(|r| r.name() == finish_reason)
            .unwrap_or(StopReason::Error)
    }

    /// `finish_reason` of the stream.
    fn name(self) -> &'static str {
        match self {
            StopReason::Length => "length",
            StopReason::Cap => "cap",
            StopReason::Stall => "stall",
            StopReason::Deadline => "deadline",
            StopReason::Replaced => "replaced",
            StopReason::Error => "error",
        }
    }

    /// Status of a question that kept part of an answer.
    fn partial_status(self) -> Status {
        match self {
            StopReason::Length => Status::AskPartialLength,
            StopReason::Cap => Status::AskPartialCap,
            StopReason::Stall => Status::AskPartialStall,
            StopReason::Deadline => Status::AskPartialDeadline,
            StopReason::Replaced => Status::AskPartialReplaced,
            StopReason::Error => Status::AskPartialError,
        }
    }

    /// Status of a question that kept nothing.
    fn failed_status(self) -> Status {
        match self {
            StopReason::Length => Status::AskFailedLength,
            StopReason::Cap => Status::AskFailedCap,
            StopReason::Stall => Status::AskFailedStall,
            StopReason::Deadline => Status::AskFailedDeadline,
            StopReason::Replaced => Status::AskFailedReplaced,
            StopReason::Error => Status::AskFailedError,
        }
    }
}

/// UI text an answer in the history carries besides its own text, kept as
/// an i18n key (`notice`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatNotice {
    /// A whole answer with no text.
    Empty,
    /// The completion never arrived.
    Lost,
    /// Under a cut answer: why it is incomplete.
    Cut(StopReason),
    /// Instead of an answer: why there is none.
    Failed(StopReason),
}

impl ChatNotice {
    fn all() -> impl Iterator<Item = ChatNotice> {
        [ChatNotice::Empty, ChatNotice::Lost]
            .into_iter()
            .chain(StopReason::ALL.into_iter().map(ChatNotice::Cut))
            .chain(StopReason::ALL.into_iter().map(ChatNotice::Failed))
    }

    fn key(self) -> &'static str {
        match self {
            ChatNotice::Empty => "chat.notice.empty",
            ChatNotice::Lost => "chat.notice.lost",
            ChatNotice::Cut(r) => match r {
                StopReason::Length => "chat.notice.cut.length",
                StopReason::Cap => "chat.notice.cut.cap",
                StopReason::Stall => "chat.notice.cut.stall",
                StopReason::Deadline => "chat.notice.cut.deadline",
                StopReason::Replaced => "chat.notice.cut.replaced",
                StopReason::Error => "chat.notice.cut.error",
            },
            ChatNotice::Failed(r) => match r {
                StopReason::Length => "chat.notice.failed.length",
                StopReason::Cap => "chat.notice.failed.cap",
                StopReason::Stall => "chat.notice.failed.stall",
                StopReason::Deadline => "chat.notice.failed.deadline",
                StopReason::Replaced => "chat.notice.failed.replaced",
                StopReason::Error => "chat.notice.failed.error",
            },
        }
    }

    /// The notice a stored key names; anything else is not shown.
    fn from_key(key: &str) -> Option<ChatNotice> {
        ChatNotice::all().find(|n| n.key() == key)
    }

    /// A side note under an answer (muted), not the bubble's message itself.
    fn is_note(self) -> bool {
        matches!(self, ChatNotice::Empty | ChatNotice::Cut(_))
    }
}

/// What a finished question leaves: the bubble's text and notice, the sources
/// it keeps and the status line.
#[derive(Debug, PartialEq)]
struct AskOutcome {
    content: String,
    notice: Option<ChatNotice>,
    citations: Vec<JsonValue>,
    status: Status,
}

/// Reads the completion of a question. Only `stop` is a whole answer; a cut
/// one keeps its text with a notice, and an empty failed one becomes an error
/// bubble, so the history never ends with an unanswered question.
fn ask_outcome(finish_reason: &str, text: &str, citations: &[JsonValue]) -> AskOutcome {
    let text = text.trim();
    if finish_reason == "stop" {
        return AskOutcome {
            content: text.to_string(),
            notice: text.is_empty().then_some(ChatNotice::Empty),
            citations: citations.to_vec(),
            status: Status::AskDone,
        };
    }
    let why = StopReason::parse(finish_reason);
    if text.is_empty() {
        return AskOutcome {
            content: String::new(),
            notice: Some(ChatNotice::Failed(why)),
            citations: Vec::new(),
            status: why.failed_status(),
        };
    }
    AskOutcome {
        content: text.to_string(),
        notice: Some(ChatNotice::Cut(why)),
        // Sources come only with an answer that reached its end.
        citations: citations.to_vec(),
        status: why.partial_status(),
    }
}

/// Longest excerpt of a cited fragment kept in the history.
const CITATION_EXCERPT_CHARS: usize = 240;

/// The part of a cited fragment the history keeps: its number in the answer,
/// the document's name, where in it, and a short excerpt. `name_of` resolves
/// a document id to its file name.
fn compact_citation(c: &JsonValue, name_of: &dyn Fn(&str) -> Option<String>) -> Option<JsonValue> {
    let n = c.get("n").and_then(|v| v.as_u64())?;
    let doc_id = c.get("doc_id").and_then(|v| v.as_str()).unwrap_or_default();
    let name = c
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| (!doc_id.is_empty()).then(|| name_of(doc_id)).flatten())
        .unwrap_or_else(|| doc_id.to_string());
    let excerpt = c
        .get("text")
        .and_then(|v| v.as_str())
        .map(|t| {
            truncate_chars(
                &t.split_whitespace().collect::<Vec<_>>().join(" "),
                CITATION_EXCERPT_CHARS,
            )
        })
        .unwrap_or_default();
    Some(json!({
        "n": n,
        "name": name,
        "location": c.get("location").and_then(|v| v.as_str()).unwrap_or_default(),
        "excerpt": excerpt,
    }))
}

/// Sources under an answer, as Markdown data: one numbered line per cited
/// fragment. The header above them is a translated text of its own.
fn sources_markdown(citations: &[JsonValue]) -> String {
    citations
        .iter()
        .filter_map(|c| {
            let n = c.get("n").and_then(|v| v.as_u64())?;
            let name = c.get("name").and_then(|v| v.as_str()).unwrap_or_default();
            let location = c
                .get("location")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let excerpt = c
                .get("excerpt")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let mut line = format!("- [{n}] **{name}**");
            if !location.is_empty() {
                line.push_str(&format!(" ({location})"));
            }
            if !excerpt.is_empty() {
                line.push_str(&format!(" - _{excerpt}_"));
            }
            Some(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Host-only completion of a question (see `action_ask`): keeps the answer and
/// its sources in the history of the question's collection.
fn done_ask(token: &str, params: &JsonValue) -> JsonValue {
    let Some(pending) = pending_ask() else {
        return json!({"ok": true, "stale": true});
    };
    // A late completion of a question this tab already gave up on.
    if ask_token(&pending) != token {
        return json!({"ok": true, "stale": true});
    }
    set_kv(SP_ASK_PENDING, "");
    let collection = ask_collection(&pending).to_string();
    let reason = params
        .get("finish_reason")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let text = params
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let citations: Vec<JsonValue> = params
        .get("citations")
        .and_then(|v| v.as_array())
        .map(|given| {
            given
                .iter()
                .filter_map(|c| compact_citation(c, &crate::document_filename))
                .collect()
        })
        .unwrap_or_default();
    let outcome = ask_outcome(reason, text, &citations);
    append_answer(
        &collection,
        &outcome.content,
        outcome.notice,
        outcome.citations,
    );
    show_status(outcome.status);
    if active_tab() == TAB_CHAT && selected_collection() == collection {
        send_workspace(TAB_CHAT);
    }
    json!({"ok": true})
}

fn done_agent(params: &JsonValue) -> JsonValue {
    let agent = params
        .get("result")
        .and_then(|r| r.get("tool"))
        .and_then(|v| v.as_str())
        .and_then(Agent::from_tool);
    match (job_end(params), agent) {
        (JobEnd::Returned(res), Some(agent)) if result_ok(&res) => {
            show_status(agent.status(AgentStage::Done));
        }
        (JobEnd::Returned(res), Some(agent)) => match tool_error(&res) {
            Some(e) => show_status_with(
                agent.status(AgentStage::Error),
                vec![("error", text_arg(e))],
            ),
            None => show_status(agent.status(AgentStage::ErrorUnknown)),
        },
        (JobEnd::Returned(res), None) => show_status_with(
            Status::AgentFailed,
            vec![(
                "error",
                text_arg(tool_error(&res).unwrap_or("unknown agent")),
            )],
        ),
        // A job that never returned has no result naming its agent.
        (JobEnd::TimedOut, _) => show_status(Status::AgentTimedOut),
        (JobEnd::Failed(Some(e)), _) => {
            show_status_with(Status::AgentFailed, vec![("error", text_arg(&e))])
        }
        (JobEnd::Failed(None), _) => show_status(Status::AgentFailedUnknown),
    }
    if active_tab() == TAB_CONFLICTS {
        send_workspace(TAB_CONFLICTS);
    }
    json!({"ok": true})
}

/// Statuses a deletion job ends with: done, cut off, failed with and without
/// the host's error text.
struct DeletionEnd {
    done: Status,
    timed_out: Status,
    failed: Status,
    failed_unknown: Status,
}

fn show_deletion_end(params: &JsonValue, end: DeletionEnd) {
    match job_end(params) {
        JobEnd::Returned(res) if result_ok(&res) => show_status(end.done),
        JobEnd::Returned(res) => show_tool_error(&res),
        JobEnd::TimedOut => show_status(end.timed_out),
        JobEnd::Failed(Some(e)) => show_status_with(end.failed, vec![("error", text_arg(&e))]),
        JobEnd::Failed(None) => show_status(end.failed_unknown),
    }
}

fn done_delete_collection(params: &JsonValue) -> JsonValue {
    show_deletion_end(
        params,
        DeletionEnd {
            done: Status::CollectionDeleted,
            timed_out: Status::CollectionDeleteTimedOut,
            failed: Status::CollectionDeleteFailed,
            failed_unknown: Status::CollectionDeleteFailedUnknown,
        },
    );
    // A failed deletion keeps the collection hidden for the drain to finish;
    // the sidebar is re-sent in case the mark was taken back meanwhile.
    send_sidebar();
    json!({"ok": true})
}

fn done_delete_document(params: &JsonValue) -> JsonValue {
    show_deletion_end(
        params,
        DeletionEnd {
            done: Status::DocumentDeleted,
            timed_out: Status::DocumentDeleteTimedOut,
            failed: Status::DocumentDeleteFailed,
            failed_unknown: Status::DocumentDeleteFailedUnknown,
        },
    );
    let collection = selected_collection();
    if !collection.is_empty() && active_tab() == TAB_DOCUMENTS {
        patch_documents_view(&collection);
    }
    json!({"ok": true})
}

// =============================================================================
// Pomocnicze: klucz wiersza, formatowanie, StatePatch
// =============================================================================

/// Klucz wiersza tabeli przekazany przez host w params (pod nazwa row_key_field
/// albo generycznymi "row_key"/"id"/"key").
fn row_key(params: &JsonValue, field: &str) -> Option<String> {
    params
        .get(field)
        .or_else(|| params.get("row_key"))
        .or_else(|| params.get("id"))
        .or_else(|| params.get("key"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn collection_name(id: &str) -> Option<String> {
    let res = crate::handle_list_collections();
    res.get("data")
        .and_then(|d| d.get("collections"))
        .and_then(|c| c.as_array())
        .and_then(|cols| {
            cols.iter()
                .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
                .and_then(|c| c.get("name").and_then(|v| v.as_str()).map(str::to_string))
        })
}

/// The error text a tool result carries. It is the tool's own text (data for
/// the panel), shown as an argument of a translated status.
fn tool_error(res: &JsonValue) -> Option<&str> {
    res.get("error").and_then(|e| e.as_str())
}

/// Status line of a tool that refused or failed.
fn show_tool_error(res: &JsonValue) {
    match tool_error(res) {
        Some(e) => show_status_with(Status::ToolError, vec![("error", text_arg(e))]),
        None => show_status(Status::ToolErrorUnknown),
    }
}

fn fmt_score(v: Option<&JsonValue>) -> String {
    match v.and_then(|x| x.as_f64()) {
        Some(f) => format!("{f:.3}"),
        None => "-".to_string(),
    }
}

fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// State of the conflict detail section (`conflict_detail_view`): the
/// conflict's fields, its facts with up to two evidence passages each, and the
/// flags that show each line. `None`: nothing opened.
fn conflict_detail_state(d: Option<&JsonValue>) -> JsonValue {
    let Some(d) = d else {
        return json!({
            "shown": false,
            "has_decision": false,
            "has_members": false,
            "members": [],
        });
    };
    let text = |v: &JsonValue, name: &str, absent: &str| {
        v.get(name)
            .and_then(|x| x.as_str())
            .unwrap_or(absent)
            .to_string()
    };
    let decision = d
        .get("decision")
        .and_then(|x| x.get("action"))
        .and_then(|a| a.as_str());
    let members = d.get("members").and_then(|m| m.as_array());
    let member_rows: Vec<JsonValue> = members
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, m)| {
            let active = m.get("active").and_then(|a| a.as_bool()).unwrap_or(false);
            let passages: Vec<String> = m
                .get("evidence")
                .and_then(|e| e.as_array())
                .into_iter()
                .flatten()
                .take(2)
                .map(|e| truncate_chars(&text(e, "passage", ""), 160))
                .collect();
            json!({
                "id": i.to_string(),
                "head": text(m, "head_id", ""),
                "rel": text(m, "rel", ""),
                "tail": text(m, "tail_id", ""),
                "active": active,
                "inactive": !active,
                "evidence_1": passages.first().cloned().unwrap_or_default(),
                "has_evidence_1": !passages.is_empty(),
                "evidence_2": passages.get(1).cloned().unwrap_or_default(),
                "has_evidence_2": passages.len() > 1,
            })
        })
        .collect();
    json!({
        "shown": true,
        "type": text(d, "conflict_type", "-"),
        "head": text(d, "head_id", "-"),
        "rel": text(d, "rel", "-"),
        "status": text(d, "status", "-"),
        "has_decision": decision.is_some(),
        "decision": decision.unwrap_or_default(),
        "has_members": members.is_some(),
        "fact_count": member_rows.len(),
        "members": member_rows,
    })
}

// =============================================================================
// Status line
// =============================================================================

/// Declares the messages of the status line: variant, i18n key, argument names.
macro_rules! status_messages {
    ($($variant:ident => $key:literal [$($arg:literal),*]),+ $(,)?) => {
        /// One message of the panel's status line.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Status {
            $($variant),+
        }

        impl Status {
            const ALL: &'static [Status] = &[$(Status::$variant),+];

            fn key(self) -> &'static str {
                match self {
                    $(Status::$variant => $key),+
                }
            }

            /// Names of the `{name}` arguments its text uses.
            fn arg_names(self) -> &'static [&'static str] {
                match self {
                    $(Status::$variant => &[$($arg),*]),+
                }
            }
        }
    };
}

status_messages! {
    IngestNoCollection => "status.ingest.no_collection" [],
    UploadNoRef => "status.upload.no_ref" [],
    UploadNoMime => "status.upload.no_mime" [],
    IngestDuplicate => "status.ingest.duplicate" ["filename"],
    IngestQueued => "status.ingest.queued" ["filename"],
    IngestFailed => "status.ingest.failed" ["filename", "error"],
    IngestFailedUnknown => "status.ingest.failed_unknown" ["filename"],
    CreateNoName => "status.create.no_name" [],
    CreateDone => "status.create.done" ["name"],
    ToolError => "status.error" ["error"],
    ToolErrorUnknown => "status.error_unknown" [],
    DeleteStartFailed => "status.delete.start_failed" ["error"],
    JobQuota => "status.job.quota" [],
    JobStartFailed => "status.job.start_failed" ["error"],
    CollectionGone => "status.collection.gone" [],
    CollectionDeleting => "status.collection.deleting" [],
    CollectionDeleted => "status.collection.deleted" [],
    CollectionDeleteTimedOut => "status.collection.delete_timed_out" [],
    CollectionDeleteFailed => "status.collection.delete_failed" ["error"],
    CollectionDeleteFailedUnknown => "status.collection.delete_failed_unknown" [],
    DocumentGone => "status.document.gone" [],
    DocumentDeleting => "status.document.deleting" [],
    DocumentDeleted => "status.document.deleted" [],
    DocumentDeleteTimedOut => "status.document.delete_timed_out" [],
    DocumentDeleteFailed => "status.document.delete_failed" ["error"],
    DocumentDeleteFailedUnknown => "status.document.delete_failed_unknown" [],
    AskNoQuestion => "status.ask.no_question" [],
    AskNoCollection => "status.ask.no_collection" [],
    AskBusy => "status.ask.busy" [],
    AskCollectionMissing => "status.ask.collection_missing" [],
    AskCollectionCheckFailed => "status.ask.collection_check_failed" ["error"],
    AskQuota => "status.ask.quota" [],
    AskStartFailed => "status.ask.start_failed" ["error"],
    AskRunning => "status.ask.running" [],
    AskDone => "status.ask.done" [],
    AskPartialLength => "status.ask.partial.length" [],
    AskPartialCap => "status.ask.partial.cap" [],
    AskPartialStall => "status.ask.partial.stall" [],
    AskPartialDeadline => "status.ask.partial.deadline" [],
    AskPartialReplaced => "status.ask.partial.replaced" [],
    AskPartialError => "status.ask.partial.error" [],
    AskFailedLength => "status.ask.failed.length" [],
    AskFailedCap => "status.ask.failed.cap" [],
    AskFailedStall => "status.ask.failed.stall" [],
    AskFailedDeadline => "status.ask.failed.deadline" [],
    AskFailedReplaced => "status.ask.failed.replaced" [],
    AskFailedError => "status.ask.failed.error" [],
    GraphNoQuery => "status.graph.no_query" [],
    GraphFound => "status.graph.found" ["neighbors", "facts"],
    ConflictLoaded => "status.conflict.loaded" [],
    ConflictNotEscalated => "status.conflict.not_escalated" [],
    ConflictNoWinner => "status.conflict.no_winner" [],
    ConflictResolved => "status.conflict.resolved" [],
    ScanRunning => "status.agent.scan.running" [],
    ScanDone => "status.agent.scan.done" [],
    ScanError => "status.agent.scan.error" ["error"],
    ScanErrorUnknown => "status.agent.scan.error_unknown" [],
    ScanQuota => "status.agent.scan.quota" [],
    ScanStartFailed => "status.agent.scan.start_failed" ["error"],
    ResolveRunning => "status.agent.resolve.running" [],
    ResolveDone => "status.agent.resolve.done" [],
    ResolveError => "status.agent.resolve.error" ["error"],
    ResolveErrorUnknown => "status.agent.resolve.error_unknown" [],
    ResolveQuota => "status.agent.resolve.quota" [],
    ResolveStartFailed => "status.agent.resolve.start_failed" ["error"],
    MergeRunning => "status.agent.merge.running" [],
    MergeDone => "status.agent.merge.done" [],
    MergeError => "status.agent.merge.error" ["error"],
    MergeErrorUnknown => "status.agent.merge.error_unknown" [],
    MergeQuota => "status.agent.merge.quota" [],
    MergeStartFailed => "status.agent.merge.start_failed" ["error"],
    AgentTimedOut => "status.agent.timed_out" [],
    AgentFailed => "status.agent.failed" ["error"],
    AgentFailedUnknown => "status.agent.failed_unknown" [],
}

impl Status {
    /// Its flag under `SP_STATUS`: the key below `status.`, one path segment.
    fn flag(self) -> String {
        self.key()
            .strip_prefix("status.")
            .unwrap_or(self.key())
            .replace('.', "-")
    }
}

/// The value of `SP_STATUS`: every flag written, `shown`'s alone true.
fn status_flags(shown: Option<Status>) -> CborValue {
    CborValue::Map(
        Status::ALL
            .iter()
            .map(|s| {
                (
                    CborValue::Text(s.flag()),
                    CborValue::Bool(Some(*s) == shown),
                )
            })
            .collect(),
    )
}

/// The status line of a tab: one caption per message, each shown by its flag.
/// The texts sit in the panel so a patch picks one without re-rendering the
/// tab, which would cut off an upload in progress.
fn status_line(id: &str) -> Component {
    let lines = Status::ALL
        .iter()
        .map(|status| {
            let args = status
                .arg_names()
                .iter()
                .map(|name| (*name, bound_child(SP_STATUS_ARGS, name)))
                .collect();
            shown_when(
                muted_caption(
                    &format!("{id}-{}", status.flag()),
                    t_with(status.key(), args),
                ),
                bound_child(SP_STATUS, &status.flag()),
            )
        })
        .collect();
    Stack {
        gap: Spacing::Xxs,
        align: FlexAlign::Stretch,
        children: lines,
        padding: None,
        justify: None,
        style: None,
        responsive: None,
    }
    .into_component(id)
    .expect("kodowanie Stack status line")
}

fn text_arg(text: &str) -> CborValue {
    CborValue::Text(text.into())
}

fn show_status(status: Status) {
    show_status_with(status, Vec::new());
}

/// Shows `status` in the status line of every tab, with its arguments.
fn show_status_with(status: Status, args: Vec<(&'static str, CborValue)>) {
    debug_assert_eq!(
        args.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        status.arg_names(),
        "arguments of {}",
        status.key()
    );
    let args = CborValue::Map(
        args.into_iter()
            .map(|(name, value)| (CborValue::Text(name.into()), value))
            .collect(),
    );
    send_state_patch(vec![
        PatchOp {
            path: state_path(SP_STATUS_ARGS),
            op: PatchOpKind::Set { value: args },
        },
        PatchOp {
            path: state_path(SP_STATUS),
            op: PatchOpKind::Set {
                value: status_flags(Some(status)),
            },
        },
    ]);
}

/// Pojedynczy StatePatch ustawiajacy jedna sciezke.
fn patch_set(key: &str, value: CborValue) {
    send_state_patch(vec![PatchOp {
        path: state_path(key),
        op: PatchOpKind::Set { value },
    }]);
}

fn send_state_patch(ops: Vec<PatchOp>) {
    if let Err(e) = ui_v1::render_state_patch(ADDON_ID, PANEL_ID, panel_epoch(), ops) {
        log::warn(&format!("rag: state patch not delivered: {e}"));
    }
}

// =============================================================================
// Testy CZYSTYCH helperow UI (bez host-fn): formatowanie, mapowanie JSON->CBOR,
// odczyt kluczy wierszy i parametrow formularzy.
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_score_rounds_and_handles_missing() {
        assert_eq!(fmt_score(Some(&json!(0.123456))), "0.123");
        assert_eq!(fmt_score(Some(&json!(1))), "1.000");
        assert_eq!(fmt_score(None), "-");
        assert_eq!(fmt_score(Some(&json!("nie-liczba"))), "-");
    }

    #[test]
    fn truncate_chars_respects_utf8_boundaries() {
        // Liczymy ZNAKI (nie bajty) - bez przeciecia wielobajtowego znaku.
        let s = "ąęółść-dlugi-tekst";
        let t = truncate_chars(s, 4);
        assert_eq!(t.chars().count(), 4);
        assert_eq!(t, "ąęół");
    }

    #[test]
    fn is_known_field_allows_form_fields_only() {
        // Allowlista pol formularza zapisywanych przez `set-field`.
        for f in [
            SP_NEW_COLLECTION,
            SP_SIDEBAR_SEARCH,
            SP_CHAT_INPUT,
            SP_GRAPH_QUERY,
            SP_CONFLICT_STATUS,
        ] {
            assert!(is_known_field(f), "pole {f} powinno byc dozwolone");
        }
        // Klucze stanu NIE bedace polami formularza (np. wybrana kolekcja, doc-count) sa
        // odrzucane - set-field nie moze pisac dowolnego klucza KV.
        assert!(!is_known_field(SP_SELECTED_COLLECTION));
        assert!(!is_known_field(SP_WS_DOCCOUNT));
        assert!(!is_known_field("dowolny_inny_klucz"));
    }

    #[test]
    fn parse_upload_detail_reads_complete_event_shape() {
        // Detail eventu upload_complete: {doc_ref, filename, mime, name, size}.
        let d = json!({
            "doc_ref": "blob-123",
            "filename": "raport.pdf",
            "mime": "application/pdf",
            "name": "raport.pdf",
            "size": 4096
        });
        let (doc_ref, mime, filename) = parse_upload_detail(&d).expect("poprawny detail");
        assert_eq!(doc_ref, "blob-123");
        assert_eq!(mime, "application/pdf");
        assert_eq!(filename, "raport.pdf");
    }

    #[test]
    fn parse_upload_detail_falls_back_to_name_and_default_filename() {
        // Brak `filename`, jest `name` -> uzywamy name.
        let d = json!({"doc_ref": "b", "mime": "text/plain", "name": "notatka.txt"});
        let (_, _, filename) = parse_upload_detail(&d).unwrap();
        assert_eq!(filename, "notatka.txt");
        // Brak nazwy w ogole -> "dokument".
        let d2 = json!({"doc_ref": "b", "mime": "text/plain"});
        let (_, _, filename2) = parse_upload_detail(&d2).unwrap();
        assert_eq!(filename2, "dokument");
    }

    #[test]
    fn parse_upload_detail_rejects_missing_doc_ref_or_mime() {
        // Brak doc_ref -> blad (nie da sie zingestowac bez referencji bloba).
        assert!(parse_upload_detail(&json!({"mime": "text/plain"})).is_err());
        // Pusty doc_ref tez odrzucony.
        assert!(parse_upload_detail(&json!({"doc_ref": "", "mime": "text/plain"})).is_err());
        // Brak mime -> blad (ingest wymaga MIME do klasyfikacji).
        assert!(parse_upload_detail(&json!({"doc_ref": "b"})).is_err());
    }

    #[test]
    fn row_key_reads_field_then_generic_fallbacks() {
        assert_eq!(
            row_key(&json!({"id": "doc1"}), "id"),
            Some("doc1".to_string())
        );
        // Generyczny fallback "row_key".
        assert_eq!(
            row_key(&json!({"row_key": "k"}), "dedup_key"),
            Some("k".to_string())
        );
        // Pusty -> None.
        assert_eq!(row_key(&json!({"id": ""}), "id"), None);
        assert_eq!(row_key(&json!({}), "id"), None);
    }

    #[test]
    fn cbor_from_json_maps_scalars_and_containers() {
        // Liczby calkowite -> I64/U64, ulamki -> F64, struktura zachowana.
        let v = json!({"a": 1, "b": 2.5, "c": [true, "x"], "d": null});
        match cbor_from_json(&v) {
            CborValue::Map(entries) => {
                assert_eq!(entries.len(), 4);
            }
            other => panic!("oczekiwano Map, jest {other:?}"),
        }
        assert!(matches!(cbor_from_json(&json!(7)), CborValue::I64(7)));
        assert!(matches!(cbor_from_json(&json!(2.5)), CborValue::F64(_)));
        assert!(matches!(cbor_from_json(&json!("t")), CborValue::Text(_)));
    }

    #[test]
    fn tool_error_reads_the_tool_text() {
        assert_eq!(tool_error(&json!({"error": "boom"})), Some("boom"));
        assert_eq!(tool_error(&json!({"ok": false})), None);
    }

    /// The session globals are process-wide; tests that set them run one at
    /// a time.
    static SESSION_GLOBALS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn session_globals() -> std::sync::MutexGuard<'static, ()> {
        SESSION_GLOBALS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn session_key_isolates_users_and_epochs() {
        let _globals = session_globals();
        // Pola formularza musza byc kluczowane per-sesja, inaczej KV hosta (scope =
        // addon_id) przeciekaloby miedzy userami/sesjami tej samej instancji.
        // User A, epoch 1.
        set_call_epoch(1);
        set_session_user(Some("user-A"));
        let a1 = session_key(SP_NEW_COLLECTION);
        // User B, ten sam epoch 1 - INNY klucz (izolacja userow).
        set_session_user(Some("user-B"));
        let b1 = session_key(SP_NEW_COLLECTION);
        assert_ne!(a1, b1, "rozni userzy nie moga dzielic klucza pola");

        // Ten sam user, INNY epoch (np. druga karta / reopen) - INNY klucz.
        set_session_user(Some("user-A"));
        set_call_epoch(2);
        let a2 = session_key(SP_NEW_COLLECTION);
        assert_ne!(a1, a2, "rozne otwarcia panelu nie moga dzielic klucza pola");

        // Brak usera => sesja anonimowa, ale nadal odrebna od realnego usera.
        set_session_user(None);
        let anon = session_key(SP_NEW_COLLECTION);
        assert!(anon.contains("anon:"), "brak usera => 'anon': {anon}");
        assert_ne!(anon, a2);

        // Format klucza: prefix `f:` + sesja + pole (rozne pola => rozne klucze).
        set_session_user(Some("user-A"));
        set_call_epoch(7);
        assert_eq!(
            session_key(SP_NEW_COLLECTION),
            "f:user-A:7:new_collection_name"
        );
        assert_ne!(
            session_key(SP_CHAT_INPUT),
            session_key(SP_GRAPH_QUERY),
            "rozne pola tej samej sesji musza miec rozne klucze"
        );
    }

    #[test]
    fn every_call_keys_fields_by_its_own_epoch() {
        let _globals = session_globals();
        // A pooled instance serves several tabs of one user; the epoch left by
        // the previous call belongs to another tab.
        set_call_epoch(99);
        set_session_user(Some("user-A"));
        assert_eq!(
            session_key(SP_NEW_COLLECTION),
            "f:user-A:99:new_collection_name"
        );

        // Tab A (epoch 5), tab B (epoch 6), tab A again: each call keys by its
        // own epoch, and coming back to A needs no reset of any counter.
        set_call_epoch(5);
        let tab_a = session_key(SP_NEW_COLLECTION);
        assert_eq!(panel_epoch(), 5);
        assert_eq!(tab_a, "f:user-A:5:new_collection_name");
        set_call_epoch(6);
        let tab_b = session_key(SP_NEW_COLLECTION);
        assert_ne!(tab_a, tab_b, "two tabs must not share a field key");
        set_call_epoch(5);
        assert_eq!(session_key(SP_NEW_COLLECTION), tab_a);
    }

    fn cited() -> Vec<JsonValue> {
        vec![json!({"n": 2, "name": "ustawa.pdf", "location": "Art. 27", "excerpt": "Skala"})]
    }

    /// A whole answer keeps its text and sources.
    #[test]
    fn a_finished_answer_is_kept_with_its_sources() {
        let out = ask_outcome("stop", "  Stawka to 12% [2].\n", &cited());
        assert_eq!(
            out,
            AskOutcome {
                content: "Stawka to 12% [2].".into(),
                notice: None,
                citations: cited(),
                status: Status::AskDone,
            }
        );
        let empty = ask_outcome("stop", "", &[]);
        assert_eq!(empty.content, "");
        assert_eq!(empty.notice, Some(ChatNotice::Empty));
        assert_eq!(empty.status, Status::AskDone);
    }

    /// A cut answer keeps what arrived, marked as incomplete, so the history
    /// never shows it as a whole one.
    #[test]
    fn a_cut_answer_keeps_its_text_with_the_reason() {
        for reason in StopReason::ALL {
            let out = ask_outcome(reason.name(), "Częściowa odpowiedź", &cited());
            assert_eq!(out.content, "Częściowa odpowiedź", "{reason:?}");
            assert_eq!(out.notice, Some(ChatNotice::Cut(reason)));
            assert_eq!(out.status, reason.partial_status());
            assert_eq!(out.citations, cited());
        }
        // A reason Core does not name is a generation error.
        assert_eq!(
            ask_outcome("weird", "x", &[]).notice,
            Some(ChatNotice::Cut(StopReason::Error))
        );
    }

    /// A question that produced nothing gets an error bubble instead of
    /// leaving the history ending on the question.
    #[test]
    fn an_empty_failed_answer_becomes_an_error_bubble() {
        for reason in ["error", "stall", "deadline", "unknown"] {
            let out = ask_outcome(reason, "   ", &cited());
            let why = StopReason::parse(reason);
            assert_eq!(out.content, "", "{reason}");
            assert_eq!(out.notice, Some(ChatNotice::Failed(why)));
            assert!(out.citations.is_empty(), "{reason}");
            assert_eq!(out.status, why.failed_status());
        }
    }

    /// The history stores a notice by its key and reads back only keys it
    /// knows; a cut note sits under an answer, a failure stands for it.
    #[test]
    fn chat_notices_round_trip_through_their_keys() {
        let all: Vec<ChatNotice> = ChatNotice::all().collect();
        assert_eq!(all.len(), 14);
        for notice in &all {
            assert_eq!(ChatNotice::from_key(notice.key()), Some(*notice));
        }
        assert_eq!(ChatNotice::from_key("Błąd: odpowiedź nie dotarła."), None);
        assert!(ChatNotice::Cut(StopReason::Cap).is_note());
        assert!(!ChatNotice::Failed(StopReason::Cap).is_note());
        assert!(!ChatNotice::Lost.is_note());
    }

    /// The history keeps a compact source: its number, the document's name
    /// (path, else the file name of the document id), location and excerpt.
    #[test]
    fn a_citation_is_kept_compact_with_the_document_name() {
        let name_of = |id: &str| (id == "doc-1").then(|| "raport.pdf".to_string());
        let long = "słowo ".repeat(100);
        let c = json!({"n": 3, "doc_id": "doc-1", "chunk_index": 4, "text": long,
                       "location": "s. 7", "score": 0.9});
        let kept = compact_citation(&c, &name_of).unwrap();
        assert_eq!(kept["n"], 3);
        assert_eq!(kept["name"], "raport.pdf");
        assert_eq!(kept["location"], "s. 7");
        assert_eq!(
            kept["excerpt"].as_str().unwrap().chars().count(),
            CITATION_EXCERPT_CHARS
        );
        assert!(kept.get("score").is_none() && kept.get("text").is_none());

        let with_path = json!({"n": 1, "doc_id": "doc-1", "path": "a/b.md", "text": "x"});
        assert_eq!(
            compact_citation(&with_path, &name_of).unwrap()["name"],
            "a/b.md"
        );
        let unknown = json!({"n": 1, "doc_id": "gone"});
        assert_eq!(
            compact_citation(&unknown, &name_of).unwrap()["name"],
            "gone"
        );
        // Core numbers every fragment it keeps; one without `n` is no source.
        assert!(compact_citation(&json!({"doc_id": "doc-1"}), &name_of).is_none());
    }

    #[test]
    fn sources_render_as_a_numbered_list_under_the_answer() {
        assert_eq!(
            sources_markdown(&cited()),
            "- [2] **ustawa.pdf** (Art. 27) - _Skala_"
        );
        assert_eq!(sources_markdown(&[]), "");
    }

    /// A question whose binding Core ended without a completion stops
    /// blocking new ones once no binding can still be alive.
    #[test]
    fn a_pending_question_expires_after_the_longest_binding() {
        let pending = json!({"token": "t", "collection_id": "c", "started_ms": 1_000u64});
        assert!(!ask_expired(&pending, 1_000 + ASK_PENDING_TTL_MS));
        assert!(ask_expired(&pending, 1_001 + ASK_PENDING_TTL_MS));
        assert_eq!(ask_token(&pending), "t");
        assert_eq!(ask_collection(&pending), "c");
    }

    /// Core accepts a completion id of 1-128 ASCII letters, digits, `_`, `-`,
    /// `.` without a `__` prefix; a token from the clock and the counter fits.
    #[test]
    fn the_completion_id_of_a_question_has_the_shape_core_accepts() {
        let id = format!("{ASK_DONE_PREFIX}{}-{}", u128::from(u64::MAX), u64::MAX);
        assert!(id.len() <= 128, "{}", id.len());
        assert!(!id.starts_with("__"));
        assert!(id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')));
    }

    /// Completion params map onto what the panel reports: the handler's
    /// result, its error text, or the deadline.
    #[test]
    fn job_end_reads_status_result_and_error() {
        let ok = job_end(&json!({"status": "ok", "result": {"ok": true}}));
        assert!(matches!(ok, JobEnd::Returned(r) if r["ok"] == json!(true)));
        let failed = job_end(&json!({"status": "error", "result": null, "error": "boom"}));
        assert!(matches!(failed, JobEnd::Failed(Some(m)) if m == "boom"));
        let bare = job_end(&json!({"status": "error", "result": null}));
        assert!(matches!(bare, JobEnd::Failed(None)));
        let late = job_end(&json!({"status": "timed_out", "result": null}));
        assert!(matches!(late, JobEnd::TimedOut));
    }

    /// Every agent names itself by its tool and has a status per stage.
    #[test]
    fn agents_round_trip_through_their_tool_and_have_own_statuses() {
        let stages = [
            AgentStage::Running,
            AgentStage::Done,
            AgentStage::Error,
            AgentStage::ErrorUnknown,
            AgentStage::Quota,
            AgentStage::StartFailed,
        ];
        let mut seen = std::collections::BTreeSet::new();
        for agent in Agent::ALL {
            assert_eq!(Agent::from_tool(agent.tool()), Some(agent));
            for stage in stages {
                assert!(
                    seen.insert(agent.status(stage).key()),
                    "{agent:?} {stage:?}"
                );
            }
        }
        assert_eq!(Agent::from_tool("conflict_scan_v2"), None);
    }

    /// Completion ids are host-only: none may be the action of a component
    /// the panel declares, or Core refuses the job.
    #[test]
    fn completion_ids_are_not_panel_actions() {
        let source = include_str!("ui.rs");
        for done in [
            ASK_DONE_PREFIX,
            DONE_AGENT,
            DONE_DELETE_COLLECTION,
            DONE_DELETE_DOCUMENT,
        ] {
            let quoted = format!("\"{done}\"");
            assert_eq!(
                source.matches(&quoted).count(),
                1,
                "{done} must appear only in its constant"
            );
        }
    }

    #[test]
    fn set_session_user_trims_and_treats_blank_as_anon() {
        let _globals = session_globals();
        set_call_epoch(3);
        // Biale znaki sa trimowane.
        set_session_user(Some("  user-X  "));
        assert_eq!(session_key("k"), "f:user-X:3:k");
        // Pusty / czysto bialy user => anon.
        set_session_user(Some("   "));
        assert!(session_key("k").starts_with("f:anon:3:"));
    }

    #[test]
    fn conflict_status_options_cover_lifecycle() {
        let opts = conflict_status_options();
        let values: Vec<&str> = opts
            .iter()
            .filter_map(|o| match &o.value {
                SelectValue::Text(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        for expected in [
            "open",
            "resolving",
            "escalated",
            "resolved_auto",
            "resolved_merge_pending",
            "all",
        ] {
            assert!(values.contains(&expected), "brak statusu {expected}");
        }
    }

    // -------------------------------------------------------------------------
    // Translations: every UI text is an i18n key of the tables, and the
    // tables carry exactly the keys the panel uses.
    // -------------------------------------------------------------------------

    use std::collections::BTreeSet;
    use tentaflow_sdk_spec::protocol::ui::walk::{
        validate_shell, validate_tree, walk_component, Site, TreeScope, TreeVisitor, WalkContext,
    };

    const LOCALES: [&str; 5] = ["de", "en", "es", "fr", "pl"];

    fn table(locale: &str) -> serde_json::Map<String, JsonValue> {
        let path = format!("{}/i18n/{locale}.json", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("table");
        serde_json::from_str(&text).expect("json")
    }

    fn table_keys(locale: &str) -> BTreeSet<String> {
        table(locale).keys().cloned().collect()
    }

    /// Literal texts a tree shows (data, or a UI text that escaped i18n).
    #[derive(Default)]
    struct Literals(Vec<String>);

    impl TreeVisitor for Literals {
        fn bind_ref(&mut self, bind: &BindRef, _site: &Site<'_>, _ctx: &WalkContext) {
            if let BindRef::Literal(CborValue::Text(text)) = bind {
                if !text.is_empty() {
                    self.0.push(text.clone());
                }
            }
        }
    }

    fn literals(root: &Component, in_template: bool) -> Vec<String> {
        let mut found = Literals::default();
        walk_component(root, in_template, &mut found).expect("tree walks");
        found.0
    }

    /// A kept answer with a notice and a source, and one bubble per notice.
    fn history_bubbles() -> Vec<Component> {
        let answer = json!({
            "role": "assistant",
            "content": "Odpowiedź",
            "notice": ChatNotice::Cut(StopReason::Length).key(),
            "citations": cited(),
        });
        let mut bubbles = vec![message_bubble(0, &answer).expect("answer bubble")];
        for (i, notice) in ChatNotice::all().enumerate() {
            let entry = json!({"role": "assistant", "content": "", "notice": notice.key()});
            bubbles.push(message_bubble(i + 1, &entry).expect("notice bubble"));
        }
        bubbles
    }

    /// Everything the panel renders apart from the shell, with no data.
    fn fragments() -> Vec<Component> {
        let collection = json!({"id": "c1", "name": "Ustawy"});
        let mut all = vec![
            sidebar_view(),
            sidebar_create_card(),
            collection_card(0, &collection, "c1", true),
            collection_card(1, &collection, "", false),
            // No collection is selected here: the workspace's empty state.
            workspace_view(TAB_CHAT),
            workspace_header(),
            workspace_nav(TAB_CHAT),
            chat_view(),
            documents_tab(),
            graph_tab(),
            conflicts_tab(),
        ];
        all.extend(history_bubbles());
        all
    }

    #[test]
    fn shell_templates_and_fragments_pass_the_spec_walk() {
        let shell = build_shell();
        let mut keys = validate_shell(&shell).expect("shell is valid").i18n_keys;
        let templates: BTreeSet<String> = shell.templates.iter().map(|t| t.id.clone()).collect();
        for template in &shell.templates {
            let report = validate_tree(&template.root, TreeScope::Template).expect("template");
            keys.extend(report.i18n_keys);
        }
        for fragment in fragments() {
            let report = validate_tree(&fragment, TreeScope::Panel)
                .unwrap_or_else(|e| panic!("{}: {e:?}", fragment.id));
            assert!(
                report.template_refs.is_subset(&templates),
                "{}: {:?}",
                fragment.id,
                report.template_refs
            );
            keys.extend(report.i18n_keys);
        }
        assert_eq!(keys, table_keys("en"), "keys used vs. keys in the tables");
    }

    /// With no data loaded nothing literal is shown: every text is a key. The
    /// rest is data (a collection's name, an answer and its sources).
    #[test]
    fn no_ui_text_is_a_literal() {
        let shell = build_shell();
        assert_eq!(literals(&shell.layout, false), Vec::<String>::new());
        for template in &shell.templates {
            assert_eq!(literals(&template.root, true), Vec::<String>::new());
        }
        let data: BTreeSet<String> = [
            "Ustawy".to_string(),
            "Odpowiedź".to_string(),
            sources_markdown(&cited()),
        ]
        .into();
        for fragment in fragments() {
            for text in literals(&fragment, false) {
                assert!(data.contains(&text), "{}: literal '{text}'", fragment.id);
            }
        }
    }

    #[test]
    fn every_locale_has_the_same_keys_and_no_em_dash() {
        let en = table_keys("en");
        for locale in LOCALES {
            assert_eq!(table_keys(locale), en, "locale {locale}");
            for (key, text) in table(locale) {
                let text = text.as_str().expect("text");
                assert!(!text.trim().is_empty(), "{locale}: empty '{key}'");
                assert!(!text.contains('\u{2014}'), "{locale}: em dash in '{key}'");
            }
        }
    }

    /// Placeholders of every translation are exactly the arguments the panel
    /// passes, so no text shows a raw `{name}` or drops a value.
    #[test]
    fn translations_use_exactly_the_arguments_given() {
        fn placeholders(text: &str) -> BTreeSet<String> {
            text.split('{')
                .skip(1)
                .filter_map(|rest| rest.split('}').next())
                .map(|inner| inner.split('|').next().unwrap_or(inner).to_string())
                .collect()
        }
        let mut expected: std::collections::BTreeMap<&str, BTreeSet<String>> = Status::ALL
            .iter()
            .map(|s| {
                (
                    s.key(),
                    s.arg_names().iter().map(|a| a.to_string()).collect(),
                )
            })
            .collect();
        let args = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        expected.insert("collection.doc_count", args(&["count"]));
        expected.insert(
            "docs.summary",
            args(&["total", "ingested", "pending", "failed", "graph_partial"]),
        );
        expected.insert("graph.center", args(&["name"]));
        expected.insert(
            "conflicts.detail.summary",
            args(&["type", "head", "rel", "status"]),
        );
        expected.insert("conflicts.detail.decision", args(&["action"]));
        expected.insert("conflicts.detail.facts", args(&["count"]));
        expected.insert(
            "conflicts.detail.fact_active",
            args(&["head", "rel", "tail"]),
        );
        expected.insert(
            "conflicts.detail.fact_inactive",
            args(&["head", "rel", "tail"]),
        );
        expected.insert("conflicts.detail.evidence", args(&["passage"]));
        for locale in LOCALES {
            for (key, text) in table(locale) {
                let want = expected.get(key.as_str()).cloned().unwrap_or_default();
                assert_eq!(
                    placeholders(text.as_str().expect("text")),
                    want,
                    "{locale}: {key}"
                );
            }
        }
    }

    /// Polish reads as the panel did before its texts moved to the tables.
    #[test]
    fn polish_texts_read_as_before() {
        let pl = table("pl");
        for (key, text) in [
            ("chat.sources", "Źródła"),
            ("chat.send", "Wyślij"),
            ("chat.notice.lost", "Błąd: odpowiedź nie dotarła."),
            ("chat.notice.empty", "(Brak odpowiedzi.)"),
            (
                "chat.notice.cut.length",
                "(odpowiedź ucięta - limit długości odpowiedzi modelu)",
            ),
            (
                "chat.notice.failed.deadline",
                "Błąd: przerwano - przekroczono limit czasu odpowiedzi (180 s).",
            ),
            (
                "status.ask.partial.cap",
                "Odpowiedź niepełna: odpowiedź ucięta - limit 64 KiB tekstu.",
            ),
            ("status.ask.failed.stall", "Pytanie nieudane: przerwano - brak postępu przez 60 s."),
            ("status.ask.running", "Pytanie w toku..."),
            ("status.ask.done", "Gotowe."),
            ("status.ingest.queued", "Dodano '{filename}' do kolejki ingestu."),
            ("status.agent.resolve.running", "A_res adjudykacja: w toku..."),
            (
                "status.collection.delete_timed_out",
                "Usuwanie bazy przerwane (przekroczono limit czasu zadania (10 min)); zostanie dokończone w tle.",
            ),
            ("status.agent.failed_unknown", "Agent: błąd zadania"),
            ("collection.doc_count", "{count} dok"),
            (
                "docs.summary",
                "Dokumenty: {total} | gotowe: {ingested} | w toku: {pending} | błędy: {failed} | graf częściowy: {graph_partial}",
            ),
        ] {
            assert_eq!(pl[key], text, "{key}");
        }
    }

    #[test]
    fn status_flags_are_distinct_and_one_is_shown() {
        let flags: BTreeSet<String> = Status::ALL.iter().map(|s| s.flag()).collect();
        assert_eq!(flags.len(), Status::ALL.len());
        let CborValue::Map(entries) = status_flags(Some(Status::AskRunning)) else {
            panic!("flags are a map");
        };
        assert_eq!(entries.len(), Status::ALL.len());
        let shown: Vec<_> = entries
            .iter()
            .filter(|(_, v)| *v == CborValue::Bool(true))
            .collect();
        assert_eq!(
            shown,
            vec![&(CborValue::Text("ask-running".into()), CborValue::Bool(true))]
        );
        let CborValue::Map(none) = status_flags(None) else {
            panic!("flags are a map");
        };
        // Every flag is an explicit false: the renderer hides only on `false`.
        assert!(none.iter().all(|(_, v)| *v == CborValue::Bool(false)));
    }

    #[test]
    fn conflict_detail_state_carries_fields_flags_and_two_passages() {
        let closed = conflict_detail_state(None);
        assert_eq!(closed["shown"], false);
        assert_eq!(closed["has_decision"], false);
        assert_eq!(closed["has_members"], false);

        let long = "x".repeat(400);
        let d = json!({
            "conflict_type": "functional", "head_id": "e1", "rel": "born_in", "status": "open",
            "members": [
                {"head_id": "e1", "rel": "born_in", "tail_id": "Ulm", "active": true,
                 "evidence": [{"passage": "a"}, {"passage": long}, {"passage": "c"}]},
                {"head_id": "e1", "rel": "born_in", "tail_id": "Berlin", "active": false}
            ]
        });
        let state = conflict_detail_state(Some(&d));
        assert_eq!(state["shown"], true);
        assert_eq!(state["type"], "functional");
        assert_eq!(state["has_decision"], false);
        assert_eq!(state["fact_count"], 2);
        let m = &state["members"];
        assert_eq!(
            (m[0]["active"].clone(), m[0]["inactive"].clone()),
            (json!(true), json!(false))
        );
        assert_eq!(m[0]["evidence_1"], "a");
        assert_eq!(m[0]["evidence_2"].as_str().unwrap().chars().count(), 160);
        assert_eq!(m[1]["inactive"], true);
        assert_eq!(m[1]["has_evidence_1"], false);

        let decided = json!({"decision": {"action": "keep_winner"}});
        let state = conflict_detail_state(Some(&decided));
        assert_eq!(state["has_decision"], true);
        assert_eq!(state["decision"], "keep_winner");
        assert_eq!(state["type"], "-");
        assert_eq!(state["has_members"], false);
    }

    #[test]
    fn ingest_summary_shows_counts_or_the_missing_text() {
        let none = ingest_summary_state(IngestSummary::NotRead);
        assert_eq!(
            (none["ready"].clone(), none["missing"].clone()),
            (json!(false), json!(false))
        );
        let missing = ingest_summary_state(IngestSummary::Missing);
        assert_eq!(
            (missing["ready"].clone(), missing["missing"].clone()),
            (json!(false), json!(true))
        );
        let data =
            json!({"total": 5, "ingested": 3, "pending": 1, "failed": 1, "graph_partial": 2});
        let counts = ingest_summary_state(IngestSummary::Counts(&data));
        assert_eq!(counts["ready"], true);
        assert_eq!(counts["missing"], false);
        assert_eq!(counts["total"], 5);
        assert_eq!(counts["graph_partial"], 2);
    }
}
