// ===== File: tests/dotnet_golden.rs - Rust source of the C# SDK N2/N3 golden vectors =====
// Builds the N2 UI wire messages (Handler.include_state, BindRef i18n,
// PanelShell keys 7-11, PanelOpenContext.collection_cursors, CollectionDelta)
// and the N3 ones (BindRef collection_count/collection_field, list_add/
// list_remove/list_move/list_replace, derived collections, sort presets (and an empty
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
// The collab lines (N4) pin the RichEditor and DocHistory components, the
// collab host function and export payloads and the `CollabFrame`s the
// browser codec test (`ui-golden-vectors.test.js`) decodes as well (P8s adds
// the version history frames, with a nested `VersionEntry`). The file store
// lines (N4 P4d) pin the file host function, export and fetch payloads. The
// W1 lines pin the client-module wire: Handler.Client, StateCondition
// equals_path, SlotDecl.owner with UiDecl.persist_shapes, the client module
// descriptor in PanelShell, the RichEditor/DocHistory document keys, the
// collab open frames, ServerCall/ServerReply, PanelClose.open_intent, the
// client ABI records (CallContext, ClientInit, ClientEvent, ClientWake) and
// two `invalid_shell_*` lines the browser codec must refuse.
//
// Regenerate the lines after a deliberate wire change:
//   TENTAFLOW_PRINT_DOTNET_GOLDEN=1 cargo test -p tentaflow-sdk-spec \
//     --test dotnet_golden -- --nocapture
// and replace the matching lines in vectors.txt.

use std::collections::HashMap;
use std::path::PathBuf;

