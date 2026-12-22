// =============================================================================
// File: protocol/ui/panel.rs - panel lifecycle messages (§6.2)
// Purpose: typed PanelOpen + PanelOpenContext (with Viewport), PanelShell,
// PanelReady, PanelError, PanelClose (with CloseReason), PanelReset. The
// PanelShell keys from 7 on (`ui`, `templates`, `collections`, `i18n`,
// `shortcuts`, `palette`) and `PanelOpenContext.collection_cursors` /
// `ui_state` are omitted while empty, so a shell or context that uses none of
// them keeps its bytes; a decoder that predates them skips the keys.
// =============================================================================

use crate::protocol::ids::Hash32;
use crate::protocol::ui::schema::{FieldMeta, InlineMeta};
use crate::protocol::wire_union::{prealloc, UnionReader, UnionWriter};
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use super::action::{SERVER_CALL_MAX_ARG_BYTES, SERVER_REPLY_MAX_RESULT_BYTES};
use super::bind::{roots, StatePath};
use super::collection::{CollectionCursor, CollectionDecl};
use super::command::Command;
use super::component::Component;
use super::error_code::ErrorCode;
use super::handler::{is_client_fn_name, ActionLane};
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
    /// The admitted client module of the addon. Filled only by Core; Core
    /// refuses an addon shell that sets it.
    #[n(13)]
    #[cbor(
        decode_with = "crate::protocol::wire_union::decode_present",
        nil = "crate::protocol::wire_union::absent"
    )]
    pub client: Option<ClientModuleRef>,
    /// Set by Core instead of `client` for an addon whose client code Core
    /// did not admit: its `Handler::Client` declarations stay valid but do
    /// not run. Excludes `client`.
    #[n(14)]
    #[cbor(
        decode_with = "crate::protocol::wire_union::decode_present",
        nil = "crate::protocol::wire_union::absent"
    )]
    pub client_unavailable: Option<ClientUnavailable>,
}

wire_enum! {
    /// Why a panel's client handlers cannot run (`PanelShell.client_unavailable`).
    pub enum ClientUnavailable {
        NotAdmitted = 0 => "not_admitted",
    }
}

/// Most server functions / client handlers one module declares.
pub const CLIENT_MODULE_MAX_FNS: usize = 256;
/// Most local capabilities one client module may use.
pub const CLIENT_MODULE_MAX_LOCAL_CAPS: usize = 64;
/// Largest `ClientModuleRef.max_memory_mb` (manifest `[client] max_memory_mb`
/// is 1-64).
pub const CLIENT_MODULE_MAX_MEMORY_MB: u16 = 64;

/// The client module of a panel (`PanelShell.client`): what the browser
/// fetches, checks and instantiates, and the projection of the approved
/// descriptors it checks calls against before sending them. Decoded
/// strictly (keys in order, no unknown key, no null, limits while reading).
#[derive(Debug, Clone, PartialEq, Eq, Encode)]
#[cbor(map)]
pub struct ClientModuleRef {
    /// SHA-256 of the (instrumented) `client.wasm` the browser fetches.
    #[n(0)]
    pub sha256: Hash32,
    #[n(1)]
    pub size: u32,
    /// `ADDON_WIRE_REV` the module carries in its `tentaflow.wire_rev`
    /// section.
    #[n(2)]
    pub wire_rev: u32,
    /// Runtime generation of the addon the module belongs to.
    #[n(3)]
    pub generation: u64,
    /// `LocalAction` discriminants (`wire-numbers.lock`) the module may run
    /// through `run_local`.
    #[n(4)]
    pub local_caps: Vec<u32>,
    #[n(5)]
    pub max_memory_mb: u16,
    /// Projection of the approved `server_fns.cbor`.
    #[n(6)]
    pub server_fns: Vec<ServerFnInfo>,
    /// Names of the approved `client_fns.cbor` (exports `tf_cli__<name>`).
    #[n(7)]
    pub client_fns: Vec<String>,
}

