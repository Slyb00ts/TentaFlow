// =============================================================================
// File: protocol/ui/bind.rs - StatePath, PathSegment, BindRef, BindSpec
// Purpose: reactive state path + binding declarations from catalog §1.4 and
// protocol §6.4. Decoders reject paths > 32 segments (§6 ServerLimits) and
// foreign per-variant fields in tagged unions. Also the reserved root keys of
// a panel's state namespace (§8.3), the i18n reference grammar (§10.5) and
// the collection references (`collection_count`, `collection_field`, §6.9)
// the value switch `match` and the map builder `record` (§10.5).
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::ui::collection::{
    is_valid_collection_id, is_valid_item_field, validate_conditions,
};
use crate::protocol::ui::inline::{
    I18nArg, MatchCase, QueryCondition, RecordField, QUERY_MAX_CONDITIONS,
};
use crate::protocol::value::Value;
use crate::protocol::wire_union::{count, prealloc, UnionReader, UnionWriter};

/// Maximum number of segments per StatePath (matches ServerLimits.max_state_path_segments).
pub const MAX_STATE_PATH_SEGMENTS: usize = 32;

/// Root keys of a panel's state namespace that carry a platform meaning
/// (§8.3). Only the FIRST segment of a path is compared, byte-exact, so
/// `"__ui.x"` or a nested `"__ui"` key are ordinary addon keys.
pub mod roots {
    /// Read-only facts about the client (viewport, locale, theme).
    pub const SYSTEM: &str = "__system";
    /// Read-only facts about the signed-in user.
    pub const USER: &str = "__user";
    /// Local scratch (form drafts), written by local actions and the addon.
    pub const DRAFT: &str = "__draft";
    /// Optimistic predictions waiting for the backend.
    pub const OPTIMISTIC: &str = "__optimistic";
    /// Server truth, written only by the addon's StatePatch.
    pub const COMMITTED: &str = "__committed";
    /// Client-owned view state (open tab, split size, expanded nodes). Only
    /// the browser writes it; the addon gives defaults in `PanelShell.ui` and
    /// reads it only through `Handler.include_state`.
    pub const UI: &str = "__ui";
    /// Not a state root: a path starting with it is relative to the item a
    /// template is instantiated for (List rows, Table expanded rows, tab
    /// content). Valid only inside a template; never written.
    pub const ITEM: &str = "__item";
}

/// Roots a local action (SetState, DeleteState, Toggle, Increment) may write.
/// Everything else - addon domain keys and `__committed` included - changes
/// only through the addon's StatePatch (§10.3.1).
pub const LOCAL_WRITABLE_ROOTS: &[&str] = &[roots::DRAFT, roots::OPTIMISTIC, roots::UI];

/// Maximum length of an i18n key, in bytes.
pub const I18N_KEY_MAX_LEN: usize = 128;
/// Maximum number of named arguments of one i18n reference.
pub const I18N_MAX_ARGS: usize = 8;
/// Maximum length of an i18n argument name, in bytes.
pub const I18N_ARG_NAME_MAX_LEN: usize = 32;
/// Maximum number of cases of one `BindRef::Match`.
pub const MATCH_MAX_CASES: usize = 16;
/// Maximum number of fields of one `BindRef::Record`.
pub const RECORD_MAX_FIELDS: usize = 16;
/// Maximum nesting of `BindRef::Match` references (a match inside a case
/// or `otherwise` of another one counts one level more).
pub const MATCH_MAX_DEPTH: usize = 3;

/// An i18n key is a dotted identifier (`notes.list.empty`): ASCII letters,
/// digits, `_`, `-` and `.`, 1..=128 bytes. Keeping it ASCII lets every
/// table lookup be a byte compare on any client.
pub fn is_valid_i18n_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= I18N_KEY_MAX_LEN
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// An argument name is what a `{name}` / `{name|...}` placeholder of the
/// translated text refers to: `[a-z0-9_]`, 1..=32 bytes.
pub fn is_valid_i18n_arg_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= I18N_ARG_NAME_MAX_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// One segment of a StatePath: either a map key or an array index. On the
/// wire a key is a bare tstr and an index a bare uint - the CBOR type is the
/// discriminant, so a segment has no union map and no wire numbers.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathSegment {
    Key(String),
    Index(u32),
}

impl<C> Encode<C> for PathSegment {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        match self {
            Self::Key(s) => e.str(s)?,
            Self::Index(i) => e.u32(*i)?,
        };
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for PathSegment {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, DecodeError> {
        use minicbor::data::Type;
        match d.datatype()? {
            Type::String => Ok(Self::Key(d.str()?.to_string())),
            Type::U8 | Type::U16 | Type::U32 => Ok(Self::Index(d.u32()?)),
            _ => Err(DecodeError::message(
                "PathSegment must be a text key or an unsigned index",
            )),
        }
    }
}

/// Strongly-typed dotted/indexed state path. Max 32 segments enforced on decode.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct StatePath {
    pub segments: Vec<PathSegment>,
}

