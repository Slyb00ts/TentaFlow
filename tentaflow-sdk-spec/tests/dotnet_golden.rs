// ===== File: tests/dotnet_golden.rs - Rust source of the C# SDK N2/N3 golden vectors =====
// Builds the N2 UI wire messages (Handler.include_state, BindRef i18n,
// PanelShell keys 7-11, PanelOpenContext.collection_cursors, CollectionDelta)
// and the N3 ones (BindRef collection_count/collection_field, list_add/
// list_remove/list_move, derived collections, sort presets (and an empty
// preset list, whose key Rust omits), List.selected_path,
// PanelShell.palette, ShortcutDecl.in_editable) with the spec encoders and compares them with the lines of
// tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt, which the C#
// GoldenWireTests rebuild with the C# SDK. Both sides read the same file, so
// a drift on either side fails its own test suite.
//
// It also produces the base vectors the C# sample builders mirror (Text,
// Heading, PanelShell, SlotContent, StatePatch) and one vector per tagged
// union family (IconRef, ValueFormat, Command, ResumeStatus, ValidationRule),
// plus the host-function payloads the C# SDK writes or reads by hand (job
// start/cancel, tool registration, current user, available aliases) and the
// inputs of the guest exports it decodes (ToolRequest, EventDelivery).
//
// Regenerate the lines after a deliberate wire change:
//   TENTAFLOW_PRINT_DOTNET_GOLDEN=1 cargo test -p tentaflow-sdk-spec \
//     --test dotnet_golden -- --nocapture
// and replace the matching lines in vectors.txt.

use std::collections::HashMap;
use std::path::PathBuf;

use tentaflow_sdk_spec::protocol::canonical::validate_canonical;
use tentaflow_sdk_spec::protocol::control::{
    CapabilityRejection, CborMap, CreditBudget, ProtocolWelcome, ResumeMode, ResumeStatus,
    ServerLimits,
};
use tentaflow_sdk_spec::protocol::envelope::ProtocolVersion;
use tentaflow_sdk_spec::protocol::ids::SessionId;
use tentaflow_sdk_spec::protocol::ui::a11y::EventKind;
use tentaflow_sdk_spec::protocol::ui::bind::{BindRef, PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::collection::{
    CollectionCursor, CollectionDecl, CollectionDelta, CollectionDerive,
};
use tentaflow_sdk_spec::protocol::ui::command::Command;
use tentaflow_sdk_spec::protocol::ui::component::{Component, FieldMap, HandlerMap, TestId};
use tentaflow_sdk_spec::protocol::ui::data::text::{Heading, Text};
use tentaflow_sdk_spec::protocol::ui::data::List;
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, FailurePolicy, Handler, LocalAction};
use tentaflow_sdk_spec::protocol::ui::icon_name::IconName;
use tentaflow_sdk_spec::protocol::ui::inline::IconRef;
use tentaflow_sdk_spec::protocol::ui::inline::{
    CollectionQuery, I18nArg, MatchCase, QueryCondition, QuerySortKey, QuerySortPreset, RecordField,
};
use tentaflow_sdk_spec::protocol::ui::layout::containers::Stack;
use tentaflow_sdk_spec::protocol::ui::molecules::empty::EmptyState;
use tentaflow_sdk_spec::protocol::ui::palette::{
    PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource,
};
use tentaflow_sdk_spec::protocol::ui::panel::{
    I18nTable, PanelOpenContext, PanelShell, TemplateDecl, TextTable, UiDecl, Viewport,
};
use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
use tentaflow_sdk_spec::protocol::ui::shortcut::ShortcutDecl;
use tentaflow_sdk_spec::protocol::ui::slot::StateEntry;
use tentaflow_sdk_spec::protocol::ui::slot::{
    CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility,
};
use tentaflow_sdk_spec::protocol::ui::slot_msg::SlotContent;
use tentaflow_sdk_spec::protocol::ui::state::StatePatch;
use tentaflow_sdk_spec::protocol::ui::tokens::{
    Density, EmptyStateVariant, FlexAlign, IconSize, ListOrientation, QueryOp, SortDirection,
    Spacing, TextStyle, Tone,
};
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiPayload;
use tentaflow_sdk_spec::protocol::ui::validation::ValidationRule;
use tentaflow_sdk_spec::protocol::ui::value_format::ValueFormat;
use tentaflow_sdk_spec::protocol::value::Value;
use tentaflow_sdk_spec::{
    AliasGrantStatus, AliasStrategy, AliasVisibility, AvailableAlias, AvailableAliasListOutput,
    BusConsumeNextOutput, EventDelivery, FlowInvocationOutput, FlowInvocationStatus,
    FlowInvokeInput, JobCancelInput, JobStartInput, ToolRegisterInput, ToolRequest,
    UserInfoOutput,
};