impl ClientModuleRef {
    /// Names follow the client-function grammar and are unique.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.server_fns.len() > CLIENT_MODULE_MAX_FNS
            || self.client_fns.len() > CLIENT_MODULE_MAX_FNS
        {
            return Err("ClientModuleRef: more than CLIENT_MODULE_MAX_FNS (256) functions");
        }
        if self.local_caps.len() > CLIENT_MODULE_MAX_LOCAL_CAPS {
            return Err("ClientModuleRef: more than CLIENT_MODULE_MAX_LOCAL_CAPS (64) local caps");
        }
        if !(1..=CLIENT_MODULE_MAX_MEMORY_MB).contains(&self.max_memory_mb) {
            return Err("ClientModuleRef: max_memory_mb is outside 1-64");
        }
        self.server_fns
            .iter()
            .try_for_each(ServerFnInfo::validate)?;
        let server = self.server_fns.iter().map(|f| f.name.as_str());
        let client = self.client_fns.iter().map(String::as_str);
        for names in [server.collect::<Vec<_>>(), client.collect::<Vec<_>>()] {
            if !names.iter().all(|n| is_client_fn_name(n)) {
                return Err("ClientModuleRef: a function name is outside [a-z0-9_]{1,64}");
            }
            let mut sorted = names;
            sorted.sort_unstable();
            if sorted.windows(2).any(|w| w[0] == w[1]) {
                return Err("ClientModuleRef: a function name is declared twice");
            }
        }
        Ok(())
    }
}

/// One approved server function (`#[server]`), as the browser sees it.
/// Decoded strictly like [`ClientModuleRef`].
#[derive(Debug, Clone, PartialEq, Eq, Encode)]
#[cbor(map)]
pub struct ServerFnInfo {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub lane: ActionLane,
    #[n(2)]
    pub mutates: bool,
    #[n(3)]
    pub max_arg_bytes: u32,
    #[n(4)]
    pub max_reply_bytes: u32,
}

impl ServerFnInfo {
    /// The name grammar and the per-function size bounds of `#[server]`:
    /// arguments up to 512 KiB, a reply up to the 64 KiB a queued
    /// `ServerReply` may carry.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !is_client_fn_name(&self.name) {
            return Err("ServerFnInfo: name is outside [a-z0-9_]{1,64}");
        }
        if self.max_arg_bytes as usize > SERVER_CALL_MAX_ARG_BYTES {
            return Err("ServerFnInfo: max_arg_bytes exceeds 512 KiB");
        }
        if self.max_reply_bytes as usize > SERVER_REPLY_MAX_RESULT_BYTES {
            return Err("ServerFnInfo: max_reply_bytes exceeds 64 KiB");
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ClientModuleRef {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientModuleRef")?;
        let v = Self {
            sha256: r.req(0, "sha256", ctx)?,
            size: r.req(1, "size", ctx)?,
            wire_rev: r.req(2, "wire_rev", ctx)?,
            generation: r.req(3, "generation", ctx)?,
            local_caps: r.req_list(4, CLIENT_MODULE_MAX_LOCAL_CAPS, "local_caps", ctx)?,
            max_memory_mb: r.req(5, "max_memory_mb", ctx)?,
            server_fns: r.req_list(6, CLIENT_MODULE_MAX_FNS, "server_fns", ctx)?,
            client_fns: r.req_list(7, CLIENT_MODULE_MAX_FNS, "client_fns", ctx)?,
        };
        r.end()?;
        v.validate().map_err(DecodeError::message)?;
        Ok(v)
    }
}

impl<'b, C> Decode<'b, C> for ServerFnInfo {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ServerFnInfo")?;
        let name: String = r.req(0, "name", ctx)?;
        if !is_client_fn_name(&name) {
            return Err(r.invalid("name is outside [a-z0-9_]{1,64}"));
        }
        let v = Self {
            name,
            lane: r.req(1, "lane", ctx)?,
            mutates: r.req(2, "mutates", ctx)?,
            max_arg_bytes: r.req(3, "max_arg_bytes", ctx)?,
            max_reply_bytes: r.req(4, "max_reply_bytes", ctx)?,
        };
        r.end()?;
        v.validate().map_err(DecodeError::message)?;
        Ok(v)
    }
}

const fn meta_field(key: u8, name: &'static str, wire: &'static str, required: bool) -> FieldMeta {
    FieldMeta {
        key,
        name,
        wire,
        required,
        default: None,
    }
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
    /// The shape of each `persist` path, in the same order: the client
    /// stores a value only when it matches, so no persisted path can hold
    /// free text.
    #[n(2)]
    pub persist_shapes: Vec<PersistShape>,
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
        if self.persist_shapes.len() != self.persist.len() {
            return Err("UiDecl: persist_shapes must give one shape per persist path");
        }
        if self
            .persist
            .iter()
            .enumerate()
            .any(|(i, p)| self.persist[..i].contains(p))
        {
            return Err("UiDecl: a persist path is listed twice");
        }
        self.persist_shapes
            .iter()
            .try_for_each(PersistShape::validate)
    }
}

