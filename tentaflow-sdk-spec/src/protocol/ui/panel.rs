// =============================================================================
// File: protocol/ui/panel.rs - panel lifecycle messages (§6.2)
// Purpose: typed PanelOpen + PanelOpenContext (with Viewport), PanelShell,
// PanelReady, PanelError, PanelClose (with CloseReason), PanelReset. The
// PanelShell keys from 7 on (`ui`, `templates`, `collections`, `i18n`,
// `shortcuts`, `palette`) and `PanelOpenContext.collection_cursors` /
// `ui_state` are omitted while empty, so a shell or context that uses none of
// them keeps its bytes; a decoder that predates them skips the keys.
// =============================================================================

use crate::protocol::wire_union::prealloc;
use minicbor::{Decode, Decoder, Encode, Encoder};

use super::bind::{roots, StatePath};
use super::collection::{CollectionCursor, CollectionDecl};
use super::command::Command;
use super::component::Component;
use super::error_code::ErrorCode;
use super::palette::PaletteDecl;
use super::shortcut::ShortcutDecl;
use super::slot::{SlotDecl, StateEntry};

/// `skip_if` predicate for the list-valued keys added after the first
/// release: an empty list stays off the wire.
fn is_empty<T>(v: &[T]) -> bool {
    v.is_empty()
}

/// Client viewport geometry as observed at PanelOpen.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Viewport {
    #[n(0)]
    pub width_px: u32,
    #[n(1)]
    pub height_px: u32,
    #[n(2)]
    pub density: f64,
}

/// Panel-open context enriched by core (assigned_epoch is core-controlled).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PanelOpenContext {
    #[n(0)]
    pub user_id: String,
    #[n(1)]
    pub locale: String,
    #[n(2)]
    pub theme: String,
    #[n(3)]
    pub viewport: Viewport,
    #[n(4)]
    pub deep_link: Option<String>,
    #[n(5)]
    pub prefers_reduced_motion: bool,
    #[n(6)]
    pub prefers_high_contrast: bool,
    /// Set by core, NOT by frontend. Addon MUST echo it back in PanelShell.
    #[n(7)]
    pub assigned_epoch: u64,
    /// Last `seq` the client holds per collection of this panel, so the
    /// addon can answer with deltas instead of a reset (§6.9).
    #[n(8)]
    #[cbor(skip_if = "is_empty")]
    pub collection_cursors: Vec<CollectionCursor>,
    /// The `__ui` values the client kept for this panel (its persisted
    /// paths, §8.3), so the addon can render the restored view - the active
    /// tab's content - in the open reply itself. Untrusted browser input:
    /// Core keeps only what [`retain_client_ui_state`] accepts.
    #[n(9)]
    #[cbor(skip_if = "is_empty")]
    pub ui_state: Vec<StateEntry>,
}

/// Most `__ui` values one `PanelOpenContext.ui_state` carries (one per
/// persisted path).
pub const UI_STATE_MAX_ENTRIES: usize = UI_DECL_MAX_PATHS;
/// Most encoded bytes of the values of one `PanelOpenContext.ui_state`.
pub const UI_STATE_MAX_BYTES: usize = 16_384;

/// Keeps the `ui_state` entries a panel may receive, in order: a path inside
/// `__ui` (at least two segments) seen for the first time, while the count
/// stays within [`UI_STATE_MAX_ENTRIES`] and the encoded values within
/// [`UI_STATE_MAX_BYTES`]. Everything else is dropped, never an error: the
/// values only restore a view, and the panel opens without them.
pub fn retain_client_ui_state(entries: &mut Vec<StateEntry>) {
    let mut bytes = 0usize;
    let mut kept: Vec<StateEntry> = Vec::with_capacity(entries.len().min(UI_STATE_MAX_ENTRIES));
    for entry in entries.drain(..) {
        if kept.len() == UI_STATE_MAX_ENTRIES {
            break;
        }
        if entry.path.root_key() != Some(roots::UI) || entry.path.segments.len() < 2 {
            continue;
        }
        if kept.iter().any(|k| k.path == entry.path) {
            continue;
        }
        let Ok(encoded) = minicbor::to_vec(&entry.value) else {
            continue;
        };
        if bytes + encoded.len() > UI_STATE_MAX_BYTES {
            continue;
        }
        bytes += encoded.len();
        kept.push(entry);
    }
    *entries = kept;
}

/// `PanelOpen` (0x0101). Frontend→Core; Core enriches with assigned_epoch
/// before dispatching to addon.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PanelOpen {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub ctx: PanelOpenContext,
}