use tentaflow_sdk_spec::protocol::canonical::validate_canonical;
use tentaflow_sdk_spec::protocol::collab::{
    CollabAccess, CollabAccessAnswer, CollabAccessInput, CollabAccessOutput, CollabAccessQuery,
    CollabApplyInput, CollabApplyMode, CollabCloseReason, CollabContent, CollabFrame,
    CollabMaterializeInput, CollabMaterialized, CollabOpenInput, CollabOpenRefusal,
    CollabTaskError, VersionAuthor, VersionEntry, VersionKind,
};
use tentaflow_sdk_spec::protocol::control::{
    CapabilityRejection, CborMap, CreditBudget, ProtocolWelcome, ResumeMode, ResumeStatus,
    ServerLimits,
};
use tentaflow_sdk_spec::protocol::envelope::ProtocolVersion;
use tentaflow_sdk_spec::protocol::file_store::{
    FileAccess, FileAccessAnswer, FileAccessInput, FileAccessOutput, FileAccessQuery,
    FileAvailability, FileCommitInput, FileFetchOpen, FileMode, FileReadOutput,
};
use tentaflow_sdk_spec::protocol::ids::Hash32;
use tentaflow_sdk_spec::protocol::ids::{IdempotencyKey, SessionId};
use tentaflow_sdk_spec::protocol::sql::{SqlStatement, SqlValue};
use tentaflow_sdk_spec::protocol::ui::a11y::EventKind;
use tentaflow_sdk_spec::protocol::ui::action::{ActionStatus, CancelRead, ServerCall, ServerReply};
use tentaflow_sdk_spec::protocol::ui::actions::Button;
use tentaflow_sdk_spec::protocol::ui::bind::{BindRef, PathSegment, StatePath};
use tentaflow_sdk_spec::protocol::ui::client_abi::{
    CallContext, CallContextKind, ClientEvent, ClientInit, ClientWake, ClientWakeKind,
    ServerOutcome, ServerReplyBody,
};
use tentaflow_sdk_spec::protocol::ui::client_module::{
    ClientCollectionQuery, ClientCollectionResult, ServerFnDescriptor, ServerFnResult,
};
use tentaflow_sdk_spec::protocol::ui::collection::{
    CollectionCursor, CollectionDecl, CollectionDelta, CollectionDerive,
};
use tentaflow_sdk_spec::protocol::ui::command::Command;
use tentaflow_sdk_spec::protocol::ui::component::{Component, FieldMap, HandlerMap, TestId};
use tentaflow_sdk_spec::protocol::ui::data::text::{Heading, Text};
use tentaflow_sdk_spec::protocol::ui::data::{Chip, List};
use tentaflow_sdk_spec::protocol::ui::error_code::ErrorCode;
use tentaflow_sdk_spec::protocol::ui::form::SearchBox;
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, FailurePolicy, Handler, LocalAction};
use tentaflow_sdk_spec::protocol::ui::icon_name::IconName;
use tentaflow_sdk_spec::protocol::ui::inline::{
    ChipPrefix, ContainerWidth, IconRef, ResponsiveRule,
};
use tentaflow_sdk_spec::protocol::ui::inline::{
    CollectionQuery, I18nArg, MatchCase, QueryCondition, QuerySortKey, QuerySortPreset, RecordField,
};
use tentaflow_sdk_spec::protocol::ui::layout::containers::{Box as UiBox, Stack};
use tentaflow_sdk_spec::protocol::ui::molecules::empty::EmptyState;
use tentaflow_sdk_spec::protocol::ui::palette::{
    PaletteBackend, PaletteCommand, PaletteDecl, PaletteSource,
};
use tentaflow_sdk_spec::protocol::ui::panel::{
    ClientModuleRef, ClientUnavailable, CloseReason, I18nTable, PanelClose, PanelOpenContext,
    PanelShell, PersistField, PersistShape, ServerFnInfo, TemplateDecl, TextTable, UiDecl,
    Viewport,
};
use tentaflow_sdk_spec::protocol::ui::patch::{PatchOp, PatchOpKind};
use tentaflow_sdk_spec::protocol::ui::shortcut::ShortcutDecl;
use tentaflow_sdk_spec::protocol::ui::slot::StateEntry;
use tentaflow_sdk_spec::protocol::ui::slot::{
    CachePolicy, SlotDecl, SlotDefault, SlotOwner, SlotSemantics, SlotVisibility,
};
use tentaflow_sdk_spec::protocol::ui::slot_msg::SlotContent;
use tentaflow_sdk_spec::protocol::ui::specialized::{DocHistory, RichEditor};
use tentaflow_sdk_spec::protocol::ui::state::StatePatch;
use tentaflow_sdk_spec::protocol::ui::tokens::{
    ButtonIconPosition, ButtonSize, ButtonVariant, ChipVariant, Density, EmptyStateVariant,
    FlexAlign, IconSize, ListOrientation, QueryOp, SearchVariant, SheetDetent, SortDirection,
    Spacing, TextStyle, Tone,
};
use tentaflow_sdk_spec::protocol::ui::ui_payload::UiPayload;
use tentaflow_sdk_spec::protocol::ui::validation::{StateCondition, ValidationRule};
use tentaflow_sdk_spec::protocol::ui::value_format::{DateTimeStyle, ValueFormat};
use tentaflow_sdk_spec::protocol::value::Value;
use tentaflow_sdk_spec::{
    AliasGrantStatus, AliasStrategy, AliasVisibility, AvailableAlias, AvailableAliasListOutput,
    BusConsumeNextOutput, EventDelivery, FlowInvocationOutput, FlowInvocationStatus,
    FlowInvokeInput, JobCancelInput, JobStartInput, ToolRegisterInput, ToolRequest, UserInfoOutput,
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
            persist_shapes: vec![PersistShape::Record {
                fields: vec![
                    PersistField {
                        key: "kind".into(),
                        shape: PersistShape::Enum {
                            values: vec!["px".into()],
                        },
                        optional: false,
                    },
                    PersistField {
                        key: "value".into(),
                        shape: PersistShape::Int {
                            min: 0,
                            max: 10_000,
                        },
                        optional: false,
                    },
                ],
            }],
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
        client: None,
        client_unavailable: None,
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
            origin: None,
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
        origin: None,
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

fn handler_list_replace() -> Handler {
    Handler::Local(LocalAction::ListReplace {
        path: path(&["__ui", "tabs"]),
        old: BindRef::Bound(path(&["__ui", "active_tab"])),
        value: BindRef::Bound(path(&["__item", "id"])),
        max_len: 12,
        select_path: Some(path(&["__ui", "active_tab"])),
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
        client: None,
        client_unavailable: None,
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
        highlights: None,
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
            owner: None,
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
        client: None,
        client_unavailable: None,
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

/// `ButtonIconPosition` in a component field (Button key 10).
fn button_icon_top() -> Component {
    Button {
        variant: ButtonVariant::Ghost,
        tone: Tone::Neutral,
        label: BindRef::Literal(Value::Text("Notatki".into())),
        icon_leading: Some(IconRef::Named {
            name: IconName::Add,
            size: None,
            tone: None,
        }),
        icon_trailing: None,
        size: ButtonSize::Sm,
        full_width: false,
        disabled: None,
        loading: None,
        density: Density::Compact,
        icon_position: Some(ButtonIconPosition::Top),
    }
    .into_component("mode")
    .expect("Button")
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
        highlights: None,
    }
    .into_component("sum")
    .expect("Text")
}

/// `DateTimeStyle::Compact` in a component field (Text key 6).
fn text_datetime_compact() -> Component {
    Text {
        content: BindRef::Bound(path(&["updated_at"])),
        style: TextStyle::Caption,
        tone: None,
        align: None,
        wrap: None,
        max_lines: None,
        format: Some(ValueFormat::DateTime {
            style: DateTimeStyle::Compact,
        }),
        streaming: None,
        highlights: None,
    }
    .into_component("date")
    .expect("Text")
}

/// `Chip.prefix` (key 8) on the `raised` variant: a tag chip, "#" in the
/// tag colour before a neutral name.
fn chip_tag_prefix() -> Component {
    Chip {
        variant: ChipVariant::Raised,
        tone: Tone::Neutral,
        label: BindRef::Literal(Value::Text("projekt".into())),
        icon: None,
        avatar: None,
        selected: None,
        removable: false,
        dot: None,
        prefix: Some(ChipPrefix {
            text: "#".into(),
            tone: Some(Tone::Tag),
        }),
    }
    .into_component("tag")
    .expect("Chip")
}

/// `SearchBox.icon` (key 8): a box that narrows a list shows a funnel.
fn search_box_filter() -> Component {
    SearchBox {
        bind_path: path(&["__ui", "filter"]),
        placeholder: BindRef::I18n {
            key: "notes.filter".into(),
            args: vec![],
        },
        debounce_ms: 150,
        variant: SearchVariant::Subtle,
        shortcut_hint: None,
        on_search_action_id: None,
        lane: None,
        size: None,
        icon: Some(IconName::Filter),
    }
    .into_component("filter")
    .expect("SearchBox")
}

/// `ResponsiveRule.sheet` (key 11) beside `hidden_unless` (key 10).
fn box_responsive_sheet() -> Component {
    UiBox {
        width: None,
        grow: None,
        align_self: None,
        padding: None,
        margin: None,
        children: Vec::new(),
        style: None,
        direction: None,
        gap: None,
        align: None,
        justify: None,
        responsive: Some(vec![ResponsiveRule::at(ContainerWidth::Px(720))
            .hidden_unless(path(&["__ui", "ph", "ctx"]))
            .sheet(SheetDetent::Medium)
            .wrap(true)]),
        collapse_priority: None,
    }
    .into_component("ctx")
    .expect("Box")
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

fn rich_editor() -> Component {
    RichEditor {
        doc_path: path(&["editor"]),
        read_only: Some(BindRef::Bound(path(&["note", "read_only"]))),
        placeholder: Some(BindRef::I18n {
            key: "notes.editor.placeholder".into(),
            args: vec![],
        }),
        toolbar: true,
        mode_path: Some(path(&["__ui", "editor_mode"])),
        status_path: Some(path(&["__ui", "save_status"])),
        dictation: false,
        link_action_id: Some("open_link".into()),
        link_collection_id: Some("notes".into()),
        link_title_field: Some("title".into()),
        link_target_path: Some(path(&["__ui", "link_target"])),
        aside_slot: None,
        meta_slot: None,
        version_path: None,
        dictation_disabled_reason: None,
        focus_path: None,
        doc_id: None,
        writable: None,
        handles_path: None,
        version_map_path: None,
        pending_title: None,
        access_path: None,
        reissue_action_id: None,
        creating_path: None,
        create_action_id: None,
        dictation_prompt_path: None,
    }
    .into_component("editor")
    .expect("rich editor")
}

/// N4 P8s: the editor's meta row, aside slot and compared version, and the
/// history list sharing that version path.
fn rich_editor_history() -> Component {
    RichEditor {
        doc_path: path(&["editor"]),
        read_only: None,
        placeholder: None,
        toolbar: true,
        mode_path: None,
        status_path: None,
        dictation: false,
        link_action_id: None,
        link_collection_id: None,
        link_title_field: None,
        link_target_path: None,
        aside_slot: Some("note-aside".into()),
        meta_slot: Some("note-meta".into()),
        version_path: Some(path(&["__ui", "version"])),
        dictation_disabled_reason: Some(BindRef::I18n {
            key: "notes.editor.dictation_unbound".into(),
            args: vec![],
        }),
        focus_path: Some(path(&["__ui", "editor_focus"])),
        doc_id: None,
        writable: None,
        handles_path: None,
        version_map_path: None,
        pending_title: None,
        access_path: None,
        reissue_action_id: None,
        creating_path: None,
        create_action_id: None,
        dictation_prompt_path: None,
    }
    .into_component("editor")
    .expect("rich editor")
}

fn doc_history() -> Component {
    DocHistory {
        doc_path: path(&["editor"]),
        version_path: path(&["__ui", "version"]),
        doc_id: None,
        handles_path: None,
        version_map_path: None,
    }
    .into_component("history")
    .expect("doc history")
}

fn collab_open_input() -> CollabOpenInput {
    CollabOpenInput {
        doc_id: "n1".into(),
        access: CollabAccess::Write,
        create_row: Some(SqlStatement {
            query: "INSERT INTO notes (id, title) VALUES (?, ?)".into(),
            params: vec![SqlValue::String("n1".into()), SqlValue::String("".into())],
        }),
    }
}

fn collab_apply_input() -> CollabApplyInput {
    CollabApplyInput {
        doc_id: "n1".into(),
        content: CollabContent::Markdown {
            text: "# Zażółć\n".into(),
        },
        mode: CollabApplyMode::Replace,
        base_sha256: Some(Hash32([0xab; 32])),
        create_row: None,
        title: Some("Zażółć".into()),
    }
}

fn collab_materialize_input() -> CollabMaterializeInput {
    CollabMaterializeInput {
        store: "notes".into(),
        docs: vec![CollabMaterialized {
            doc_id: "n1".into(),
            title: "Plan".into(),
            markdown: "Ala ma kota\n".into(),
            state_vector: vec![0x01, 0x8f, 0x01, 0x05],
            content_sha256: Hash32([0x11; 32]),
            word_count: 3,
            schema: 1,
            materialized_ms: 1_767_225_600_000,
            authored_here: true,
            edited: true,
            edited_ms: 1_767_225_599_999,
            update_count: 2,
        }],
    }
}

fn collab_access_input() -> CollabAccessInput {
    CollabAccessInput {
        store: "notes".into(),
        queries: vec![
            CollabAccessQuery {
                doc_id: "n1".into(),
                user_id: "u-1".into(),
            },
            CollabAccessQuery {
                doc_id: "n1".into(),
                user_id: "u-2".into(),
            },
        ],
    }
}

fn collab_access_output() -> CollabAccessOutput {
    CollabAccessOutput {
        answers: vec![
            CollabAccessAnswer {
                doc_id: "n1".into(),
                user_id: "u-1".into(),
                access: Some(CollabAccess::Read),
            },
            CollabAccessAnswer {
                doc_id: "n1".into(),
                user_id: "u-2".into(),
                access: None,
            },
        ],
    }
}

fn file_commit_input() -> FileCommitInput {
    FileCommitInput {
        store: "attachments".into(),
        staged_ref: "st-1".into(),
        scope_id: "n1".into(),
        name: "zdjęcie.jpg".into(),
        mode: Some(FileMode::OnDemand),
    }
}

fn file_read_output() -> FileReadOutput {
    FileReadOutput {
        availability: FileAvailability::Local,
        size: 5_000_000,
    }
}

fn file_access_input() -> FileAccessInput {
    FileAccessInput {
        store: "attachments".into(),
        queries: vec![FileAccessQuery {
            scope_id: "n1".into(),
            user_id: "u-1".into(),
        }],
    }
}

fn file_access_output() -> FileAccessOutput {
    FileAccessOutput {
        answers: vec![
            FileAccessAnswer {
                scope_id: "n1".into(),
                user_id: "u-1".into(),
                access: Some(FileAccess::Read),
            },
            FileAccessAnswer {
                scope_id: "n1".into(),
                user_id: "u-2".into(),
                access: None,
            },
        ],
    }
}

fn file_fetch_open() -> FileFetchOpen {
    FileFetchOpen {
        org_id: "org-default".into(),
        instance_id: "notes".into(),
        store: "attachments".into(),
        file_id: "f1".into(),
        sha256: Hash32([0x22; 32]),
    }
}

fn collab_frame_join() -> CollabFrame {
    CollabFrame::Join {
        handle: 9_007_199_254_740_991,
        state_vector: vec![0x01, 0x8f, 0x01, 0x05],
        prior_client_id: Some(4_242),
        schema: 1,
        prior_client_ids: vec![],
        epoch: 2,
    }
}

fn collab_frame_hello() -> CollabFrame {
    CollabFrame::Hello {
        handle: 77,
        doc_id: "n1".into(),
        access: CollabAccess::Write,
        client_id: 123_456_789,
        state_vector: vec![0x00],
        state: Some(vec![0x00, 0x00]),
        epoch: 2,
    }
}

fn collab_frame_closed() -> CollabFrame {
    CollabFrame::Closed {
        handle: 77,
        reason: CollabCloseReason::Outdated,
    }
}

fn collab_frame_get_version() -> CollabFrame {
    CollabFrame::GetVersion {
        handle: 77,
        seq: 3,
        version_id: "9f2c".into(),
    }
}

fn collab_frame_versions() -> CollabFrame {
    CollabFrame::Versions {
        handle: 77,
        seq: 3,
        head: 8,
        entries: vec![
            VersionEntry {
                id: "9f2c".into(),
                number: 8,
                kind: VersionKind::Restore,
                name: Some("Przed zmianą".into()),
                created_ms: 1_767_225_600_000,
                authors: vec![VersionAuthor {
                    user_id: "u-1".into(),
                    name: "Ala".into(),
                    tone: 3,
                }],
                ins: 120,
                del: 4,
                restored_from: Some(5),
            },
            VersionEntry {
                id: "07aa".into(),
                number: 7,
                kind: VersionKind::Session,
                name: None,
                created_ms: 1_767_225_000_000,
                authors: vec![],
                ins: 0,
                del: 0,
                restored_from: None,
            },
        ],
    }
}

fn collab_frame_preview() -> CollabFrame {
    CollabFrame::Preview {
        handle: 77,
        seq: 4,
        state: None,
        block_lines: vec![],
        error: Some(CollabTaskError::NotReady),
    }
}

/// W1: a handler run by the panel's client module, with the state it reads.
fn handler_client() -> Handler {
    Handler::Client {
        handler: "toggle_tree".into(),
        params: CborMap(vec![("id".into(), Value::Text("f1".into()))]),
        include_state: vec![path(&["__ui", "tree_expanded"])],
    }
}

fn state_condition_equals_path() -> StateCondition {
    StateCondition::EqualsPath {
        path: path(&["__ui", "active_tab"]),
        other: path(&["__item", "id"]),
    }
}

/// W1: a slot the client module fills, and the persist shapes of every
/// discriminant (Notes tabs: Records of OneOf[Id, Enum]).
fn ui_decl_client_slot() -> UiPayload {
    let tab_id = PersistShape::OneOf {
        shapes: vec![
            PersistShape::Id,
            PersistShape::Enum {
                values: vec!["search".into(), "graph".into()],
            },
        ],
    };
    UiPayload::PanelShell(PanelShell {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        layout: text("title", bind_ref_i18n_no_args()),
        slots: vec![SlotDecl {
            id: "tree".into(),
            semantics: SlotSemantics::SidePanel,
            default_state: SlotDefault::Empty,
            cache_policy: CachePolicy::None,
            visibility: SlotVisibility::Always,
            max_payload_bytes: None,
            owner: Some(SlotOwner::Client),
        }],
        initial_state: vec![],
        initial_commands: vec![],
        ui: Some(UiDecl {
            defaults: vec![],
            persist: vec![
                path(&["__ui", "tabs"]),
                path(&["__ui", "tree_expanded"]),
                path(&["__ui", "ph"]),
            ],
            persist_shapes: vec![
                PersistShape::Records {
                    max_len: 12,
                    fields: vec![
                        PersistField {
                            key: "id".into(),
                            shape: tab_id,
                            optional: false,
                        },
                        PersistField {
                            key: "kind".into(),
                            shape: PersistShape::Enum {
                                values: vec!["note".into(), "search".into()],
                            },
                            optional: false,
                        },
                    ],
                },
                PersistShape::List {
                    max_len: 256,
                    element: Box::new(PersistShape::Id),
                },
                PersistShape::Record {
                    fields: vec![PersistField {
                        key: "side".into(),
                        shape: PersistShape::Bool,
                        optional: true,
                    }],
                },
            ],
        }),
        templates: vec![],
        collections: vec![],
        i18n: None,
        shortcuts: vec![],
        palette: None,
        client: None,
        client_unavailable: None,
    })
}

/// W1: the client module descriptor Core puts into a shell it forwards, with
/// a shortcut running a client handler under a path comparison.
fn panel_shell_client() -> UiPayload {
    UiPayload::PanelShell(PanelShell {
        addon_id: "hello-dotnet".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        layout: text("title", bind_ref_i18n_no_args()),
        slots: vec![],
        initial_state: vec![],
        initial_commands: vec![],
        ui: None,
        templates: vec![],
        collections: vec![],
        i18n: None,
        shortcuts: vec![ShortcutDecl {
            chord: "Mod+Backslash".into(),
            handler: Handler::Local(LocalAction::Conditional {
                when: StateCondition::NotEqualsPath {
                    path: path(&["__ui", "active_tab"]),
                    other: path(&["__ui", "list_selected"]),
                },
                then: Box::new(handler_client()),
                else_branch: None,
            }),
            in_editable: false,
        }],
        palette: None,
        client: Some(ClientModuleRef {
            sha256: Hash32([0x5a; 32]),
            size: 65_536,
            wire_rev: 3,
            generation: 2,
            local_caps: vec![],
            max_memory_mb: 16,
            server_fns: vec![ServerFnInfo {
                name: "list_folder".into(),
                lane: ActionLane::Latest,
                mutates: false,
                max_arg_bytes: 1024,
                max_reply_bytes: 65_536,
            }],
            client_fns: vec!["toggle_tree".into()],
        }),
        client_unavailable: None,
    })
}

fn panel_shell_client_unavailable() -> UiPayload {
    match panel_shell_client() {
        UiPayload::PanelShell(mut shell) => {
            shell.client = None;
            shell.client_unavailable = Some(ClientUnavailable::NotAdmitted);
            UiPayload::PanelShell(shell)
        }
        _ => unreachable!(),
    }
}

fn rich_editor_doc() -> Component {
    RichEditor {
        doc_path: path(&["editor"]),
        read_only: None,
        placeholder: None,
        toolbar: true,
        mode_path: None,
        status_path: None,
        dictation: false,
        link_action_id: None,
        link_collection_id: None,
        link_title_field: None,
        link_target_path: None,
        aside_slot: None,
        meta_slot: None,
        version_path: None,
        dictation_disabled_reason: None,
        focus_path: None,
        doc_id: Some(BindRef::Bound(path(&["__ui", "active_tab"]))),
        writable: Some(BindRef::Literal(Value::Bool(true))),
        handles_path: Some(path(&["__ui", "doc_handles"])),
        version_map_path: Some(path(&["__ui", "versions"])),
        pending_title: Some(BindRef::Bound(path(&["draft", "title"]))),
        access_path: Some(path(&["__ui", "doc_access"])),
        reissue_action_id: Some("reissue_doc".into()),
        creating_path: Some(path(&["__ui", "creating"])),
        create_action_id: Some("create_note".into()),
        dictation_prompt_path: None,
    }
    .into_component("editor")
    .expect("rich editor doc")
}

fn doc_history_doc() -> Component {
    DocHistory {
        doc_path: path(&["editor"]),
        version_path: path(&["__ui", "version"]),
        doc_id: Some(BindRef::Bound(path(&["__ui", "active_tab"]))),
        handles_path: Some(path(&["__ui", "doc_handles"])),
        version_map_path: Some(path(&["__ui", "versions"])),
    }
    .into_component("history")
    .expect("doc history doc")
}

fn collab_frame_open() -> CollabFrame {
    CollabFrame::Open {
        request_id: 5,
        addon_id: "notes".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        doc_id: "n1".into(),
        want: CollabAccess::Write,
    }
}

fn collab_frame_opened() -> CollabFrame {
    CollabFrame::Opened {
        request_id: 5,
        handle: 77,
        access: CollabAccess::Read,
    }
}

fn collab_frame_open_refused() -> CollabFrame {
    CollabFrame::OpenRefused {
        request_id: 5,
        reason: CollabOpenRefusal::HandleLimit,
    }
}

fn server_reply_payload() -> UiPayload {
    UiPayload::ServerReply(ServerReply {
        addon_id: "notes".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        name: "list_folder".into(),
        status: ActionStatus::Ok,
        result: Some(vec![0xa0]),
    })
}

/// Refusals the browser tells apart by code and wait: an expired queue
/// wait may be retried, a rate limit after `retry_after_ms`.
fn server_reply_refused(status: ActionStatus) -> UiPayload {
    UiPayload::ServerReply(ServerReply {
        addon_id: "notes".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        name: "move_note".into(),
        status,
        result: None,
    })
}

fn client_wake_reply() -> ClientWake {
    ClientWake {
        wake_id: 3,
        kind: ClientWakeKind::Reply,
        reply: Some(ServerReplyBody {
            outcome: ServerOutcome::RateLimited,
            result: None,
            error: None,
            retry_after_ms: Some(250),
        }),
        watch_id: None,
    }
}

fn server_call_payload() -> UiPayload {
    UiPayload::ServerCall(ServerCall {
        addon_id: "notes".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        name: "move_note".into(),
        args: vec![0x82, 0x01, 0x02],
        idempotency_key: Some(IdempotencyKey::from_bytes([0x3c; 16])),
        user_gesture: true,
    })
}

fn cancel_read_payload() -> UiPayload {
    UiPayload::CancelRead(CancelRead {
        addon_id: "notes".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        intent: 12,
    })
}

fn panel_close_open_intent() -> UiPayload {
    UiPayload::PanelClose(PanelClose {
        addon_id: "notes".into(),
        panel_id: "main".into(),
        panel_epoch: 7,
        reason: CloseReason::UserNavigated,
        open_intent: Some(12),
    })
}

fn call_context() -> CallContext {
    CallContext {
        user_id: "u-1".into(),
        panel_epoch: 7,
        panel_id: "main".into(),
        locale: Some("pl-PL".into()),
        kind: CallContextKind::ServerCall,
    }
}

/// The elements of `server_fns.cbor` of the C# `SampleServerFns`
/// (ServerFnTests.cs); the file is them concatenated in name order.
fn server_fn_greet() -> ServerFnDescriptor {
    ServerFnDescriptor {
        name: "greet".into(),
        lane: ActionLane::Latest,
        max_arg_bytes: 256,
        max_reply_bytes: 32 * 1024,
        mutates: false,
        rate_per_s: None,
    }
}

fn server_fn_set_greeting() -> ServerFnDescriptor {
    ServerFnDescriptor {
        name: "set_greeting".into(),
        lane: ActionLane::Serial,
        max_arg_bytes: 16 * 1024,
        max_reply_bytes: 32 * 1024,
        mutates: true,
        rate_per_s: Some(2),
    }
}

/// The `result` of a server reply: the function's own `Ok` and `Err`.
fn server_fn_result_ok() -> ServerFnResult {
    ServerFnResult::Ok(Value::Text("note".into()))
}

/// Null under the required key: C# `Ok(Value.Null())`, Rust `Ok(None)`.
fn server_fn_result_ok_null() -> ServerFnResult {
    ServerFnResult::Ok(Value::Null)
}

fn server_fn_result_err() -> ServerFnResult {
    ServerFnResult::Err(Value::U64(1))
}

/// Input and output of the client import `collection_query`.
fn client_collection_query() -> ClientCollectionQuery {
    ClientCollectionQuery {
        collection: "notes".into(),
        query: collection_query_no_presets(),
        limit: 20,
    }
}

fn client_collection_result() -> ClientCollectionResult {
    ClientCollectionResult {
        items: vec![item("n1", "Inbox", 3)],
        total: 1,
    }
}

fn client_init() -> ClientInit {
    ClientInit {
        addon_id: "notes".into(),
        panel_id: "main".into(),
        epoch: 7,
        locale: "pl-PL".into(),
    }
}

fn client_event() -> ClientEvent {
    ClientEvent {
        params: CborMap(vec![("id".into(), Value::Text("f1".into()))]),
        detail: Value::Null,
        state: CborMap(vec![(
            "__ui.tree_expanded".into(),
            Value::Array(vec![Value::Text("f1".into())]),
        )]),
    }
}

/// Deliberately invalid shells the browser codec must refuse (§4.6): a
/// persisted path without its shape, and both client keys at once.
fn invalid_shell_unshaped_persist() -> UiPayload {
    match panel_shell_n2() {
        UiPayload::PanelShell(mut shell) => {
            if let Some(ui) = shell.ui.as_mut() {
                ui.persist_shapes.clear();
            }
            UiPayload::PanelShell(shell)
        }
        _ => unreachable!(),
    }
}

fn invalid_shell_client_both() -> UiPayload {
    match panel_shell_client() {
        UiPayload::PanelShell(mut shell) => {
            shell.client_unavailable = Some(ClientUnavailable::NotAdmitted);
            UiPayload::PanelShell(shell)
        }
        _ => unreachable!(),
    }
}

/// `panel_shell_client` changed by `edit`: the shells a page must refuse
/// although they decode.
fn client_shell_with(edit: impl FnOnce(&mut PanelShell)) -> UiPayload {
    match panel_shell_client() {
        UiPayload::PanelShell(mut shell) => {
            edit(&mut shell);
            UiPayload::PanelShell(shell)
        }
        _ => unreachable!(),
    }
}

fn invalid_shell_client_no_module() -> UiPayload {
    client_shell_with(|shell| shell.client = None)
}

fn invalid_shell_client_not_exported() -> UiPayload {
    client_shell_with(|shell| {
        if let Some(module) = shell.client.as_mut() {
            module.client_fns = vec!["other".into()];
        }
    })
}

fn invalid_shell_client_bad_name() -> UiPayload {
    client_shell_with(|shell| {
        shell.client = None;
        shell.client_unavailable = Some(ClientUnavailable::NotAdmitted);
        shell.shortcuts[0].handler = Handler::Client {
            handler: "Toggle-Tree".into(),
            params: CborMap(vec![]),
            include_state: vec![],
        };
    })
}

fn invalid_shell_client_include_state() -> UiPayload {
    client_shell_with(|shell| {
        shell.shortcuts[0].handler = Handler::Client {
            handler: "toggle_tree".into(),
            params: CborMap(vec![]),
            include_state: vec![path(&["data", "tree_expanded"])],
        };
    })
}

/// `rich_editor_doc` with `version_map_path` written as an explicit null: a
/// typed field never carries null on the wire, only a free-form `Value` does.
fn invalid_rich_editor_null_path() -> Component {
    let key = tentaflow_sdk_spec::protocol::ui::schema::ALL_COMPONENTS
        .iter()
        .find(|c| c.name == "RichEditor")
        .and_then(|c| c.fields.iter().find(|f| f.name == "version_map_path"))
        .expect("RichEditor.version_map_path")
        .key;
    let mut c = rich_editor_doc();
    for (k, v) in &mut c.fields.0 {
        if *k == key {
            *v = Value::Null;
        }
    }
    c
}

fn produced() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("text_component", to_vec(&sample_text())),
        ("heading_with_handler", to_vec(&sample_heading())),
        ("panel_shell_payload", to_vec(&panel_shell_base())),
        ("slot_content_payload", to_vec(&slot_content_base())),
        ("state_patch_payload", to_vec(&state_patch_base())),
        ("empty_state_icon", to_vec(&empty_state_icon())),
        ("button_icon_top", to_vec(&button_icon_top())),
        ("text_datetime_compact", to_vec(&text_datetime_compact())),
        ("box_responsive_sheet", to_vec(&box_responsive_sheet())),
        ("search_box_filter", to_vec(&search_box_filter())),
        ("chip_tag_prefix", to_vec(&chip_tag_prefix())),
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
        ("handler_list_replace", to_vec(&handler_list_replace())),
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
        ("rich_editor_component", to_vec(&rich_editor())),
        ("collab_open_input", to_vec(&collab_open_input())),
        ("collab_apply_input", to_vec(&collab_apply_input())),
        (
            "collab_materialize_input",
            to_vec(&collab_materialize_input()),
        ),
        ("collab_access_input", to_vec(&collab_access_input())),
        ("collab_access_output", to_vec(&collab_access_output())),
        ("collab_frame_join", to_vec(&collab_frame_join())),
        ("collab_frame_hello", to_vec(&collab_frame_hello())),
        ("collab_frame_closed", to_vec(&collab_frame_closed())),
        (
            "rich_editor_history_component",
            to_vec(&rich_editor_history()),
        ),
        ("doc_history_component", to_vec(&doc_history())),
        (
            "collab_frame_get_version",
            to_vec(&collab_frame_get_version()),
        ),
        ("collab_frame_versions", to_vec(&collab_frame_versions())),
        ("collab_frame_preview", to_vec(&collab_frame_preview())),
        ("file_commit_input", to_vec(&file_commit_input())),
        ("file_read_output", to_vec(&file_read_output())),
        ("file_access_input", to_vec(&file_access_input())),
        ("file_access_output", to_vec(&file_access_output())),
        ("file_fetch_open", to_vec(&file_fetch_open())),
        ("handler_client", to_vec(&handler_client())),
        (
            "state_condition_equals_path",
            to_vec(&state_condition_equals_path()),
        ),
        ("panel_shell_client_slot", to_vec(&ui_decl_client_slot())),
        ("panel_shell_client", to_vec(&panel_shell_client())),
        (
            "panel_shell_client_unavailable",
            to_vec(&panel_shell_client_unavailable()),
        ),
        ("rich_editor_doc_component", to_vec(&rich_editor_doc())),
        ("doc_history_doc_component", to_vec(&doc_history_doc())),
        ("collab_frame_open", to_vec(&collab_frame_open())),
        ("collab_frame_opened", to_vec(&collab_frame_opened())),
        (
            "collab_frame_open_refused",
            to_vec(&collab_frame_open_refused()),
        ),
        ("server_reply_payload", to_vec(&server_reply_payload())),
        ("client_wake_reply", to_vec(&client_wake_reply())),
        ("server_call_payload", to_vec(&server_call_payload())),
        ("cancel_read_payload", to_vec(&cancel_read_payload())),
        (
            "server_reply_queue_expired",
            to_vec(&server_reply_refused(ActionStatus::Rejected {
                reason: "queue_wait_expired".into(),
                error_code: ErrorCode::QueueWaitExpired as u16,
            })),
        ),
        (
            "server_reply_rate_limited",
            to_vec(&server_reply_refused(ActionStatus::RateLimited {
                retry_after_ms: 750,
            })),
        ),
        (
            "panel_close_open_intent",
            to_vec(&panel_close_open_intent()),
        ),
        ("call_context", to_vec(&call_context())),
        ("server_fn_greet", to_vec(&server_fn_greet())),
        ("server_fn_set_greeting", to_vec(&server_fn_set_greeting())),
        ("server_fn_result_ok", to_vec(&server_fn_result_ok())),
        ("server_fn_result_err", to_vec(&server_fn_result_err())),
        (
            "server_fn_result_ok_null",
            to_vec(&server_fn_result_ok_null()),
        ),
        (
            "client_collection_query",
            to_vec(&client_collection_query()),
        ),
        (
            "client_collection_result",
            to_vec(&client_collection_result()),
        ),
        ("client_init", to_vec(&client_init())),
        ("client_event", to_vec(&client_event())),
        (
            "invalid_shell_unshaped_persist",
            to_vec(&invalid_shell_unshaped_persist()),
        ),
        (
            "invalid_shell_client_both",
            to_vec(&invalid_shell_client_both()),
        ),
        (
            "invalid_shell_client_no_module",
            to_vec(&invalid_shell_client_no_module()),
        ),
        (
            "invalid_shell_client_not_exported",
            to_vec(&invalid_shell_client_not_exported()),
        ),
        (
            "invalid_shell_client_bad_name",
            to_vec(&invalid_shell_client_bad_name()),
        ),
        (
            "invalid_shell_client_include_state",
            to_vec(&invalid_shell_client_include_state()),
        ),
        (
            "invalid_rich_editor_null_path",
            to_vec(&invalid_rich_editor_null_path()),
        ),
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
    for c in [
        sample_heading(),
        empty_state_icon(),
        button_icon_top(),
        text_value_format(),
        text_datetime_compact(),
        box_responsive_sheet(),
        search_box_filter(),
        chip_tag_prefix(),
    ] {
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

#[test]
fn collab_golden_messages_decode_back() {
    for f in [
        collab_frame_join(),
        collab_frame_hello(),
        collab_frame_closed(),
        collab_frame_get_version(),
        collab_frame_versions(),
        collab_frame_preview(),
    ] {
        let back: CollabFrame = minicbor::decode(&to_vec(&f)).unwrap();
        assert_eq!(back, f);
    }
    assert!(collab_frame_join().from_client() && !collab_frame_hello().from_client());
    let back: CollabApplyInput = minicbor::decode(&to_vec(&collab_apply_input())).unwrap();
    assert_eq!(back, collab_apply_input());
    let back: CollabAccessOutput = minicbor::decode(&to_vec(&collab_access_output())).unwrap();
    assert_eq!(back, collab_access_output());
    let editor = RichEditor::try_from_component(&rich_editor()).unwrap();
    assert_eq!(editor.link_collection_id.as_deref(), Some("notes"));
    assert!(collab_frame_get_version().from_client() && !collab_frame_versions().from_client());
    let editor = RichEditor::try_from_component(&rich_editor_history()).unwrap();
    assert_eq!(editor.meta_slot.as_deref(), Some("note-meta"));
    assert_eq!(editor.focus_path, Some(path(&["__ui", "editor_focus"])));
    let history = DocHistory::try_from_component(&doc_history()).unwrap();
    assert_eq!(Some(history.version_path), editor.version_path);
}

#[test]
fn file_store_golden_messages_decode_back() {
    let back: FileCommitInput = minicbor::decode(&to_vec(&file_commit_input())).unwrap();
    assert_eq!(back, file_commit_input());
    let back: FileAccessOutput = minicbor::decode(&to_vec(&file_access_output())).unwrap();
    assert_eq!(back, file_access_output());
    let back: FileFetchOpen = minicbor::decode(&to_vec(&file_fetch_open())).unwrap();
    assert_eq!(back, file_fetch_open());
}

/// The hand-written W1 codecs read their own golden bytes back to the same
/// value (§5.2), and the two invalid shells still decode: refusing them is
/// the validator's job, which the browser codec runs after decoding.
#[test]
fn client_module_vectors_decode_back() {
    fn back<T>(v: T)
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + std::fmt::Debug,
    {
        assert_eq!(minicbor::decode::<T>(&to_vec(&v)).unwrap(), v);
    }
    for p in [
        server_call_payload(),
        cancel_read_payload(),
        server_reply_payload(),
        panel_close_open_intent(),
        panel_shell_client(),
        ui_decl_client_slot(),
    ] {
        back(p);
    }
    back(call_context());
    back(server_fn_result_ok());
    back(server_fn_result_err());
    back(server_fn_result_ok_null());
    back(client_collection_query());
    back(client_collection_result());
    back(client_init());
    back(client_event());
    back(client_wake_reply());
    for f in [
        collab_frame_open(),
        collab_frame_opened(),
        collab_frame_open_refused(),
    ] {
        back(f);
    }
    for p in [
        invalid_shell_unshaped_persist(),
        invalid_shell_client_both(),
        invalid_shell_client_no_module(),
        invalid_shell_client_not_exported(),
        invalid_shell_client_bad_name(),
        invalid_shell_client_include_state(),
    ] {
        let UiPayload::PanelShell(shell) = minicbor::decode(&to_vec(&p)).unwrap() else {
            panic!("shell");
        };
        assert!(tentaflow_sdk_spec::protocol::ui::walk::validate_shell(&shell).is_err());
    }
}