/// Longest list a `List` / `Records` shape allows.
pub const PERSIST_MAX_LEN: u16 = 256;
/// Most values of an `Enum` shape (and fields of a record).
pub const PERSIST_MAX_VALUES: usize = 64;
/// Longest `Enum` value and record key, in bytes.
pub const PERSIST_MAX_VALUE_BYTES: usize = 64;
/// Most shapes of a `OneOf`.
pub const PERSIST_ONE_OF_MAX: usize = 8;
/// Largest magnitude of an `Int` bound (JavaScript's safe integers).
pub const PERSIST_INT_LIMIT: i64 = 1 << 53;
/// Deepest nesting of shapes a decoder follows: `Records` -> field `OneOf`
/// -> member, or `List` -> `OneOf` -> member.
const PERSIST_MAX_DEPTH: usize = 2;

/// What a persisted `__ui` value may look like (`UiDecl.persist_shapes`).
/// `Id` is a value of the grammar
/// `^[a-z][a-z0-9]{0,15}_[0-9a-f]{32}(_[0-9a-f]{8}_[0-9a-f]{16})?$`
/// ([`is_persist_id`]); `List` is an array of unique scalars; `Records` an
/// array of maps and `Record` one map with exactly the declared keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistShape {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    Enum {
        values: Vec<String>,
    },
    Id,
    List {
        max_len: u16,
        element: Box<PersistShape>,
    },
    Records {
        max_len: u16,
        fields: Vec<PersistField>,
    },
    Record {
        fields: Vec<PersistField>,
    },
    OneOf {
        shapes: Vec<PersistShape>,
    },
}

wire_union_meta! {
    PersistShape => persist_shape {
        Bool = 0 => "bool",
        Int = 1 => "int" { min = 1: "i64", max = 2: "i64" },
        Enum = 2 => "enum" { values = 1: "Array<tstr>" },
        Id = 3 => "id",
        List = 4 => "list" { max_len = 1: "u16", element = 2: "Inline<PersistShape>" },
        Records = 5 => "records" {
            max_len = 1: "u16",
            fields = 2: "Array<Inline<PersistField>>",
        },
        Record = 6 => "record" { fields = 1: "Array<Inline<PersistField>>" },
        OneOf = 7 => "one_of" { shapes = 1: "Array<Inline<PersistShape>>" },
    }
}

/// One key of a `Record` / `Records` shape: `{0: key, 1: shape, 2:
/// optional}`. An optional key may be missing from the map; no other key
/// may be in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistField {
    pub key: String,
    pub shape: PersistShape,
    pub optional: bool,
}

impl PersistField {
    pub const META: InlineMeta = InlineMeta {
        name: "PersistField",
        fields: &[
            meta_field(0, "key", "tstr", true),
            meta_field(1, "shape", "Inline<PersistShape>", true),
            meta_field(2, "optional", "bool", true),
        ],
    };
}

/// True for a value of the persisted `Id` grammar.
pub fn is_persist_id(s: &str) -> bool {
    let b = s.as_bytes();
    let Some(sep) = b.iter().position(|c| *c == b'_') else {
        return false;
    };
    let hex = |part: &[u8], len: usize| {
        part.len() == len
            && part
                .iter()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
    };
    let prefix = &b[..sep];
    let prefix_ok = (1..=16).contains(&prefix.len())
        && prefix[0].is_ascii_lowercase()
        && prefix
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest = &b[sep + 1..];
    let tail_ok = match rest.len() {
        32 => hex(rest, 32),
        58 => {
            hex(&rest[..32], 32)
                && rest[32] == b'_'
                && hex(&rest[33..41], 8)
                && rest[41] == b'_'
                && hex(&rest[42..], 16)
        }
        _ => false,
    };
    prefix_ok && tail_ok
}

impl PersistShape {
    fn is_scalar(&self) -> bool {
        matches!(
            self,
            Self::Bool | Self::Int { .. } | Self::Enum { .. } | Self::Id
        )
    }