/// `PanelShell` (0x0102). Addon→Core→Frontend.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PanelShell {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub layout: Component,
    #[n(4)]
    pub slots: Vec<SlotDecl>,
    #[n(5)]
    pub initial_state: Vec<StateEntry>,
    #[n(6)]
    pub initial_commands: Vec<Command>,
    /// Defaults and persisted paths of the client-owned `__ui` root.
    #[n(7)]
    pub ui: Option<UiDecl>,
    /// Component templates referenced by id from `List.item_template_id`,
    /// `TabItem.content_template_id`, `Table.expanded_row_template_id` and
    /// `TableColumn.template_id`.
    #[n(8)]
    #[cbor(skip_if = "is_empty")]
    pub templates: Vec<TemplateDecl>,
    /// Keyed collections the panel's lists render (§6.9).
    #[n(9)]
    #[cbor(skip_if = "is_empty")]
    pub collections: Vec<CollectionDecl>,
    /// Translated texts for `BindRef::I18n`, one locale. Filled by Core from
    /// the addon package for the locale of `PanelOpenContext`; an addon
    /// leaves it `None` and Core overwrites whatever it sends.
    #[n(10)]
    pub i18n: Option<I18nTable>,
    /// Keyboard shortcuts active while the panel has focus.
    #[n(11)]
    #[cbor(skip_if = "is_empty")]
    pub shortcuts: Vec<ShortcutDecl>,
    /// What the panel adds to the dashboard's command palette while open.
    #[n(12)]
    pub palette: Option<PaletteDecl>,
}

/// Paths an `__ui` declaration may hold at most (defaults and persist each).
pub const UI_DECL_MAX_PATHS: usize = 64;
/// Templates one panel may declare.
pub const PANEL_MAX_TEMPLATES: usize = 64;
/// Entries of one i18n table. Core fills the table, so this bounds what a
/// package may ship rather than what an addon may send.
pub const I18N_MAX_ENTRIES: usize = 4096;
/// Maximum length of one translated text, in bytes (§9 `max_string_bytes`).
pub const I18N_MAX_TEXT_BYTES: usize = 16_384;

/// The client-owned `__ui` root of a panel (§8.3). Only the browser writes
/// it; the addon sets its starting values here and reads it back only
/// through `Handler.include_state`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct UiDecl {
    /// Starting values, applied when the panel opens and no persisted value
    /// exists. Every path starts with `__ui`.
    #[n(0)]
    pub defaults: Vec<StateEntry>,
    /// `__ui` paths the client keeps across reloads (in `localStorage`,
    /// keyed by server, user, addon and panel).
    #[n(1)]
    pub persist: Vec<StatePath>,
}

impl UiDecl {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.defaults.len() > UI_DECL_MAX_PATHS || self.persist.len() > UI_DECL_MAX_PATHS {
            return Err("UiDecl: more than UI_DECL_MAX_PATHS (64) defaults or persist paths");
        }
        let all_ui = self
            .defaults
            .iter()
            .map(|e| &e.path)
            .chain(self.persist.iter())
            .all(|p| p.root_key() == Some(roots::UI));
        if !all_ui {
            return Err("UiDecl: every default and persist path must start with __ui");
        }
        Ok(())
    }
}

/// A component tree instantiated per item. Paths starting with `__item`
/// inside it are relative to the item it renders.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct TemplateDecl {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub root: Component,
}

/// Translations of one locale: `key -> text`, encoded as a canonical CBOR
/// map. Texts use `{name}` placeholders and `{name|one|few|many}` plural
/// forms (the number of forms follows the locale's plural rules).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct I18nTable {
    /// BCP 47 tag of the language the texts are in (the requested locale or
    /// the fallback Core picked).
    #[n(0)]
    pub locale: String,
    #[n(1)]
    pub texts: TextTable,
}

/// `tstr -> tstr` map with canonical key order on the wire and unique keys.
/// The encoder sorts, so entries may be built in any order; a decoded table
/// holds them in wire (canonical) order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextTable(pub Vec<(String, String)>);