impl StatePath {
    pub fn new(segments: Vec<PathSegment>) -> Self {
        Self { segments }
    }

    pub fn len(&self) -> usize {
        self.segments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// The first segment when it is a map key - the only segment §8.3 rules
    /// look at. `None` for an empty path or an index root (never valid).
    pub fn root_key(&self) -> Option<&str> {
        match self.segments.first() {
            Some(PathSegment::Key(k)) => Some(k.as_str()),
            _ => None,
        }
    }

    /// True when the path is relative to a template's item (`["__item", ...]`).
    pub fn is_item_relative(&self) -> bool {
        self.root_key() == Some(roots::ITEM)
    }

    /// True when a local action may write this path (root in
    /// [`LOCAL_WRITABLE_ROOTS`]).
    pub fn is_locally_writable(&self) -> bool {
        self.root_key()
            .is_some_and(|root| LOCAL_WRITABLE_ROOTS.contains(&root))
    }
}

impl<C> Encode<C> for StatePath {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.array(self.segments.len() as u64)?;
        for seg in &self.segments {
            seg.encode(e, ctx)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for StatePath {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let n = d
            .array()?
            .ok_or_else(|| minicbor::decode::Error::message("indefinite-length array forbidden"))?;
        if n > MAX_STATE_PATH_SEGMENTS as u64 {
            return Err(minicbor::decode::Error::message(
                "StatePath exceeds MAX_STATE_PATH_SEGMENTS (32)",
            ));
        }
        let mut segments = Vec::with_capacity(prealloc(n));
        for _ in 0..n {
            segments.push(PathSegment::decode(d, ctx)?);
        }
        Ok(StatePath { segments })
    }
}

/// Reference to a literal value, a state path, a translated text or a value
/// computed from a collection of the panel.
#[derive(Debug, Clone, PartialEq)]
pub enum BindRef {
    Literal(Value),
    Bound(StatePath),
    /// Text looked up by `key` in the panel's i18n table (`PanelShell.i18n`,
    /// filled by Core for the client's locale). `args` fill the `{name}` and
    /// `{name|one|few|many}` placeholders; an argument is a literal, a bound
    /// value or a collection reference, never another i18n reference, so
    /// resolution is one level.
    I18n {
        key: String,
        args: Vec<I18nArg>,
    },
    /// Number of items of `collection_id` matching every condition (same
    /// rules as `CollectionQuery.conditions`: a bound value that is absent or
    /// null switches its condition off). Null while the collection is loading,
    /// so a counter never shows a partial number.
    CollectionCount {
        collection_id: String,
        conditions: Vec<QueryCondition>,
    },
    /// Top-level `field` of the item of `collection_id` whose `id` is the
    /// value at `id_path` (an `__ui` path, or `__item` inside a template).
    /// Null when the id is absent or no such item is held.
    CollectionField {
        collection_id: String,
        id_path: StatePath,
        field: String,
    },
    /// Resolves to the `then` of the first case whose `when` equals the value
    /// of `on`, otherwise to `otherwise`; an absent value equals a null
    /// `when`. `on` is a literal, bound or collection reference; a case or
    /// `otherwise` may be any reference, another match included (at most
    /// [`MATCH_MAX_DEPTH`] levels). Lets one template show a different text
    /// per kind of row, e.g. a tab's label by its `kind`.
    Match {
        on: Box<BindRef>,
        cases: Vec<MatchCase>,
        otherwise: Box<BindRef>,
    },
    /// A map built from references: `{name: value, ...}` with each value a
    /// literal or a bound path (absent = null). 1..=16 fields, names unique
    /// and [a-z0-9_]{1,32}. Lets a list operation add an element assembled
    /// from a bound id and fixed fields, e.g. a tab `{id, kind: "note"}`.
    Record {
        fields: Vec<RecordField>,
    },
}

wire_union_meta! {
    BindRef => bind_ref {
        Literal = 0 => "literal" { value = 1: "Value" },
        Bound = 1 => "bound" { path = 1: "StatePath" },
        I18n = 2 => "i18n" {
            key = 1: "tstr",
            args = 2: "Option<Array<Inline<I18nArg>>>" => "[]",
        },
        CollectionCount = 3 => "collection_count" {
            collection_id = 1: "tstr",
            conditions = 2: "Option<Array<Inline<QueryCondition>>>" => "[]",
        },
        CollectionField = 4 => "collection_field" {
            collection_id = 1: "tstr",
            id_path = 2: "StatePath",
            field = 3: "tstr",
        },
        Match = 5 => "match" {
            on = 1: "BindRef",
            cases = 2: "Array<Inline<MatchCase>>",
            otherwise = 3: "BindRef",
        },
        Record = 6 => "record" { fields = 1: "Array<Inline<RecordField>>" },
    }
}

impl<C> Encode<C> for BindRef {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use bind_ref as k;
        match self {
            Self::Literal(v) => {
                let mut w = UnionWriter::new(e, k::Literal, 1)?;
                w.field(k::Literal::value, v, ctx)?;
                w.end()
            }
            Self::Bound(path) => {
                let mut w = UnionWriter::new(e, k::Bound, 1)?;
                w.field(k::Bound::path, path, ctx)?;
                w.end()
            }
            // Empty `args` / `conditions` are omitted.
            Self::I18n { key, args } => {
                let mut w = UnionWriter::new(e, k::I18n, count(1, &[!args.is_empty()]))?;
                w.field(k::I18n::key, key, ctx)?;
                if !args.is_empty() {
                    w.field(k::I18n::args, args, ctx)?;
                }
                w.end()
            }
            Self::CollectionCount {
                collection_id,
                conditions,
            } => {
                let n = count(1, &[!conditions.is_empty()]);
                let mut w = UnionWriter::new(e, k::CollectionCount, n)?;
                w.field(k::CollectionCount::collection_id, collection_id, ctx)?;
                if !conditions.is_empty() {
                    w.field(k::CollectionCount::conditions, conditions, ctx)?;
                }
                w.end()
            }
            Self::CollectionField {
                collection_id,
                id_path,
                field,
            } => {
                let mut w = UnionWriter::new(e, k::CollectionField, 3)?;
                w.field(k::CollectionField::collection_id, collection_id, ctx)?
                    .field(k::CollectionField::id_path, id_path, ctx)?
                    .field(k::CollectionField::field, field, ctx)?;
                w.end()
            }
            Self::Match {
                on,
                cases,
                otherwise,
            } => {
                let mut w = UnionWriter::new(e, k::Match, 3)?;
                w.field(k::Match::on, on, ctx)?
                    .field(k::Match::cases, cases, ctx)?
                    .field(k::Match::otherwise, otherwise, ctx)?;
                w.end()
            }
            Self::Record { fields } => {
                let mut w = UnionWriter::new(e, k::Record, 1)?;
                w.field(k::Record::fields, fields, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for BindRef {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use bind_ref as k;
        let (mut r, disc) = UnionReader::begin(d, "BindRef")?;
        let v = match disc {
            k::Literal => Self::Literal(r.value(k::Literal::value, "value")?),
            k::Bound => Self::Bound(r.req(k::Bound::path, "path", ctx)?),
            k::I18n => {
                let key: String = r.req(k::I18n::key, "key", ctx)?;
                let args = r.list_or_empty(k::I18n::args, I18N_MAX_ARGS, "args", ctx)?;
                validate_i18n_ref(&key, &args).map_err(|m| r.invalid(m))?;
                Self::I18n { key, args }
            }
            k::CollectionCount => Self::CollectionCount {
                collection_id: r.req(k::CollectionCount::collection_id, "collection_id", ctx)?,
                conditions: r.list_or_empty(
                    k::CollectionCount::conditions,
                    QUERY_MAX_CONDITIONS,
                    "conditions",
                    ctx,
                )?,
            },
            k::CollectionField => Self::CollectionField {
                collection_id: r.req(k::CollectionField::collection_id, "collection_id", ctx)?,
                id_path: r.req(k::CollectionField::id_path, "id_path", ctx)?,
                field: r.req(k::CollectionField::field, "field", ctx)?,
            },
            k::Match => Self::Match {
                on: r.req(k::Match::on, "on", ctx)?,
                cases: r.req_list(k::Match::cases, MATCH_MAX_CASES, "cases", ctx)?,
                otherwise: r.req(k::Match::otherwise, "otherwise", ctx)?,
            },
            k::Record => Self::Record {
                fields: r.req_list(k::Record::fields, RECORD_MAX_FIELDS, "fields", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        match &v {
            Self::CollectionCount { .. } | Self::CollectionField { .. } => {
                v.validate_collection_ref()
            }
            Self::Match { .. } => v.validate_match(),
            Self::Record { .. } => v.validate_record(),
            _ => Ok(()),
        }
        .map_err(DecodeError::message)?;
        Ok(v)
    }
}

impl BindRef {
    /// Collection a `collection_count` / `collection_field` reference reads.
    pub fn collection_id(&self) -> Option<&str> {
        match self {
            BindRef::CollectionCount { collection_id, .. }
            | BindRef::CollectionField { collection_id, .. } => Some(collection_id),
            BindRef::Literal(_)
            | BindRef::Bound(_)
            | BindRef::I18n { .. }
            | BindRef::Match { .. }
            | BindRef::Record { .. } => None,
        }
    }

    /// Shape rules of a `record` reference (no-op for other kinds): 1..=16
    /// fields with unique [a-z0-9_]{1,32} names not starting with `__`, each
    /// value a literal or a bound path. A built map is a plain JS object in
    /// the browser, so a name like `__proto__` would reach its prototype; the
    /// `__` prefix also stays reserved like the `__ui` / `__item` roots.
    pub fn validate_record(&self) -> Result<(), &'static str> {
        let BindRef::Record { fields } = self else {
            return Ok(());
        };
        if fields.is_empty() || fields.len() > RECORD_MAX_FIELDS {
            return Err("BindRef.record needs 1..=16 fields");
        }
        for (i, f) in fields.iter().enumerate() {
            if !is_valid_i18n_arg_name(&f.name) {
                return Err("BindRef.record field name must be 1..=32 bytes of [a-z0-9_]");
            }
            if f.name.starts_with("__") {
                return Err("BindRef.record field name must not start with __");
            }
            if !matches!(f.value, BindRef::Literal(_) | BindRef::Bound(_)) {
                return Err("BindRef.record field value must be a literal or a bound path");
            }
            if fields[..i].iter().any(|prev| prev.name == f.name) {
                return Err("BindRef.record field names must be unique");
            }
        }
        Ok(())
    }

    /// Shape rules of a `match` reference (no-op for other kinds): 1..=16
    /// cases with distinct null / bool / integer / text `when` values, an
    /// `on` that is a literal, bound or collection reference, and at most
    /// [`MATCH_MAX_DEPTH`] nested matches. The decoder checks every nested
    /// match on its own, so this checks this level and the depth below it.
    pub fn validate_match(&self) -> Result<(), &'static str> {
        let BindRef::Match { on, cases, .. } = self else {
            return Ok(());
        };
        if cases.is_empty() || cases.len() > MATCH_MAX_CASES {
            return Err("BindRef.match needs 1..=16 cases");
        }
        if matches!(**on, BindRef::I18n { .. } | BindRef::Match { .. }) {
            return Err("BindRef.match: on must be a literal, bound or collection reference");
        }
        for (i, c) in cases.iter().enumerate() {
            if !matches!(
                c.when,
                Value::Null | Value::Bool(_) | Value::U64(_) | Value::I64(_) | Value::Text(_)
            ) {
                return Err("BindRef.match: when must be null, bool, integer or text");
            }
            if cases[..i].iter().any(|prev| prev.when == c.when) {
                return Err("BindRef.match: when values must be unique");
            }
        }
        if self.match_depth() > MATCH_MAX_DEPTH {
            return Err("BindRef.match nests deeper than MATCH_MAX_DEPTH (3)");
        }
        Ok(())
    }

    // Levels of `match` from this reference down (0 for any other kind).
    fn match_depth(&self) -> usize {
        match self {
            BindRef::Match {
                cases, otherwise, ..
            } => {
                1 + cases
                    .iter()
                    .map(|c| c.then.match_depth())
                    .chain(std::iter::once(otherwise.match_depth()))
                    .max()
                    .unwrap_or(0)
            }
            _ => 0,
        }
    }

    /// Shape rules of a collection reference (no-op for other kinds): a
    /// valid collection id, conditions per
    /// [`crate::protocol::ui::collection::validate_conditions`], a non-empty
    /// `id_path` and a valid `field`. Whether the collection is declared is
    /// `validate_shell`'s.
    pub fn validate_collection_ref(&self) -> Result<(), &'static str> {
        match self {
            BindRef::CollectionCount {
                collection_id,
                conditions,
            } => {
                if !is_valid_collection_id(collection_id) {
                    return Err(
                        "BindRef.collection_count: collection_id must match [a-z0-9_-]{1,64}",
                    );
                }
                validate_conditions(conditions)
            }
            BindRef::CollectionField {
                collection_id,
                id_path,
                field,
            } => {
                if !is_valid_collection_id(collection_id) {
                    return Err(
                        "BindRef.collection_field: collection_id must match [a-z0-9_-]{1,64}",
                    );
                }
                if id_path.root_key().is_none() {
                    return Err("BindRef.collection_field: id_path must start with a key");
                }
                if !is_valid_item_field(field) {
                    return Err("BindRef.collection_field: field must be 1..=64 bytes");
                }
                Ok(())
            }
            BindRef::Literal(_)
            | BindRef::Bound(_)
            | BindRef::I18n { .. }
            | BindRef::Match { .. }
            | BindRef::Record { .. } => Ok(()),
        }
    }
}

/// Checks the i18n reference grammar shared by encoder users and decoders:
/// key and argument names well-formed, argument names unique, at most
/// [`I18N_MAX_ARGS`] arguments, no argument that is itself an i18n reference.
pub fn validate_i18n_ref(key: &str, args: &[I18nArg]) -> Result<(), &'static str> {
    if !is_valid_i18n_key(key) {
        return Err("BindRef.i18n key must be 1..=128 bytes of [A-Za-z0-9_.-]");
    }
    if args.len() > I18N_MAX_ARGS {
        return Err("BindRef.i18n carries more than I18N_MAX_ARGS (8) args");
    }
    for (i, arg) in args.iter().enumerate() {
        if !is_valid_i18n_arg_name(&arg.name) {
            return Err("BindRef.i18n argument name must be 1..=32 bytes of [a-z0-9_]");
        }
        if matches!(
            arg.value,
            BindRef::I18n { .. } | BindRef::Match { .. } | BindRef::Record { .. }
        ) {
            return Err("BindRef.i18n argument must not be an i18n, match or record reference");
        }
        if args[..i].iter().any(|prev| prev.name == arg.name) {
            return Err("BindRef.i18n argument names must be unique");
        }
    }
    Ok(())
}

/// Declarative reactive binding attached to a component (§1.4).
#[derive(Debug, Clone, PartialEq)]
pub enum BindSpec {
    /// Bind text content of the element to a state path; optional format applied.
    Text {
        path: StatePath,
        format: Option<super::value_format::ValueFormat>,
    },
    /// Bind an HTML attribute to a state path.
    Attr { name: String, path: StatePath },
    /// Toggle a CSS class based on a boolean state path.
    ClassToggle {
        class_name: String,
        path: StatePath,
        negate: bool,
    },
    /// Show/hide the element based on a truthy state path.
    Show { path: StatePath, negate: bool },
    /// Render a list by iterating a state array, instantiating a fragment template.
    List {
        path: StatePath,
        item_template_id: String,
        key_field: Option<String>,
    },
    /// Two-way binding (form fields only). Renderer writes input back into state.
    TwoWay { path: StatePath },
}

wire_union_meta! {
    BindSpec => bind_spec {
        Text = 0 => "text" {
            path = 1: "StatePath",
            format = 2: "Option<Inline<ValueFormat>>",
        },
        Attr = 1 => "attr" { name = 1: "tstr", path = 2: "StatePath" },
        ClassToggle = 2 => "class_toggle" {
            class_name = 1: "tstr",
            path = 2: "StatePath",
            negate = 3: "bool",
        },
        Show = 3 => "show" { path = 1: "StatePath", negate = 2: "bool" },
        List = 4 => "list" {
            path = 1: "StatePath",
            item_template_id = 2: "tstr",
            key_field = 3: "Option<tstr>",
        },
        TwoWay = 5 => "two_way" { path = 1: "StatePath" },
    }
}

impl<C> Encode<C> for BindSpec {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use bind_spec as k;
        match self {
            Self::Text { path, format } => {
                let mut w = UnionWriter::new(e, k::Text, count(1, &[format.is_some()]))?;
                w.field(k::Text::path, path, ctx)?
                    .opt(k::Text::format, format, ctx)?;
                w.end()
            }
            Self::Attr { name, path } => {
                let mut w = UnionWriter::new(e, k::Attr, 2)?;
                w.field(k::Attr::name, name, ctx)?
                    .field(k::Attr::path, path, ctx)?;
                w.end()
            }
            Self::ClassToggle {
                class_name,
                path,
                negate,
            } => {
                let mut w = UnionWriter::new(e, k::ClassToggle, 3)?;
                w.field(k::ClassToggle::class_name, class_name, ctx)?
                    .field(k::ClassToggle::path, path, ctx)?
                    .field(k::ClassToggle::negate, negate, ctx)?;
                w.end()
            }
            Self::Show { path, negate } => {
                let mut w = UnionWriter::new(e, k::Show, 2)?;
                w.field(k::Show::path, path, ctx)?
                    .field(k::Show::negate, negate, ctx)?;
                w.end()
            }
            Self::List {
                path,
                item_template_id,
                key_field,
            } => {
                let mut w = UnionWriter::new(e, k::List, count(2, &[key_field.is_some()]))?;
                w.field(k::List::path, path, ctx)?
                    .field(k::List::item_template_id, item_template_id, ctx)?
                    .opt(k::List::key_field, key_field, ctx)?;
                w.end()
            }
            Self::TwoWay { path } => {
                let mut w = UnionWriter::new(e, k::TwoWay, 1)?;
                w.field(k::TwoWay::path, path, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for BindSpec {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use bind_spec as k;
        let (mut r, disc) = UnionReader::begin(d, "BindSpec")?;
        let v = match disc {
            k::Text => Self::Text {
                path: r.req(k::Text::path, "path", ctx)?,
                format: r.opt(k::Text::format, ctx)?,
            },
            k::Attr => Self::Attr {
                name: r.req(k::Attr::name, "name", ctx)?,
                path: r.req(k::Attr::path, "path", ctx)?,
            },
            k::ClassToggle => Self::ClassToggle {
                class_name: r.req(k::ClassToggle::class_name, "class_name", ctx)?,
                path: r.req(k::ClassToggle::path, "path", ctx)?,
                negate: r.req(k::ClassToggle::negate, "negate", ctx)?,
            },
            k::Show => Self::Show {
                path: r.req(k::Show::path, "path", ctx)?,
                negate: r.req(k::Show::negate, "negate", ctx)?,
            },
            k::List => Self::List {
                path: r.req(k::List::path, "path", ctx)?,
                item_template_id: r.req(k::List::item_template_id, "item_template_id", ctx)?,
                key_field: r.opt(k::List::key_field, ctx)?,
            },
            k::TwoWay => Self::TwoWay {
                path: r.req(k::TwoWay::path, "path", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::value::Value;

    fn rt<T>(v: T) -> T
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + core::fmt::Debug,
    {
        let mut buf1 = Vec::new();
        minicbor::encode(&v, &mut buf1).unwrap();
        let d: T = minicbor::decode(&buf1).unwrap();
        assert_eq!(d, v);
        let mut buf2 = Vec::new();
        minicbor::encode(&d, &mut buf2).unwrap();
        assert_eq!(buf1, buf2);
        v
    }

    #[test]
    fn state_path_roundtrip() {
        rt(StatePath::new(vec![
            PathSegment::Key("cameras".into()),
            PathSegment::Index(5),
            PathSegment::Key("status".into()),
        ]));
    }

    #[test]
    fn state_path_too_long_rejected() {
        let segs = (0..33).map(PathSegment::Index).collect::<Vec<_>>();
        let path = StatePath::new(segs);
        let mut buf = Vec::new();
        minicbor::encode(&path, &mut buf).unwrap();
        let res: Result<StatePath, _> = minicbor::decode(&buf);
        assert!(res.is_err());
    }

    #[test]
    fn bind_ref_roundtrip_both_variants() {
        rt(BindRef::Literal(Value::U64(42)));
        rt(BindRef::Bound(StatePath::new(vec![PathSegment::Key(
            "a".into(),
        )])));
    }

    fn i18n(key: &str, args: Vec<I18nArg>) -> BindRef {
        BindRef::I18n {
            key: key.into(),
            args,
        }
    }

    /// `{0: i18n, 1: "a"}`; empty args have no key.
    #[test]
    fn bind_ref_i18n_golden_bytes() {
        let bytes = minicbor::to_vec(i18n("a", vec![])).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a20002016161");
        let with_arg = minicbor::to_vec(i18n(
            "a",
            vec![I18nArg {
                name: "n".into(),
                value: BindRef::Literal(Value::U64(1)),
            }],
        ))
        .unwrap();
        let hex: String = with_arg.iter().map(|b| format!("{b:02x}")).collect();
        // {0: i18n, 1: "a", 2: [{0: "n", 1: {0: literal, 1: 1}}]}
        assert_eq!(hex, "a300020161610281a200616e01a200000101");
    }

    #[test]
    fn bind_ref_i18n_rejects_bad_key_nested_ref_and_duplicate_args() {
        let encode_raw = |v: &BindRef| minicbor::to_vec(v).unwrap();
        for bad in [
            i18n("", vec![]),
            i18n("bad key", vec![]),
            i18n(
                "k",
                vec![I18nArg {
                    name: "x".into(),
                    value: i18n("inner", vec![]),
                }],
            ),
            i18n(
                "k",
                vec![
                    I18nArg {
                        name: "x".into(),
                        value: BindRef::Literal(Value::U64(1)),
                    },
                    I18nArg {
                        name: "x".into(),
                        value: BindRef::Literal(Value::U64(2)),
                    },
                ],
            ),
            i18n(
                "k",
                vec![I18nArg {
                    name: "Upper".into(),
                    value: BindRef::Literal(Value::U64(1)),
                }],
            ),
        ] {
            assert!(
                minicbor::decode::<BindRef>(&encode_raw(&bad)).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn root_helpers_compare_first_segment_only() {
        let ui = StatePath::new(vec![PathSegment::Key("__ui".into())]);
        assert!(ui.is_locally_writable());
        let nested = StatePath::new(vec![
            PathSegment::Key("x".into()),
            PathSegment::Key("__ui".into()),
        ]);
        assert!(!nested.is_locally_writable());
        let dotted = StatePath::new(vec![PathSegment::Key("__ui.tab".into())]);
        assert!(!dotted.is_locally_writable());
        let committed = StatePath::new(vec![PathSegment::Key("__committed".into())]);
        assert!(!committed.is_locally_writable());
        let item = StatePath::new(vec![
            PathSegment::Key("__item".into()),
            PathSegment::Key("title".into()),
        ]);
        assert!(item.is_item_relative());
        assert!(!item.is_locally_writable());
        assert_eq!(StatePath::new(vec![PathSegment::Index(0)]).root_key(), None);
    }

    #[test]
    fn bind_spec_text_with_format_roundtrip() {
        use crate::protocol::ui::value_format::ValueFormat;
        rt(BindSpec::Text {
            path: StatePath::new(vec![PathSegment::Key("v".into())]),
            format: Some(ValueFormat::Percent { decimals: 1 }),
        });
    }

    #[test]
    fn bind_spec_show_negate() {
        rt(BindSpec::Show {
            path: StatePath::new(vec![PathSegment::Key("expanded".into())]),
            negate: true,
        });
    }

    #[test]
    fn bind_spec_list_with_key_field() {
        rt(BindSpec::List {
            path: StatePath::new(vec![PathSegment::Key("rows".into())]),
            item_template_id: "row_tpl".into(),
            key_field: Some("id".into()),
        });
    }

    fn ui(key: &str) -> StatePath {
        StatePath::new(vec![
            PathSegment::Key("__ui".into()),
            PathSegment::Key(key.into()),
        ])
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn collection_count_roundtrip_and_bytes() {
        use crate::protocol::ui::tokens::QueryOp;
        let all = BindRef::CollectionCount {
            collection_id: "n".into(),
            conditions: vec![],
        };
        rt(all.clone());
        // {0: collection_count, 1: "n"}; empty conditions have no key.
        assert_eq!(hex(&minicbor::to_vec(&all).unwrap()), "a2000301616e");
        let trash = BindRef::CollectionCount {
            collection_id: "notes".into(),
            conditions: vec![QueryCondition {
                field: "folder_id".into(),
                op: QueryOp::Eq,
                value: BindRef::Bound(ui("folder")),
            }],
        };
        rt(trash.clone());
        assert_eq!(trash.collection_id(), Some("notes"));
    }

    #[test]
    fn collection_field_roundtrip_and_bytes() {
        let title = BindRef::CollectionField {
            collection_id: "n".into(),
            id_path: ui("t"),
            field: "f".into(),
        };
        rt(title.clone());
        // {0: collection_field, 1: "n", 2: [__ui, t], 3: "f"}
        assert_eq!(
            hex(&minicbor::to_vec(&title).unwrap()),
            "a4000401616e0282645f5f75696174036166"
        );
        let item = BindRef::CollectionField {
            collection_id: "notes".into(),
            id_path: StatePath::new(vec![
                PathSegment::Key("__item".into()),
                PathSegment::Key("id".into()),
            ]),
            field: "title".into(),
        };
        rt(item);
    }

    #[test]
    fn collection_refs_reject_bad_shapes() {
        use crate::protocol::ui::tokens::QueryOp;
        let cond = |value| QueryCondition {
            field: "f".into(),
            op: QueryOp::Eq,
            value,
        };
        for bad in [
            BindRef::CollectionCount {
                collection_id: "Bad".into(),
                conditions: vec![],
            },
            BindRef::CollectionCount {
                collection_id: "n".into(),
                conditions: vec![cond(BindRef::CollectionCount {
                    collection_id: "n".into(),
                    conditions: vec![],
                })],
            },
            BindRef::CollectionCount {
                collection_id: "n".into(),
                conditions: vec![cond(BindRef::I18n {
                    key: "k".into(),
                    args: vec![],
                })],
            },
            BindRef::CollectionField {
                collection_id: "n".into(),
                id_path: StatePath::default(),
                field: "title".into(),
            },
            BindRef::CollectionField {
                collection_id: "n".into(),
                id_path: ui("t"),
                field: String::new(),
            },
        ] {
            assert!(bad.validate_collection_ref().is_err(), "{bad:?}");
            let bytes = minicbor::to_vec(&bad).unwrap();
            assert!(minicbor::decode::<BindRef>(&bytes).is_err(), "{bad:?}");
        }
    }

    fn item_path(key: &str) -> StatePath {
        StatePath::new(vec![
            PathSegment::Key("__item".into()),
            PathSegment::Key(key.into()),
        ])
    }

    fn case(when: Value, then: BindRef) -> MatchCase {
        MatchCase { when, then }
    }

    fn text(t: &str) -> BindRef {
        BindRef::Literal(Value::Text(t.into()))
    }

    #[test]
    fn match_roundtrip_and_bytes() {
        let m = BindRef::Match {
            on: Box::new(BindRef::Bound(ui("k"))),
            cases: vec![case(Value::Text("a".into()), text("A"))],
            otherwise: Box::new(text("B")),
        };
        rt(m.clone());
        // {0: match, 1: bound [__ui, k], 2: [{0: "a", 1: literal "A"}],
        //  3: literal "B"}
        assert_eq!(
            hex(&minicbor::to_vec(&m).unwrap()),
            "a4000501a200010182645f5f7569616b0281a200616101a2000001614103a20000016142"
        );
        // Nested matches up to the depth cap, with a collection `on`.
        let nested = BindRef::Match {
            on: Box::new(BindRef::Bound(item_path("kind"))),
            cases: vec![
                case(Value::Text("search".into()), text("Search")),
                case(Value::Null, text("?")),
            ],
            otherwise: Box::new(BindRef::Match {
                on: Box::new(BindRef::CollectionField {
                    collection_id: "notes".into(),
                    id_path: item_path("id"),
                    field: "id".into(),
                }),
                cases: vec![case(
                    Value::Null,
                    BindRef::I18n {
                        key: "notes.draft".into(),
                        args: vec![],
                    },
                )],
                otherwise: Box::new(BindRef::CollectionField {
                    collection_id: "notes".into(),
                    id_path: item_path("id"),
                    field: "title".into(),
                }),
            }),
        };
        rt(nested.clone());
        assert!(nested.validate_match().is_ok());
    }

    #[test]
    fn match_rejects_bad_shapes() {
        let deep = |depth: usize| {
            let mut b = text("x");
            for _ in 0..depth {
                b = BindRef::Match {
                    on: Box::new(BindRef::Bound(ui("k"))),
                    cases: vec![case(Value::Bool(true), text("y"))],
                    otherwise: Box::new(b),
                };
            }
            b
        };
        let ok = deep(MATCH_MAX_DEPTH);
        rt(ok);
        for bad in [
            deep(MATCH_MAX_DEPTH + 1),
            BindRef::Match {
                on: Box::new(BindRef::Bound(ui("k"))),
                cases: vec![],
                otherwise: Box::new(text("x")),
            },
            BindRef::Match {
                on: Box::new(BindRef::Bound(ui("k"))),
                cases: (0..=MATCH_MAX_CASES as u64)
                    .map(|i| case(Value::U64(i), text("x")))
                    .collect(),
                otherwise: Box::new(text("x")),
            },
            BindRef::Match {
                on: Box::new(BindRef::Bound(ui("k"))),
                cases: vec![
                    case(Value::Text("a".into()), text("x")),
                    case(Value::Text("a".into()), text("y")),
                ],
                otherwise: Box::new(text("x")),
            },
            BindRef::Match {
                on: Box::new(BindRef::Bound(ui("k"))),
                cases: vec![case(Value::F64(1.5), text("x"))],
                otherwise: Box::new(text("x")),
            },
            BindRef::Match {
                on: Box::new(BindRef::I18n {
                    key: "k".into(),
                    args: vec![],
                }),
                cases: vec![case(Value::Null, text("x"))],
                otherwise: Box::new(text("x")),
            },
        ] {
            assert!(bad.validate_match().is_err(), "{bad:?}");
            let bytes = minicbor::to_vec(&bad).unwrap();
            assert!(minicbor::decode::<BindRef>(&bytes).is_err(), "{bad:?}");
        }
        // A match is not an i18n argument: texts resolve one level.
        assert!(validate_i18n_ref(
            "k",
            &[I18nArg {
                name: "a".into(),
                value: deep(1),
            }]
        )
        .is_err());
    }

    #[test]
    fn record_roundtrip_bytes_and_bad_shapes() {
        let field = |name: &str, value: BindRef| RecordField {
            name: name.into(),
            value,
        };
        let tab = BindRef::Record {
            fields: vec![
                field("id", BindRef::Bound(ui("k"))),
                field("kind", text("note")),
            ],
        };
        rt(tab.clone());
        // {0: record, 1: [{0: "id", 1: bound [__ui, k]},
        //  {0: "kind", 1: literal "note"}]}
        assert_eq!(
            hex(&minicbor::to_vec(&tab).unwrap()),
            "a200060182a20062696401a200010182645f5f7569616ba200646b696e6401a2000001646e6f7465"
        );
        for bad in [
            BindRef::Record { fields: vec![] },
            BindRef::Record {
                fields: vec![field("Id", text("x"))],
            },
            BindRef::Record {
                fields: vec![field("__proto__", text("x"))],
            },
            BindRef::Record {
                fields: vec![field("id", text("x")), field("__ui", text("y"))],
            },
            BindRef::Record {
                fields: vec![field("id", text("x")), field("id", text("y"))],
            },
            BindRef::Record {
                fields: vec![field(
                    "id",
                    BindRef::CollectionCount {
                        collection_id: "n".into(),
                        conditions: vec![],
                    },
                )],
            },
            BindRef::Record {
                fields: (0..=RECORD_MAX_FIELDS)
                    .map(|i| field(&format!("f{i}"), text("x")))
                    .collect(),
            },
        ] {
            assert!(bad.validate_record().is_err(), "{bad:?}");
            let bytes = minicbor::to_vec(&bad).unwrap();
            assert!(minicbor::decode::<BindRef>(&bytes).is_err(), "{bad:?}");
        }
        assert!(validate_i18n_ref(
            "k",
            &[I18nArg {
                name: "a".into(),
                value: tab,
            }]
        )
        .is_err());
    }
}