    /// The schema rules of a shape: bounds, unique values and keys, `OneOf`
    /// of 2-8 scalar shapes, `List` of a scalar (`Id`, `Enum` or `OneOf`).
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Bool | Self::Id => Ok(()),
            Self::Int { min, max } => {
                let limit = -PERSIST_INT_LIMIT..=PERSIST_INT_LIMIT;
                if min > max || !limit.contains(min) || !limit.contains(max) {
                    return Err("PersistShape: Int needs min <= max, both within +-2^53");
                }
                Ok(())
            }
            Self::Enum { values } => {
                if values.is_empty() || values.len() > PERSIST_MAX_VALUES {
                    return Err("PersistShape: Enum needs 1-64 values");
                }
                if values.iter().any(|v| v.len() > PERSIST_MAX_VALUE_BYTES) {
                    return Err("PersistShape: an Enum value is longer than 64 bytes");
                }
                if values
                    .iter()
                    .enumerate()
                    .any(|(i, v)| values[..i].contains(v))
                {
                    return Err("PersistShape: an Enum value is listed twice");
                }
                Ok(())
            }
            Self::List { max_len, element } => {
                check_max_len(*max_len)?;
                if !matches!(**element, Self::Id | Self::Enum { .. } | Self::OneOf { .. }) {
                    return Err("PersistShape: a List element is Id, Enum or OneOf");
                }
                element.validate()
            }
            Self::Records { max_len, fields } => {
                check_max_len(*max_len)?;
                check_fields(fields)
            }
            Self::Record { fields } => check_fields(fields),
            Self::OneOf { shapes } => {
                if !(2..=PERSIST_ONE_OF_MAX).contains(&shapes.len()) {
                    return Err("PersistShape: OneOf needs 2-8 shapes");
                }
                if !shapes.iter().all(Self::is_scalar) {
                    return Err("PersistShape: OneOf holds scalar shapes only");
                }
                shapes.iter().try_for_each(Self::validate)
            }
        }
    }
}

fn check_max_len(max_len: u16) -> Result<(), &'static str> {
    if !(1..=PERSIST_MAX_LEN).contains(&max_len) {
        return Err("PersistShape: max_len must be 1-256");
    }
    Ok(())
}

fn check_fields(fields: &[PersistField]) -> Result<(), &'static str> {
    if fields.is_empty() || fields.len() > PERSIST_MAX_VALUES {
        return Err("PersistShape: a record needs 1-64 fields");
    }
    for (i, f) in fields.iter().enumerate() {
        if f.key.is_empty() || f.key.len() > PERSIST_MAX_VALUE_BYTES {
            return Err("PersistShape: a record key is empty or longer than 64 bytes");
        }
        if fields[..i].iter().any(|g| g.key == f.key) {
            return Err("PersistShape: a record key is listed twice");
        }
        if !(f.shape.is_scalar() || matches!(f.shape, PersistShape::OneOf { .. })) {
            return Err("PersistShape: a record field is Bool, Int, Enum, Id or OneOf");
        }
        f.shape.validate()?;
    }
    Ok(())
}

impl<C> Encode<C> for PersistShape {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use persist_shape as k;
        match self {
            Self::Bool => UnionWriter::new(e, k::Bool, 0)?.end(),
            Self::Int { min, max } => {
                let mut w = UnionWriter::new(e, k::Int, 2)?;
                w.field(k::Int::min, min, ctx)?
                    .field(k::Int::max, max, ctx)?;
                w.end()
            }
            Self::Enum { values } => {
                let mut w = UnionWriter::new(e, k::Enum, 1)?;
                w.field(k::Enum::values, values, ctx)?;
                w.end()
            }
            Self::Id => UnionWriter::new(e, k::Id, 0)?.end(),
            Self::List { max_len, element } => {
                let mut w = UnionWriter::new(e, k::List, 2)?;
                w.field(k::List::max_len, max_len, ctx)?.field(
                    k::List::element,
                    element.as_ref(),
                    ctx,
                )?;
                w.end()
            }
            Self::Records { max_len, fields } => {
                let mut w = UnionWriter::new(e, k::Records, 2)?;
                w.field(k::Records::max_len, max_len, ctx)?.field(
                    k::Records::fields,
                    fields,
                    ctx,
                )?;
                w.end()
            }
            Self::Record { fields } => {
                let mut w = UnionWriter::new(e, k::Record, 1)?;
                w.field(k::Record::fields, fields, ctx)?;
                w.end()
            }
            Self::OneOf { shapes } => {
                let mut w = UnionWriter::new(e, k::OneOf, 1)?;
                w.field(k::OneOf::shapes, shapes, ctx)?;
                w.end()
            }
        }
    }
}