const TEXT_TAG: u16 = 0x0201;
const LIST_TAG: u16 = 0x0212;

fn path(keys: &[&str]) -> StatePath {
    StatePath::new(keys.iter().map(|k| PathSegment::Key((*k).into())).collect())
}

/// A typed wire value as the generic `Value` a `FieldMap` carries.
fn as_value<T: minicbor::Encode<()>>(v: &T) -> Value {
    minicbor::decode(&to_vec(v)).expect("decode as Value")
}

fn text(id: &str, content: BindRef) -> Component {
    Component {
        tag: TEXT_TAG,
        id: id.into(),
        fields: FieldMap(vec![
            (0, as_value(&content)),
            (1, as_value(&TextStyle::Body)),
        ]),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

fn handler_include_state() -> Handler {
    Handler::Backend {
        action_id: "open".into(),
        params: CborMap(vec![("id".into(), Value::Text("n1".into()))]),
        optimistic: None,
        on_failure: FailurePolicy::Toast,
        lane: ActionLane::Latest,
        include_state: vec![path(&["__ui", "tab"]), path(&["__ui", "split"])],
    }
}

fn bind_ref_i18n() -> BindRef {
    BindRef::I18n {
        key: "notes.count".into(),
        args: vec![
            I18nArg {
                name: "count".into(),
                value: BindRef::Bound(path(&["__item", "count"])),
            },
            I18nArg {
                name: "who".into(),
                value: BindRef::Literal(Value::Text("Ala".into())),
            },
        ],
    }
}

fn bind_ref_i18n_no_args() -> BindRef {
    BindRef::I18n {
        key: "notes.title".into(),
        args: vec![],
    }
}

fn panel_shell_n2() -> UiPayload {
    UiPayload::PanelShell(PanelShell {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        layout: text("title", bind_ref_i18n_no_args()),
        slots: vec![],
        initial_state: vec![],
        initial_commands: vec![],
        ui: Some(UiDecl {
            defaults: vec![StateEntry {
                path: path(&["__ui", "tab"]),
                value: Value::Text("list".into()),
            }],
            persist: vec![path(&["__ui", "split"])],
        }),
        templates: vec![TemplateDecl {
            id: "row".into(),
            root: text("row-title", BindRef::Bound(path(&["__item", "title"]))),
        }],
        collections: vec![CollectionDecl {
            id: "rows".into(),
            max_items: 10_000,
            derive: None,
        }],
        i18n: Some(I18nTable {
            locale: "pl-PL".into(),
            texts: TextTable(vec![
                ("a".into(), "{count|notatka|notatki|notatek}".into()),
                ("notes.title".into(), "Notatki".into()),
            ]),
        }),
        shortcuts: vec![ShortcutDecl {
            chord: "Mod+Shift+F".into(),
            handler: Handler::Local(LocalAction::Toggle {
                path: path(&["__ui", "focus"]),
            }),
            in_editable: false,
        }],
        palette: None,
    })
}

fn panel_open_context_cursors() -> PanelOpenContext {
    PanelOpenContext {
        user_id: "u-1".into(),
        locale: "pl-PL".into(),
        theme: "dark".into(),
        viewport: Viewport {
            width_px: 1280,
            height_px: 800,
            density: 2.0,
        },
        deep_link: None,
        prefers_reduced_motion: false,
        prefers_high_contrast: true,
        assigned_epoch: 9,
        collection_cursors: vec![CollectionCursor {
            collection_id: "rows".into(),
            seq: 17,
        }],
        ui_state: vec![],
    }
}

/// A reopen that carries the client's persisted `__ui` values (key 9).
fn panel_open_context_ui_state() -> PanelOpenContext {
    PanelOpenContext {
        collection_cursors: vec![],
        ui_state: vec![
            StateEntry {
                path: path(&["__ui", "active_tab"]),
                value: Value::Text("n1".into()),
            },
            StateEntry {
                path: path(&["__ui", "tabs"]),
                value: Value::Array(vec![Value::Map(vec![
                    (Value::Text("id".into()), Value::Text("n1".into())),
                    (Value::Text("kind".into()), Value::Text("note".into())),
                ])]),
            },
        ],
        ..panel_open_context_cursors()
    }
}

fn item(id: &str, title: &str, count: u64) -> Value {
    Value::Map(vec![
        (Value::Text("id".into()), Value::Text(id.into())),
        (Value::Text("count".into()), Value::U64(count)),
        (Value::Text("title".into()), Value::Text(title.into())),
    ])
}

fn collection_delta() -> UiPayload {
    UiPayload::CollectionDelta(CollectionDelta {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        collection_id: "rows".into(),
        base_seq: 4,
        seq: 5,
        upserts: vec![item("a", "Żółw", 2), item("b", "Notatka", 0)],
        removes: vec!["c".into()],
        reset: false,
        final_chunk: true,
    })
}

fn condition(field: &str, op: QueryOp, value: Value) -> QueryCondition {
    QueryCondition {
        field: field.into(),
        op,
        value: BindRef::Literal(value),
    }
}

fn bind_ref_collection_count() -> BindRef {
    BindRef::CollectionCount {
        collection_id: "notes".into(),
        conditions: vec![condition("trashed", QueryOp::Eq, Value::Bool(true))],
    }
}

fn bind_ref_collection_count_all() -> BindRef {
    BindRef::CollectionCount {
        collection_id: "notes".into(),
        conditions: vec![],
    }
}

fn bind_ref_collection_field() -> BindRef {
    BindRef::CollectionField {
        collection_id: "notes".into(),
        id_path: path(&["__ui", "active_tab"]),
        field: "title".into(),
    }
}

fn handler_list_add() -> Handler {
    Handler::Local(LocalAction::ListAdd {
        path: path(&["__ui", "tabs"]),
        value: BindRef::Bound(path(&["__item", "id"])),
        max_len: 12,
        select_path: Some(path(&["__ui", "active_tab"])),
    })
}

fn handler_list_remove() -> Handler {
    Handler::Local(LocalAction::ListRemove {
        path: path(&["__ui", "tabs"]),
        value: BindRef::Bound(path(&["__item", "id"])),
        select_path: Some(path(&["__ui", "active_tab"])),
    })
}

fn handler_list_move() -> Handler {
    Handler::Local(LocalAction::ListMove {
        path: path(&["__ui", "tabs"]),
        value: BindRef::Bound(path(&["__ui", "active_tab"])),
        delta: -1,
    })
}

fn handler_flush_debounce() -> Handler {
    Handler::Local(LocalAction::FlushDebounce)
}

/// A tab label by the row's kind: a fixed text per kind, otherwise the
/// note's title, or a draft label while the note is not stored yet.
fn bind_ref_match() -> BindRef {
    BindRef::Match {
        on: Box::new(BindRef::Bound(path(&["__item", "kind"]))),
        cases: vec![MatchCase {
            when: Value::Text("search".into()),
            then: BindRef::I18n {
                key: "notes.search".into(),
                args: vec![],
            },
        }],
        otherwise: Box::new(BindRef::Match {
            on: Box::new(BindRef::CollectionField {
                collection_id: "notes".into(),
                id_path: path(&["__item", "id"]),
                field: "id".into(),
            }),
            cases: vec![MatchCase {
                when: Value::Null,
                then: BindRef::Literal(Value::Text("Draft".into())),
            }],
            otherwise: Box::new(BindRef::CollectionField {
                collection_id: "notes".into(),
                id_path: path(&["__item", "id"]),
                field: "title".into(),
            }),
        }),
    }
}

/// A tab opened from a bound id: the element `{id, kind: "note"}` is built
/// by a record and the selection takes its id.
fn handler_list_add_record() -> Handler {
    Handler::Local(LocalAction::ListAdd {
        path: path(&["__ui", "tabs"]),
        value: BindRef::Record {
            fields: vec![
                RecordField {
                    name: "id".into(),
                    value: BindRef::Bound(path(&["__item", "id"])),
                },
                RecordField {
                    name: "kind".into(),
                    value: BindRef::Literal(Value::Text("note".into())),
                },
            ],
        },
        max_len: 12,
        select_path: Some(path(&["__ui", "active_tab"])),
    })
}

/// A horizontal list (a tab bar) with a selection.
fn list_horizontal() -> Component {
    Component {
        tag: LIST_TAG,
        id: "tabs".into(),
        fields: FieldMap(vec![
            (0, as_value(&path(&["__ui", "tabs"]))),
            (1, Value::Text("tab".into())),
            (2, Value::Bool(false)),
            (3, as_value(&Density::Compact)),
            (4, Value::Bool(false)),
            (10, as_value(&path(&["__ui", "active_tab"]))),
            (11, as_value(&ListOrientation::Horizontal)),
        ]),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

fn sort_key(field: &str, direction: SortDirection) -> QuerySortKey {
    QuerySortKey {
        field: field.into(),
        direction,
    }
}

fn list_selected_path() -> Component {
    let query = CollectionQuery {
        conditions: vec![],
        sort: vec![sort_key("count", SortDirection::Desc)],
        text_fields: vec![],
        text: None,
        sort_presets: vec![
            QuerySortPreset {
                id: "popular".into(),
                sort: vec![sort_key("count", SortDirection::Desc)],
            },
            QuerySortPreset {
                id: "name".into(),
                sort: vec![sort_key("id", SortDirection::Asc)],
            },
        ],
        sort_preset_path: Some(path(&["__ui", "tag_sort"])),
    };
    Component {
        tag: LIST_TAG,
        id: "tags".into(),
        fields: FieldMap(vec![
            (0, as_value(&path(&["tags"]))),
            (1, Value::Text("tag-row".into())),
            (2, Value::Bool(false)),
            (3, as_value(&Density::Compact)),
            (4, Value::Bool(false)),
            (7, Value::Text("tags".into())),
            (8, as_value(&query)),
            (10, as_value(&path(&["__ui", "tag"]))),
        ]),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

/// A query whose `sort_presets` is empty: Rust skips key 4, so the C#
/// side must produce the same bytes for a null and an explicitly empty list.
fn collection_query_no_presets() -> CollectionQuery {
    CollectionQuery {
        conditions: vec![],
        sort: vec![sort_key("count", SortDirection::Desc)],
        text_fields: vec![],
        text: None,
        sort_presets: vec![],
        sort_preset_path: None,
    }
}

fn i18n(key: &str) -> BindRef {
    BindRef::I18n {
        key: key.into(),
        args: vec![],
    }
}

fn palette() -> PaletteDecl {
    PaletteDecl {
        sources: vec![
            PaletteSource {
                id: "notes".into(),
                label: i18n("notes.palette.notes"),
                collection_id: "notes".into(),
                title_field: "title".into(),
                subtitle_field: Some("folder_name".into()),
                conditions: vec![condition("trashed", QueryOp::Eq, Value::Bool(false))],
                handler: handler_list_add(),
            },
            PaletteSource {
                id: "tags".into(),
                label: i18n("notes.palette.tags"),
                collection_id: "tags".into(),
                title_field: "id".into(),
                subtitle_field: None,
                conditions: vec![],
                handler: Handler::Local(LocalAction::SetState {
                    path: path(&["__ui", "tag"]),
                    value: Value::Text("x".into()),
                }),
            },
        ],
        commands: vec![PaletteCommand {
            id: "new-note".into(),
            label: i18n("notes.palette.new"),
            handler: Handler::Backend {
                action_id: "new_note".into(),
                params: CborMap::default(),
                optimistic: None,
                on_failure: FailurePolicy::Toast,
                lane: ActionLane::Serial,
                include_state: vec![],
            },
        }],
        backend: Some(PaletteBackend {
            label: i18n("notes.palette.fts"),
            action_id: "palette_fts".into(),
            results_path: path(&["palette", "fts"]),
            min_query_chars: 2,
            handler: handler_list_add(),
        }),
    }
}

fn palette_minimal() -> PaletteDecl {
    PaletteDecl {
        sources: vec![],
        commands: vec![PaletteCommand {
            id: "close".into(),
            label: i18n("notes.close"),
            handler: Handler::Local(LocalAction::Noop),
        }],
        backend: None,
    }
}

fn collection_decl_derived_plain() -> CollectionDecl {
    CollectionDecl {
        id: "tags".into(),
        max_items: 500,
        derive: Some(CollectionDerive {
            source: "notes".into(),
            field: "tags".into(),
            conditions: vec![],
        }),
    }
}

fn panel_shell_n3() -> UiPayload {
    UiPayload::PanelShell(PanelShell {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        layout: list_selected_path(),
        slots: vec![],
        initial_state: vec![],
        initial_commands: vec![],
        ui: None,
        templates: vec![],
        collections: vec![
            CollectionDecl {
                id: "notes".into(),
                max_items: 10_000,
                derive: None,
            },
            CollectionDecl {
                id: "tags".into(),
                max_items: 500,
                derive: Some(CollectionDerive {
                    source: "notes".into(),
                    field: "tags".into(),
                    conditions: vec![condition("trashed", QueryOp::Eq, Value::Bool(false))],
                }),
            },
        ],
        i18n: None,
        shortcuts: vec![ShortcutDecl {
            chord: "Mod+Backslash".into(),
            handler: handler_list_move(),
            in_editable: false,
        }],
        palette: Some(palette()),
    })
}

fn shortcut_in_editable() -> ShortcutDecl {
    ShortcutDecl {
        chord: "Escape".into(),
        handler: Handler::Local(LocalAction::Toggle {
            path: path(&["__ui", "focus"]),
        }),
        in_editable: true,
    }
}

// ---- Base vectors, mirrored by the C# GoldenWireTests sample builders ----

/// C# `SampleText()`.
fn sample_text() -> Component {
    Text {
        content: BindRef::Literal(Value::Text("Hello".into())),
        style: TextStyle::Body,
        tone: Some(Tone::Primary),
        align: None,
        wrap: None,
        max_lines: Some(3),
        format: None,
        streaming: None,
    }
    .into_component("txt-1")
    .expect("Text")
}

/// C# `SampleHeading()`: bound content with a key and an index segment, a
/// backend click handler with static params and a test id.
fn sample_heading() -> Component {
    let mut c = Heading {
        content: BindRef::Bound(StatePath::new(vec![
            PathSegment::Key("title".into()),
            PathSegment::Index(2),
        ])),
        level: 2,
        tone: None,
        align: None,
    }
    .into_component("hd-1")
    .expect("Heading");
    c.handlers = Some(HandlerMap(vec![(
        EventKind::Click,
        Handler::Backend {
            action_id: "do-it".into(),
            params: CborMap(vec![
                ("aa".into(), Value::Text("x".into())),
                ("zz".into(), Value::U64(9)),
            ]),
            optimistic: None,
            on_failure: FailurePolicy::Toast,
            lane: ActionLane::Serial,
            include_state: Vec::new(),
        },
    )]));
    c.test_id = Some(TestId::new("hd-test").expect("test id"));
    c
}

fn panel_shell_base() -> UiPayload {
    UiPayload::PanelShell(PanelShell {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        layout: Stack {
            gap: Spacing::Md,
            align: FlexAlign::Stretch,
            children: vec![sample_text(), sample_heading()],
            padding: None,
            justify: None,
            style: None,
            responsive: None,
        }
        .into_component("root")
        .expect("Stack"),
        slots: vec![SlotDecl {
            id: "content".into(),
            semantics: SlotSemantics::MainContent,
            default_state: SlotDefault::Loading,
            cache_policy: CachePolicy::TtlSeconds { value: 60 },
            visibility: SlotVisibility::Always,
            max_payload_bytes: None,
        }],
        initial_state: vec![StateEntry {
            path: path(&["count"]),
            value: Value::U64(42),
        }],
        initial_commands: vec![],
        ui: None,
        templates: vec![],
        collections: vec![],
        i18n: None,
        shortcuts: vec![],
        palette: None,
    })
}

fn slot_content_base() -> UiPayload {
    UiPayload::SlotContent(SlotContent {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        slot_id: "content".into(),
        fragment: sample_text(),
        state_overlay: Some(vec![StateEntry {
            path: path(&["ready"]),
            value: Value::Bool(true),
        }]),
    })
}

fn state_patch_base() -> UiPayload {
    UiPayload::StatePatch(StatePatch {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        base_revision: 3,
        new_revision: 4,
        ops: vec![
            PatchOp {
                path: path(&["count"]),
                op: PatchOpKind::Increment { delta: -2 },
            },
            PatchOp {
                path: path(&["items"]),
                op: PatchOpKind::AppendArray {
                    value: Value::Text("new".into()),
                },
            },
            PatchOp {
                path: path(&["tmp"]),
                op: PatchOpKind::Delete,
            },
        ],
    })
}

// ---- Union families not covered by the vectors above ----

/// `IconRef` in a component field (EmptyState key 0).
fn empty_state_icon() -> Component {
    EmptyState {
        icon: IconRef::Named {
            name: IconName::Add,
            size: Some(IconSize::Lg),
            tone: None,
        },
        heading: BindRef::Literal(Value::Text("Brak".into())),
        message: None,
        primary_action: None,
        secondary_action: None,
        variant: EmptyStateVariant::Compact,
    }
    .into_component("empty")
    .expect("EmptyState")
}

/// `ValueFormat` in a component field (Text key 6).
fn text_value_format() -> Component {
    Text {
        content: BindRef::Bound(path(&["total"])),
        style: TextStyle::Body,
        tone: None,
        align: None,
        wrap: None,
        max_lines: None,
        format: Some(ValueFormat::Number {
            decimals: 2,
            thousands_sep: true,
        }),
        streaming: None,
    }
    .into_component("sum")
    .expect("Text")
}

fn command_toast() -> Command {
    Command::Toast {
        tone: Tone::Success,
        title: "Zapisano".into(),
        body: None,
        duration_ms: Some(3000),
        action_label: None,
        action_id: None,
    }
}

fn validation_rules() -> Vec<ValidationRule> {
    vec![
        ValidationRule::Required,
        ValidationRule::MinLength { value: 3 },
        ValidationRule::Max { value: 9.5 },
    ]
}

fn protocol_welcome_resumed() -> ProtocolWelcome {
    ProtocolWelcome {
        protocol_version: ProtocolVersion::V1,
        server_version: "tentaflow-core/0.5.0".into(),
        session_id: SessionId::from_bytes([9; 16]),
        capabilities_granted: vec![],
        capabilities_rejected: vec![CapabilityRejection {
            capability: "webtransport_datagrams".into(),
            reason: "not_available".into(),
        }],
        resume_status: ResumeStatus::Resumed {
            mode: ResumeMode::Snapshot,
            next_msg_id: 42,
        },
        server_limits: ServerLimits {
            max_message_bytes: 1_048_576,
            max_state_path_segments: 32,
            max_components_per_fragment: 1000,
            max_component_depth: 64,
            max_state_patch_ops: 256,
            max_concurrent_streams: 32,
            max_queue_per_channel: 1024,
            default_rate_limit_actions_per_sec: 100,
            server_credit_budget: CreditBudget::default(),
        },
        server_time_ms: 1_700_000_000_000,
    }
}

fn text_map(entries: &[(&str, Value)]) -> Value {
    Value::Map(
        entries
            .iter()
            .map(|(k, v)| (Value::Text((*k).into()), v.clone()))
            .collect(),
    )
}

fn job_start_input() -> JobStartInput {
    JobStartInput {
        name: "delete-collection".into(),
        params: text_map(&[("collection", Value::Text("c-1".into()))]),
        on_complete: Some("deleted".into()),
    }
}

fn tool_register_input() -> ToolRegisterInput {
    ToolRegisterInput {
        name: "ask".into(),
        description: "Pytanie do kolekcji".into(),
        parameters: text_map(&[
            ("type", Value::Text("object".into())),
            (
                "required",
                Value::Array(vec![Value::Text("question".into())]),
            ),
        ]),
        return_schema: None,
        keywords: vec!["rag".into()],
    }
}

fn user_info_output() -> UserInfoOutput {
    UserInfoOutput {
        id: Some("u-1".into()),
        username: "jan".into(),
        display_name: Some("Jan Kowalski".into()),
        email: None,
        groups: vec!["sprzedaż".into()],
    }
}

/// One usable alias and one whose owner is not installed yet.
fn alias_available_list_output() -> AvailableAliasListOutput {
    AvailableAliasListOutput {
        aliases: vec![
            AvailableAlias {
                alias_id: "translator-llm".into(),
                target_model: Some("bielik-7b".into()),
                methods: vec!["chat".into(), "generate".into()],
                strategy: Some(AliasStrategy::RoundRobin),
                grant_status: AliasGrantStatus::AutoGranted,
                visibility: Some(AliasVisibility::Restricted),
                active: true,
                required: false,
            },
            AvailableAlias {
                alias_id: "translator-stt".into(),
                target_model: None,
                methods: vec![],
                strategy: None,
                grant_status: AliasGrantStatus::Pending,
                visibility: None,
                active: false,
                required: true,
            },
        ],
    }
}

fn flow_invoke_input() -> FlowInvokeInput {
    FlowInvokeInput {
        flow_id: "summarize".into(),
        input: Some(Value::Map(vec![
            (Value::Text("text".into()), Value::Text("hello".into())),
            (Value::Text("limit".into()), Value::I64(-3)),
        ])),
        wait_ms: 5000,
    }
}

fn flow_invocation_output() -> FlowInvocationOutput {
    FlowInvocationOutput {
        invocation_id: "inv-1".into(),
        status: FlowInvocationStatus::Completed,
        started_at: "2026-01-01T00:00:00Z".into(),
        finished_at: Some("2026-01-01T00:00:01Z".into()),
        operators_completed: 2,
        operators_total: 2,
        error: None,
        result: Some(Value::Map(vec![(
            Value::Text("records".into()),
            Value::Array(vec![Value::U64(7)]),
        )])),
    }
}

/// A process-driven panel action: the only kind of call carrying a key.
fn tool_request() -> ToolRequest {
    ToolRequest {
        tool: "ui.main.save".into(),
        params: CborMap(vec![
            ("text".into(), Value::Text("hej".into())),
            ("__panel_epoch".into(), Value::U64(7)),
        ]),
        user_id: "u-1".into(),
        idempotency_key: Some("req-7".into()),
    }
}

/// A system event has no source user.
fn event_delivery() -> EventDelivery {
    EventDelivery {
        event_type: "go2.estop".into(),
        payload: text_map(&[("latched", Value::Bool(true))]),
        source_addon: Some("go2".into()),
        source_user: None,
        timestamp_ms: 1_767_225_600_000,
    }
}

fn produced() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("text_component", to_vec(&sample_text())),
        ("heading_with_handler", to_vec(&sample_heading())),
        ("panel_shell_payload", to_vec(&panel_shell_base())),
        ("slot_content_payload", to_vec(&slot_content_base())),
        ("state_patch_payload", to_vec(&state_patch_base())),
        ("empty_state_icon", to_vec(&empty_state_icon())),
        ("text_value_format", to_vec(&text_value_format())),
        ("command_toast", to_vec(&command_toast())),
        ("validation_rules", to_vec(&validation_rules())),
        (
            "protocol_welcome_resumed",
            to_vec(&protocol_welcome_resumed()),
        ),
        ("handler_include_state", to_vec(&handler_include_state())),
        ("bind_ref_i18n", to_vec(&bind_ref_i18n())),
        ("bind_ref_i18n_no_args", to_vec(&bind_ref_i18n_no_args())),
        ("panel_shell_n2_payload", to_vec(&panel_shell_n2())),
        (
            "panel_open_context_cursors",
            to_vec(&panel_open_context_cursors()),
        ),
        ("collection_delta_payload", to_vec(&collection_delta())),
        (
            "bind_ref_collection_count",
            to_vec(&bind_ref_collection_count()),
        ),
        (
            "bind_ref_collection_count_all",
            to_vec(&bind_ref_collection_count_all()),
        ),
        (
            "bind_ref_collection_field",
            to_vec(&bind_ref_collection_field()),
        ),
        ("handler_list_add", to_vec(&handler_list_add())),
        ("handler_list_remove", to_vec(&handler_list_remove())),
        ("handler_list_move", to_vec(&handler_list_move())),
        ("handler_flush_debounce", to_vec(&handler_flush_debounce())),
        ("list_selected_path", to_vec(&list_selected_path())),
        ("bind_ref_match", to_vec(&bind_ref_match())),
        (
            "handler_list_add_record",
            to_vec(&handler_list_add_record()),
        ),
        ("list_horizontal", to_vec(&list_horizontal())),
        (
            "panel_open_context_ui_state",
            to_vec(&panel_open_context_ui_state()),
        ),
        (
            "collection_query_no_presets",
            to_vec(&collection_query_no_presets()),
        ),
        ("palette_decl_minimal", to_vec(&palette_minimal())),
        (
            "collection_decl_derived_plain",
            to_vec(&collection_decl_derived_plain()),
        ),
        ("panel_shell_n3_payload", to_vec(&panel_shell_n3())),
        ("shortcut_in_editable", to_vec(&shortcut_in_editable())),
        ("job_start_input", to_vec(&job_start_input())),
        (
            "job_cancel_input",
            to_vec(&JobCancelInput {
                job_id: "job-123-ab".into(),
            }),
        ),
        ("tool_register_input", to_vec(&tool_register_input())),
        ("user_info_output", to_vec(&user_info_output())),
        (
            "alias_available_list_output",
            to_vec(&alias_available_list_output()),
        ),
        ("flow_invoke_input", to_vec(&flow_invoke_input())),
        ("flow_invocation_output", to_vec(&flow_invocation_output())),
        (
            "bus_consume_next_output",
            to_vec(&BusConsumeNextOutput::empty()),
        ),
        ("tool_request", to_vec(&tool_request())),
        ("event_delivery", to_vec(&event_delivery())),
    ]
}

fn to_vec<T: minicbor::Encode<()>>(v: &T) -> Vec<u8> {
    minicbor::to_vec(v).expect("encode")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn golden_file() -> HashMap<String, String> {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt");
    std::fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("read {}: {e}", file.display()))
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, hex)| (name.to_string(), hex.trim().to_string()))
        .collect()
}

#[test]
fn n2_n3_messages_match_dotnet_golden_vectors() {
    let print = std::env::var_os("TENTAFLOW_PRINT_DOTNET_GOLDEN").is_some();
    let golden = golden_file();
    for (name, bytes) in produced() {
        validate_canonical(&bytes).unwrap_or_else(|e| panic!("{name}: not canonical: {e:?}"));
        let line = hex(&bytes);
        if print {
            println!("{name} {line}");
            continue;
        }
        assert_eq!(
            golden.get(name).map(String::as_str),
            Some(line.as_str()),
            "{name}: Rust bytes differ from vectors.txt"
        );
    }
}

#[test]
fn base_and_family_vectors_decode_back() {
    for p in [panel_shell_base(), slot_content_base(), state_patch_base()] {
        let back: UiPayload = minicbor::decode(&to_vec(&p)).unwrap();
        assert_eq!(back, p);
    }
    for c in [sample_heading(), empty_state_icon(), text_value_format()] {
        let back: Component = minicbor::decode(&to_vec(&c)).unwrap();
        assert_eq!(back, c);
    }
    assert_eq!(
        EmptyState::try_from_component(&empty_state_icon())
            .unwrap()
            .icon,
        IconRef::Named {
            name: IconName::Add,
            size: Some(IconSize::Lg),
            tone: None
        }
    );
    let back: Command = minicbor::decode(&to_vec(&command_toast())).unwrap();
    assert_eq!(back, command_toast());
    let back: Vec<ValidationRule> = minicbor::decode(&to_vec(&validation_rules())).unwrap();
    assert_eq!(back, validation_rules());
    let back: ProtocolWelcome = minicbor::decode(&to_vec(&protocol_welcome_resumed())).unwrap();
    assert_eq!(back, protocol_welcome_resumed());
}

#[test]
fn n2_golden_messages_decode_back() {
    let shell: UiPayload = minicbor::decode(&to_vec(&panel_shell_n2())).unwrap();
    assert_eq!(shell, panel_shell_n2());
    let delta: UiPayload = minicbor::decode(&to_vec(&collection_delta())).unwrap();
    assert_eq!(delta, collection_delta());
    let ctx: PanelOpenContext = minicbor::decode(&to_vec(&panel_open_context_cursors())).unwrap();
    assert_eq!(ctx, panel_open_context_cursors());
    let UiPayload::CollectionDelta(d) = collection_delta() else {
        unreachable!()
    };
    assert_eq!(d.validate(), Ok(()));
}

#[test]
fn n3_golden_messages_validate_and_decode_back() {
    let shell: UiPayload = minicbor::decode(&to_vec(&panel_shell_n3())).unwrap();
    assert_eq!(shell, panel_shell_n3());
    let UiPayload::PanelShell(s) = panel_shell_n3() else {
        unreachable!()
    };
    for c in &s.collections {
        assert_eq!(c.validate(), Ok(()));
    }
    assert_eq!(palette().validate(), Ok(()));
    assert_eq!(palette_minimal().validate(), Ok(()));
    assert_eq!(collection_decl_derived_plain().validate(), Ok(()));
    assert_eq!(shortcut_in_editable().validate(), Ok(()));
    let back: ShortcutDecl = minicbor::decode(&to_vec(&shortcut_in_editable())).unwrap();
    assert_eq!(back, shortcut_in_editable());
    let list = List::try_from_component(&list_horizontal()).unwrap();
    assert_eq!(list.orientation, Some(ListOrientation::Horizontal));
    let ctx: PanelOpenContext = minicbor::decode(&to_vec(&panel_open_context_ui_state())).unwrap();
    assert_eq!(ctx, panel_open_context_ui_state());
    for b in [
        bind_ref_collection_count(),
        bind_ref_collection_count_all(),
        bind_ref_collection_field(),
        bind_ref_match(),
    ] {
        let back: BindRef = minicbor::decode(&to_vec(&b)).unwrap();
        assert_eq!(back, b);
    }
    for h in [
        handler_list_add(),
        handler_list_remove(),
        handler_list_move(),
        handler_flush_debounce(),
        handler_list_add_record(),
    ] {
        let back: Handler = minicbor::decode(&to_vec(&h)).unwrap();
        assert_eq!(back, h);
    }
}