impl TextTable {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Canonical (§2.1) order of text keys: shorter encodings first, then
/// bytewise - for UTF-8 text that is length first, then the bytes.
fn canonical_text_order(a: &str, b: &str) -> core::cmp::Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

impl<C> Encode<C> for TextTable {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        let mut sorted: Vec<&(String, String)> = self.0.iter().collect();
        sorted.sort_by(|a, b| canonical_text_order(&a.0, &b.0));
        if sorted.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(minicbor::encode::Error::message("TextTable: duplicate key"));
        }
        e.map(sorted.len() as u64)?;
        for (k, v) in sorted {
            e.str(k)?.str(v)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for TextTable {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let len = d
            .map()?
            .ok_or_else(|| minicbor::decode::Error::message("indefinite-length map forbidden"))?;
        if len > I18N_MAX_ENTRIES as u64 {
            return Err(minicbor::decode::Error::message(
                "TextTable exceeds I18N_MAX_ENTRIES (4096)",
            ));
        }
        let mut entries: Vec<(String, String)> = Vec::with_capacity(prealloc(len));
        for _ in 0..len {
            let k = d.str()?.to_string();
            let v = d.str()?.to_string();
            if v.len() > I18N_MAX_TEXT_BYTES {
                return Err(minicbor::decode::Error::message(
                    "TextTable text exceeds I18N_MAX_TEXT_BYTES",
                ));
            }
            entries.push((k, v));
        }
        let mut keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_str()).collect();
        keys.sort_unstable();
        if keys.windows(2).any(|w| w[0] == w[1]) {
            return Err(minicbor::decode::Error::message("TextTable: duplicate key"));
        }
        Ok(TextTable(entries))
    }
}

/// `PanelReady` (0x0103). Frontend→Core.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PanelReady {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub first_paint_ms: u32,
}

/// `PanelError` (0x0104). Core→Frontend.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PanelError {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub code: ErrorCode,
    /// Developer-facing message ≤ 256 chars. UI renders i18n by `code`.
    #[n(3)]
    pub message: String,
}

wire_enum! {
    /// Reason a panel session is ending.
    pub enum CloseReason {
        UserNavigated = 0 => "user_navigated",
        ConnectionDropped = 1 => "connection_dropped",
        AddonUnloaded = 2 => "addon_unloaded",
        ServerInitiated = 3 => "server_initiated",
    }
}

/// `PanelClose` (0x0105). Frontend→Core→Addon.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PanelClose {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub reason: CloseReason,
}