impl<C> Encode<C> for PersistField {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(3)?;
        e.u8(0)?.str(&self.key)?;
        e.u8(1)?;
        self.shape.encode(e, ctx)?;
        e.u8(2)?.bool(self.optional)?;
        Ok(())
    }
}

/// A definite array of at most `max` items, each read by `item`.
fn read_array<'b, T>(
    d: &mut Decoder<'b>,
    max: usize,
    what: &str,
    mut item: impl FnMut(&mut Decoder<'b>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let n = d.array()?.ok_or_else(|| {
        DecodeError::message(format!("{what}: indefinite-length array forbidden"))
    })?;
    if n > max as u64 {
        return Err(DecodeError::message(format!(
            "{what}: more than {max} items"
        )));
    }
    let mut items = Vec::with_capacity(prealloc(n));
    for _ in 0..n {
        items.push(item(d)?);
    }
    Ok(items)
}

fn decode_shape(d: &mut Decoder<'_>, depth: usize) -> Result<PersistShape, DecodeError> {
    use persist_shape as k;
    if depth > PERSIST_MAX_DEPTH {
        return Err(DecodeError::message("PersistShape: nested too deep"));
    }
    let (mut r, disc) = UnionReader::begin(d, "PersistShape")?;
    let missing = |r: &UnionReader<'_, '_>, name: &str| r.invalid(format!("missing {name}"));
    let v = match disc {
        k::Bool => PersistShape::Bool,
        k::Int => PersistShape::Int {
            min: r.req(k::Int::min, "min", &mut ())?,
            max: r.req(k::Int::max, "max", &mut ())?,
        },
        k::Enum => PersistShape::Enum {
            values: r.req_list(k::Enum::values, PERSIST_MAX_VALUES, "values", &mut ())?,
        },
        k::Id => PersistShape::Id,
        k::List => {
            let max_len = r.req(k::List::max_len, "max_len", &mut ())?;
            let element = match r.raw(k::List::element)? {
                Some(d) => decode_shape(d, depth + 1)?,
                None => return Err(missing(&r, "element")),
            };
            PersistShape::List {
                max_len,
                element: Box::new(element),
            }
        }
        k::Records => {
            let max_len = r.req(k::Records::max_len, "max_len", &mut ())?;
            let fields = match r.raw(k::Records::fields)? {
                Some(d) => decode_fields(d, depth)?,
                None => return Err(missing(&r, "fields")),
            };
            PersistShape::Records { max_len, fields }
        }
        k::Record => match r.raw(k::Record::fields)? {
            Some(d) => PersistShape::Record {
                fields: decode_fields(d, depth)?,
            },
            None => return Err(missing(&r, "fields")),
        },
        k::OneOf => match r.raw(k::OneOf::shapes)? {
            Some(d) => PersistShape::OneOf {
                shapes: read_array(d, PERSIST_ONE_OF_MAX, "PersistShape.shapes", |d| {
                    decode_shape(d, depth + 1)
                })?,
            },
            None => return Err(missing(&r, "shapes")),
        },
        other => return Err(r.unknown_variant(other)),
    };
    r.end()?;
    Ok(v)
}

fn decode_fields(d: &mut Decoder<'_>, depth: usize) -> Result<Vec<PersistField>, DecodeError> {
    read_array(d, PERSIST_MAX_VALUES, "PersistShape.fields", |d| {
        if d.map()? != Some(3) || d.u8()? != 0 {
            return Err(DecodeError::message(
                "PersistField must be the map {0: key, 1: shape, 2: optional}",
            ));
        }
        let key = d.str()?.to_owned();
        if d.u8()? != 1 {
            return Err(DecodeError::message("PersistField: key 1 (shape) expected"));
        }
        let shape = decode_shape(d, depth + 1)?;
        if d.u8()? != 2 {
            return Err(DecodeError::message(
                "PersistField: key 2 (optional) expected",
            ));
        }
        let optional = d.bool()?;
        Ok(PersistField {
            key,
            shape,
            optional,
        })
    })
}

impl<'b, C> Decode<'b, C> for PersistShape {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, DecodeError> {
        decode_shape(d, 0)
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
    /// `correlation_id` of the `PanelOpen` this close abandons, sent with
    /// `panel_epoch = 0` while the browser does not know the epoch yet:
    /// Core closes the panel of this connection opened by that intent.
    #[n(4)]
    #[cbor(
        decode_with = "crate::protocol::wire_union::decode_present",
        nil = "crate::protocol::wire_union::absent"
    )]
    pub open_intent: Option<u64>,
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
            client: None,
            client_unavailable: None,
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
            open_intent: None,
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
            client: None,
            client_unavailable: None,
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
                persist_shapes: vec![PersistShape::Bool],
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
            persist_shapes: vec![PersistShape::Bool],
        };
        assert_eq!(ok.validate(), Ok(()));
        let bad = UiDecl {
            defaults: vec![StateEntry {
                path: ui_path(&["__draft", "x"]),
                value: Value::Null,
            }],
            persist: vec![],
            persist_shapes: vec![],
        };
        assert!(bad.validate().is_err());
        let unshaped = UiDecl {
            persist_shapes: vec![],
            ..ok
        };
        assert!(unshaped.validate().is_err());
    }

    /// The client module descriptor is read strictly (§5.2): an unknown or
    /// repeated key, keys out of order and an explicit null are refused,
    /// and so is a null for an optional key of the derived shell map.
    #[test]
    fn client_module_descriptor_decodes_strictly() {
        let info = |write: &dyn Fn(&mut Encoder<&mut Vec<u8>>)| {
            let mut b = Vec::new();
            write(&mut Encoder::new(&mut b));
            minicbor::decode::<ServerFnInfo>(&b)
        };
        let fields = |e: &mut Encoder<&mut Vec<u8>>| {
            e.u8(0).unwrap().str("list").unwrap();
            e.u8(1).unwrap().u8(1).unwrap();
            e.u8(2).unwrap().bool(false).unwrap();
            e.u8(3).unwrap().u32(16).unwrap();
            e.u8(4).unwrap().u32(16).unwrap();
        };
        assert!(info(&|e| {
            e.map(5).unwrap();
            fields(e);
        })
        .is_ok());
        assert!(info(&|e| {
            e.map(6).unwrap();
            fields(e);
            e.u8(5).unwrap().u8(0).unwrap();
        })
        .is_err());
        assert!(info(&|e| {
            e.map(6).unwrap();
            e.u8(0).unwrap().str("list").unwrap();
            e.u8(1).unwrap().u8(1).unwrap();
            e.u8(1).unwrap().u8(2).unwrap();
            e.u8(2).unwrap().bool(false).unwrap();
            e.u8(3).unwrap().u32(16).unwrap();
            e.u8(4).unwrap().u32(16).unwrap();
        })
        .is_err());
        assert!(info(&|e| {
            e.map(5).unwrap();
            e.u8(1).unwrap().u8(1).unwrap();
            e.u8(0).unwrap().str("list").unwrap();
            e.u8(2).unwrap().bool(false).unwrap();
            e.u8(3).unwrap().u32(16).unwrap();
            e.u8(4).unwrap().u32(16).unwrap();
        })
        .is_err());

        // `{..., 13: null}` and `{..., 14: null}`: optional shell keys holding null.
        let mut bytes = minicbor::to_vec(shell()).unwrap();
        bytes[0] += 1;
        bytes.extend_from_slice(&[0x0d, 0xf6]);
        assert!(minicbor::decode::<PanelShell>(&bytes).is_err());
        let n = bytes.len();
        bytes[n - 2] = 0x0e;
        assert!(minicbor::decode::<PanelShell>(&bytes).is_err());
    }

    /// The §3.1/§3.3 bounds hold at decode, so no host projects a module
    /// whose memory or per-function sizes no build could have produced.
    #[test]
    fn client_module_bounds_are_refused_at_decode() {
        let module = |max_memory_mb: u16, max_arg_bytes: u32, max_reply_bytes: u32| {
            let m = ClientModuleRef {
                sha256: Hash32::from_bytes([7; 32]),
                size: 1024,
                wire_rev: 3,
                generation: 1,
                local_caps: Vec::new(),
                max_memory_mb,
                server_fns: vec![ServerFnInfo {
                    name: "move_note".into(),
                    lane: ActionLane::Serial,
                    mutates: true,
                    max_arg_bytes,
                    max_reply_bytes,
                }],
                client_fns: Vec::new(),
            };
            minicbor::decode::<ClientModuleRef>(&minicbor::to_vec(&m).unwrap())
        };
        assert!(module(64, 512 * 1024, 64 * 1024).is_ok());
        assert!(module(0, 16, 16).is_err());
        assert!(module(65, 16, 16).is_err());
        assert!(module(16, 512 * 1024 + 1, 16).is_err());
        assert!(module(16, 16, 64 * 1024 + 1).is_err());
    }

    /// An absent `open_intent` is no key; `{4: null}` is refused, not read
    /// as an absent intent.
    #[test]
    fn panel_close_refuses_a_null_open_intent() {
        let close = PanelClose {
            addon_id: "notes".into(),
            panel_id: "main".into(),
            panel_epoch: 7,
            reason: CloseReason::UserNavigated,
            open_intent: Some(12),
        };
        let mut bytes = minicbor::to_vec(&close).unwrap();
        assert_eq!(bytes[bytes.len() - 2..], [0x04, 0x0c]);
        let n = bytes.len();
        bytes[n - 1] = 0xf6;
        assert!(minicbor::decode::<PanelClose>(&bytes).is_err());
    }

    /// `persist_shapes` is always on the wire (§4.6): an empty list is
    /// written as `2: []`, and a declaration without key 2 is refused.
    #[test]
    fn ui_decl_requires_persist_shapes() {
        let empty = UiDecl {
            defaults: Vec::new(),
            persist: Vec::new(),
            persist_shapes: Vec::new(),
        };
        let bytes = minicbor::to_vec(&empty).unwrap();
        assert_eq!(bytes, [0xa3, 0x00, 0x80, 0x01, 0x80, 0x02, 0x80]);
        assert!(minicbor::decode::<UiDecl>(&[0xa2, 0x00, 0x80, 0x01, 0x80]).is_err());
    }

    /// The shape schema: Notes' tab records validate and survive the strict
    /// decoder; nesting a non-scalar into a OneOf and a OneOf nested deeper
    /// than the grammar allows are refused.
    #[test]
    fn persist_shapes_validate_and_decode_strictly() {
        let tab_id = PersistShape::OneOf {
            shapes: vec![
                PersistShape::Id,
                PersistShape::Enum {
                    values: vec!["search".into(), "graph".into()],
                },
            ],
        };
        let tabs = PersistShape::Records {
            max_len: 16,
            fields: vec![
                PersistField {
                    key: "id".into(),
                    shape: tab_id.clone(),
                    optional: false,
                },
                PersistField {
                    key: "kind".into(),
                    shape: PersistShape::Enum {
                        values: vec!["note".into(), "draft".into()],
                    },
                    optional: true,
                },
            ],
        };
        assert_eq!(tabs.validate(), Ok(()));
        rt_shape(&tabs);
        let nested = PersistShape::OneOf {
            shapes: vec![PersistShape::Bool, tab_id.clone()],
        };
        assert!(nested.validate().is_err());
        let too_deep = PersistShape::List {
            max_len: 4,
            element: Box::new(PersistShape::OneOf {
                shapes: vec![PersistShape::Id, nested],
            }),
        };
        let bytes = minicbor::to_vec(&too_deep).unwrap();
        assert!(minicbor::decode::<PersistShape>(&bytes).is_err());
        assert!(is_persist_id("note_0123456789abcdef0123456789abcdef"));
        assert!(is_persist_id(
            "note_0123456789abcdef0123456789abcdef_01234567_0123456789abcdef"
        ));
        assert!(!is_persist_id("Note_0123456789abcdef0123456789abcdef"));
        assert!(!is_persist_id("my note title"));
    }

    fn rt_shape(shape: &PersistShape) {
        let bytes = minicbor::to_vec(shape).unwrap();
        let back: PersistShape = minicbor::decode(&bytes).unwrap();
        assert_eq!(&back, shape);
        assert_eq!(minicbor::to_vec(&back).unwrap(), bytes);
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
            origin: None,
            collection_id: "rows".into(),
            seq: 17,
        }]));
        // deep_link is None, so 7 keys without cursors and 8 with them.
        let without = minicbor::to_vec(open_ctx(vec![])).unwrap();
        assert_eq!(without[0], 0xa7);
        let with = minicbor::to_vec(open_ctx(vec![CollectionCursor {
            origin: None,
            collection_id: "rows".into(),
            seq: 17,
        }]))
        .unwrap();
        assert_eq!(with[0], 0xa8);
        assert_eq!(&with[1..without.len()], &without[1..]);
    }
}