/// `PanelReset` (0x0106). Core→Frontend. Always core-initiated.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PanelReset {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    /// MUST be strictly greater than the panel's current epoch.
    #[n(2)]
    pub new_panel_epoch: u64,
    #[n(3)]
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::{PathSegment, StatePath};
    use crate::protocol::ui::component::{Component, FieldMap};
    use crate::protocol::value::Value;

    fn rt<T>(v: T)
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + core::fmt::Debug,
    {
        let mut b1 = Vec::new();
        minicbor::encode(&v, &mut b1).unwrap();
        let d: T = minicbor::decode(&b1).unwrap();
        assert_eq!(d, v);
        let mut b2 = Vec::new();
        minicbor::encode(&d, &mut b2).unwrap();
        assert_eq!(b1, b2);
    }

    fn empty_component() -> Component {
        Component {
            tag: 0x0001,
            id: "root".into(),
            fields: FieldMap::default(),
            handlers: None,
            bind: None,
            a11y: None,
            visibility: None,
            test_id: None,
        }
    }

    #[test]
    fn panel_open_roundtrip() {
        rt(PanelOpen {
            addon_id: "tentavision".into(),
            panel_id: "cameras".into(),
            ctx: PanelOpenContext {
                user_id: "u-1".into(),
                locale: "pl-PL".into(),
                theme: "dark".into(),
                viewport: Viewport {
                    width_px: 1920,
                    height_px: 1080,
                    density: 1.5,
                },
                deep_link: None,
                prefers_reduced_motion: false,
                prefers_high_contrast: false,
                assigned_epoch: 7,
                collection_cursors: vec![],
                ui_state: vec![],
            },
        });
    }

    #[test]
    fn panel_shell_roundtrip() {
        rt(PanelShell {
            addon_id: "x".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            layout: empty_component(),
            slots: vec![],
            initial_state: vec![StateEntry {
                path: StatePath::new(vec![PathSegment::Key("k".into())]),
                value: Value::U64(0),
            }],
            initial_commands: vec![],
            ui: None,
            templates: vec![],
            collections: vec![],
            i18n: None,
            shortcuts: vec![],
            palette: None,
        });
    }

    #[test]
    fn panel_ready_roundtrip() {
        rt(PanelReady {
            addon_id: "x".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            first_paint_ms: 42,
        });
    }

    #[test]
    fn panel_error_roundtrip() {
        rt(PanelError {
            addon_id: "x".into(),
            panel_id: "p".into(),
            code: ErrorCode::AddonTimeout,
            message: "addon did not respond in 2000ms".into(),
        });
    }

    #[test]
    fn panel_close_roundtrip() {
        rt(PanelClose {
            addon_id: "x".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            reason: CloseReason::UserNavigated,
        });
    }

    #[test]
    fn panel_reset_roundtrip() {
        rt(PanelReset {
            addon_id: "x".into(),
            panel_id: "p".into(),
            new_panel_epoch: 2,
            reason: "addon-crashed".into(),
        });
    }

    /// The PanelShell of the first release, as an older decoder sees it.
    #[derive(Debug, Clone, PartialEq, Encode, Decode)]
    #[cbor(map)]
    struct LegacyPanelShell {
        #[n(0)]
        addon_id: String,
        #[n(1)]
        panel_id: String,
        #[n(2)]
        panel_epoch: u64,
        #[n(3)]
        layout: Component,
        #[n(4)]
        slots: Vec<SlotDecl>,
        #[n(5)]
        initial_state: Vec<StateEntry>,
        #[n(6)]
        initial_commands: Vec<Command>,
    }

    fn shell() -> PanelShell {
        PanelShell {
            addon_id: "x".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            layout: empty_component(),
            slots: vec![],
            initial_state: vec![StateEntry {
                path: StatePath::new(vec![PathSegment::Key("k".into())]),
                value: Value::U64(0),
            }],
            initial_commands: vec![],
            ui: None,
            templates: vec![],
            collections: vec![],
            i18n: None,
            shortcuts: vec![],
            palette: None,
        }
    }

    fn legacy(s: &PanelShell) -> LegacyPanelShell {
        LegacyPanelShell {
            addon_id: s.addon_id.clone(),
            panel_id: s.panel_id.clone(),
            panel_epoch: s.panel_epoch,
            layout: s.layout.clone(),
            slots: s.slots.clone(),
            initial_state: s.initial_state.clone(),
            initial_commands: s.initial_commands.clone(),
        }
    }

    fn ui_path(keys: &[&str]) -> StatePath {
        StatePath::new(keys.iter().map(|k| PathSegment::Key((*k).into())).collect())
    }

    fn full_shell() -> PanelShell {
        use crate::protocol::ui::handler::{Handler, LocalAction};
        PanelShell {
            ui: Some(UiDecl {
                defaults: vec![StateEntry {
                    path: ui_path(&["__ui", "tab"]),
                    value: Value::Text("list".into()),
                }],
                persist: vec![ui_path(&["__ui", "split"])],
            }),
            templates: vec![TemplateDecl {
                id: "row".into(),
                root: empty_component(),
            }],
            collections: vec![
                CollectionDecl {
                    id: "rows".into(),
                    max_items: 10_000,
                    derive: None,
                },
                CollectionDecl {
                    id: "tags".into(),
                    max_items: 500,
                    derive: Some(super::super::collection::CollectionDerive {
                        source: "rows".into(),
                        field: "tags".into(),
                        conditions: vec![],
                    }),
                },
            ],
            i18n: Some(I18nTable {
                locale: "pl-PL".into(),
                // Canonical order (length first), as a decoder returns it.
                texts: TextTable(vec![
                    ("a".into(), "{count|notatka|notatki|notatek}".into()),
                    ("notes.title".into(), "Notatki".into()),
                ]),
            }),
            shortcuts: vec![ShortcutDecl {
                chord: "Mod+Shift+F".into(),
                handler: Handler::Local(LocalAction::Toggle {
                    path: ui_path(&["__ui", "__focus_mode"]),
                }),
                in_editable: false,
            }],
            palette: Some(PaletteDecl {
                sources: vec![],
                commands: vec![super::super::palette::PaletteCommand {
                    id: "focus".into(),
                    label: super::super::bind::BindRef::I18n {
                        key: "notes.palette.focus".into(),
                        args: vec![],
                    },
                    handler: Handler::Local(LocalAction::Toggle {
                        path: ui_path(&["__ui", "__focus_mode"]),
                    }),
                }],
                backend: None,
            }),
            ..shell()
        }
    }

    #[test]
    fn panel_shell_without_new_fields_keeps_legacy_bytes() {
        let s = shell();
        assert_eq!(
            minicbor::to_vec(&s).unwrap(),
            minicbor::to_vec(legacy(&s)).unwrap()
        );
    }

    #[test]
    fn legacy_decoder_drops_new_panel_shell_keys() {
        let s = full_shell();
        let old: LegacyPanelShell = minicbor::decode(&minicbor::to_vec(&s).unwrap()).unwrap();
        assert_eq!(old, legacy(&s));
    }

    #[test]
    fn text_table_is_canonical_and_rejects_duplicates() {
        let t = TextTable(vec![
            ("bb".into(), "2".into()),
            ("a".into(), "1".into()),
            ("ab".into(), "3".into()),
        ]);
        let bytes = minicbor::to_vec(&t).unwrap();
        // Length first, then bytes: "a" < "ab" < "bb".
        let mut want = Vec::new();
        let mut e = minicbor::Encoder::new(&mut want);
        e.map(3).unwrap();
        for (k, v) in [("a", "1"), ("ab", "3"), ("bb", "2")] {
            e.str(k).unwrap().str(v).unwrap();
        }
        assert_eq!(bytes, want);
        assert!(minicbor::to_vec(TextTable(vec![
            ("a".into(), "1".into()),
            ("a".into(), "2".into()),
        ]))
        .is_err());
        let mut dup = Vec::new();
        let mut e = minicbor::Encoder::new(&mut dup);
        e.map(2).unwrap();
        e.str("a").unwrap().str("1").unwrap();
        e.str("a").unwrap().str("2").unwrap();
        assert!(minicbor::decode::<TextTable>(&dup).is_err());
    }

    #[test]
    fn ui_decl_paths_must_start_with_ui() {
        let ok = UiDecl {
            defaults: vec![],
            persist: vec![ui_path(&["__ui", "split"])],
        };
        assert_eq!(ok.validate(), Ok(()));
        let bad = UiDecl {
            defaults: vec![StateEntry {
                path: ui_path(&["__draft", "x"]),
                value: Value::Null,
            }],
            persist: vec![],
        };
        assert!(bad.validate().is_err());
    }

    fn open_ctx(cursors: Vec<CollectionCursor>) -> PanelOpenContext {
        PanelOpenContext {
            user_id: "u".into(),
            locale: "de-DE".into(),
            theme: "light".into(),
            viewport: Viewport {
                width_px: 1280,
                height_px: 800,
                density: 2.0,
            },
            deep_link: None,
            prefers_reduced_motion: false,
            prefers_high_contrast: false,
            assigned_epoch: 9,
            collection_cursors: cursors,
            ui_state: vec![],
        }
    }

    #[test]
    fn panel_open_context_ui_state_roundtrip_and_omit_when_empty() {
        let mut ctx = open_ctx(vec![]);
        let without = minicbor::to_vec(&ctx).unwrap();
        ctx.ui_state = vec![StateEntry {
            path: ui_path(&["__ui", "active_tab"]),
            value: Value::Text("n1".into()),
        }];
        rt(ctx.clone());
        let with = minicbor::to_vec(&ctx).unwrap();
        assert_eq!(without[0], 0xa7);
        assert_eq!(with[0], 0xa8);
        assert_eq!(&with[1..without.len()], &without[1..]);
    }

    #[test]
    fn client_ui_state_keeps_only_ui_paths_within_the_caps() {
        let entry = |path: &[&str], value: Value| StateEntry {
            path: ui_path(path),
            value,
        };
        let mut entries = vec![
            entry(&["__ui", "tab"], Value::Text("a".into())),
            entry(&["data", "x"], Value::Bool(true)),
            entry(&["__ui"], Value::Null),
            entry(&["__draft", "x"], Value::Null),
            entry(&["__ui", "tab"], Value::Text("b".into())),
            entry(
                &["__ui", "big"],
                Value::Text("x".repeat(UI_STATE_MAX_BYTES)),
            ),
            entry(&["__ui", "side"], Value::Bool(false)),
        ];
        retain_client_ui_state(&mut entries);
        assert_eq!(
            entries,
            vec![
                entry(&["__ui", "tab"], Value::Text("a".into())),
                entry(&["__ui", "side"], Value::Bool(false)),
            ]
        );
        let mut many: Vec<StateEntry> = (0..UI_STATE_MAX_ENTRIES + 5)
            .map(|i| entry(&["__ui", &format!("k{i}")], Value::U64(i as u64)))
            .collect();
        retain_client_ui_state(&mut many);
        assert_eq!(many.len(), UI_STATE_MAX_ENTRIES);
    }

    #[test]
    fn panel_open_context_cursors_roundtrip_and_omit_when_empty() {
        rt(open_ctx(vec![CollectionCursor {
            collection_id: "rows".into(),
            seq: 17,
        }]));
        // deep_link is None, so 7 keys without cursors and 8 with them.
        let without = minicbor::to_vec(open_ctx(vec![])).unwrap();
        assert_eq!(without[0], 0xa7);
        let with = minicbor::to_vec(open_ctx(vec![CollectionCursor {
            collection_id: "rows".into(),
            seq: 17,
        }]))
        .unwrap();
        assert_eq!(with[0], 0xa8);
        assert_eq!(&with[1..without.len()], &without[1..]);
    }
}
