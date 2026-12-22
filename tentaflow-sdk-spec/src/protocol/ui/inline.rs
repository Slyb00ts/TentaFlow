// =============================================================================
// File: protocol/ui/inline.rs - cross-referenced inline struct types (§1.5)
// Purpose: IconRef, AvatarRef, Badge (inline form), Trend, Footnote,
// SelectValue, BreadcrumbItem, NavTab, TabItem, MenuItem, SidebarItem,
// SelectOption + SelectGroup. Used as fields inside Component-tag schemas
// (e.g. Header.meta_chips, SidePanel.items). Pure inline structs - NO
// tag/id/handlers - interactive variants of Chip/Badge ship as Component
// instances instead.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::value::Value;

use super::bind::{BindRef, StatePath};
use super::handler::LocalAction;
use super::icon_name::IconName;
use super::tokens::{BadgeVariant, IconSize, Tone};
use crate::protocol::wire_union::{count, prealloc, UnionReader, UnionWriter};

// -----------------------------------------------------------------------------
// I18nArg
// -----------------------------------------------------------------------------

/// One named argument of a `BindRef::I18n` reference. `value` is a literal or
/// a bound path; the BindRef decoder rejects an i18n reference here so that
/// resolving a text never recurses.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct I18nArg {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub value: BindRef,
}

// -----------------------------------------------------------------------------
// MatchCase
// -----------------------------------------------------------------------------

/// One case of a `BindRef::Match`: when the matched value equals `when` (a
/// null, bool, integer or text), the reference resolves to `then`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct MatchCase {
    #[n(0)]
    pub when: Value,
    #[n(1)]
    pub then: BindRef,
}

// -----------------------------------------------------------------------------
// RecordField
// -----------------------------------------------------------------------------

/// One field of a `BindRef::Record`: the map key `name` ([a-z0-9_]{1,32})
/// and its value, a literal or a bound path.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordField {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub value: BindRef,
}

// -----------------------------------------------------------------------------
// IconRef
// -----------------------------------------------------------------------------

/// Reference to an icon - either a named SVG sprite or an addon-supplied asset.
#[derive(Debug, Clone, PartialEq)]
pub enum IconRef {
    Named {
        name: IconName,
        size: Option<IconSize>,
        tone: Option<Tone>,
    },
    Asset {
        ref_: String,
        size_px: Option<u16>,
        alt: Option<String>,
    },
}

wire_union_meta! {
    IconRef => icon_ref {
        Named = 0 => "named" {
            name = 1: "Enum<IconName>",
            size = 2: "Option<Enum<IconSize>>",
            tone = 3: "Option<Enum<Tone>>",
        },
        Asset = 1 => "asset" {
            ref_ = 1: "tstr",
            size_px = 2: "Option<u16>",
            alt = 3: "Option<tstr>",
        },
    }
}

impl<C> Encode<C> for IconRef {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use icon_ref as k;
        match self {
            Self::Named { name, size, tone } => {
                let mut w =
                    UnionWriter::new(e, k::Named, count(1, &[size.is_some(), tone.is_some()]))?;
                w.field(k::Named::name, name, ctx)?;
                w.opt(k::Named::size, size, ctx)?;
                w.opt(k::Named::tone, tone, ctx)?;
                w.end()
            }
            Self::Asset { ref_, size_px, alt } => {
                let mut w =
                    UnionWriter::new(e, k::Asset, count(1, &[size_px.is_some(), alt.is_some()]))?;
                w.field(k::Asset::ref_, ref_, ctx)?;
                w.opt(k::Asset::size_px, size_px, ctx)?;
                w.opt(k::Asset::alt, alt, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for IconRef {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use icon_ref as k;
        let (mut r, disc) = UnionReader::begin(d, "IconRef")?;
        let v = match disc {
            k::Named => Self::Named {
                name: r.req(k::Named::name, "name", ctx)?,
                size: r.opt(k::Named::size, ctx)?,
                tone: r.opt(k::Named::tone, ctx)?,
            },
            k::Asset => Self::Asset {
                ref_: r.req(k::Asset::ref_, "ref_", ctx)?,
                size_px: r.opt(k::Asset::size_px, ctx)?,
                alt: r.opt(k::Asset::alt, ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// AvatarRef
// -----------------------------------------------------------------------------

/// Avatar source - image asset, initials, or an icon fallback.
#[derive(Debug, Clone, PartialEq)]
pub enum AvatarRef {
    Image { ref_: String },
    Initials { initials: String },
    Icon { icon: IconRef },
}

wire_union_meta! {
    AvatarRef => avatar_ref {
        Image = 0 => "image" {
            ref_ = 1: "tstr",
        },
        Initials = 1 => "initials" {
            initials = 1: "tstr",
        },
        Icon = 2 => "icon" {
            icon = 1: "Inline<IconRef>",
        },
    }
}

impl<C> Encode<C> for AvatarRef {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use avatar_ref as k;
        match self {
            Self::Image { ref_ } => {
                let mut w = UnionWriter::new(e, k::Image, 1)?;
                w.field(k::Image::ref_, ref_, ctx)?;
                w.end()
            }
            Self::Initials { initials } => {
                let mut w = UnionWriter::new(e, k::Initials, 1)?;
                w.field(k::Initials::initials, initials, ctx)?;
                w.end()
            }
            Self::Icon { icon } => {
                let mut w = UnionWriter::new(e, k::Icon, 1)?;
                w.field(k::Icon::icon, icon, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for AvatarRef {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use avatar_ref as k;
        let (mut r, disc) = UnionReader::begin(d, "AvatarRef")?;
        let v = match disc {
            k::Image => Self::Image {
                ref_: r.req(k::Image::ref_, "ref_", ctx)?,
            },
            k::Initials => Self::Initials {
                initials: r.req(k::Initials::initials, "initials", ctx)?,
            },
            k::Icon => Self::Icon {
                icon: r.req(k::Icon::icon, "icon", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// Badge (inline form), Trend, Footnote
// -----------------------------------------------------------------------------

/// Inline Badge structure used as a field in inline struct types
/// (e.g. `MenuItem.badge`). Pure data - NO tag/id/handlers. For interactive
/// badges with a click handler use the Component-form (tag `0x020A`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct InlineBadge {
    #[n(0)]
    pub variant: BadgeVariant,
    #[n(1)]
    pub tone: Tone,
    #[n(2)]
    pub label: Option<BindRef>,
    #[n(3)]
    pub count: Option<BindRef>,
    #[n(4)]
    pub icon: Option<IconRef>,
    #[n(5)]
    pub pulse: bool,
}

wire_enum! {
    /// Direction component of `Trend` (§1.5).
    pub enum TrendDirection {
        Up = 0 => "up",
        Down = 1 => "down",
        Flat = 2 => "flat",
    }
}

/// Numeric trend indicator shown alongside `StatCard` / `Stat`. `percent`
/// is `f64` (catalog Trend) - straight numeric fields use f64 to survive the
/// `Value`-roundtrip pathway typed components use when populating `FieldMap`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Trend {
    #[n(0)]
    pub direction: TrendDirection,
    #[n(1)]
    pub percent: f64,
    #[n(2)]
    pub label: Option<BindRef>,
    #[n(3)]
    pub tone: Option<Tone>,
}

/// Caption line rendered below a component (e.g. helper text under an input).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Footnote {
    #[n(0)]
    pub tone: Tone,
    #[n(1)]
    pub icon: Option<IconRef>,
    #[n(2)]
    pub content: BindRef,
}

// -----------------------------------------------------------------------------
// SelectValue (tagged union of tstr | u32 | i32 | bool)
// -----------------------------------------------------------------------------

/// Discriminated value used by `SelectOption` / `RadioOption`.
#[derive(Debug, Clone, PartialEq)]
pub enum SelectValue {
    Text(String),
    UInt(u32),
    Int(i32),
    Bool(bool),
}

wire_union_meta! {
    SelectValue => select_value {
        Text = 0 => "tstr" {
            value = 1: "tstr",
        },
        UInt = 1 => "u32" {
            value = 1: "u32",
        },
        Int = 2 => "i32" {
            value = 1: "i32",
        },
        Bool = 3 => "bool" {
            value = 1: "bool",
        },
    }
}

impl<C> Encode<C> for SelectValue {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use select_value as k;
        match self {
            Self::Text(value) => {
                let mut w = UnionWriter::new(e, k::Text, 1)?;
                w.field(k::Text::value, value, ctx)?;
                w.end()
            }
            Self::UInt(value) => {
                let mut w = UnionWriter::new(e, k::UInt, 1)?;
                w.field(k::UInt::value, value, ctx)?;
                w.end()
            }
            Self::Int(value) => {
                let mut w = UnionWriter::new(e, k::Int, 1)?;
                w.field(k::Int::value, value, ctx)?;
                w.end()
            }
            Self::Bool(value) => {
                let mut w = UnionWriter::new(e, k::Bool, 1)?;
                w.field(k::Bool::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for SelectValue {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use select_value as k;
        let (mut r, disc) = UnionReader::begin(d, "SelectValue")?;
        let v = match disc {
            k::Text => Self::Text(r.req(k::Text::value, "value", ctx)?),
            k::UInt => Self::UInt(r.req(k::UInt::value, "value", ctx)?),
            k::Int => Self::Int(r.req(k::Int::value, "value", ctx)?),
            k::Bool => Self::Bool(r.req(k::Bool::value, "value", ctx)?),
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// BreadcrumbItem, NavTab, TabItem, MenuItem, SidebarItem, SelectOption(+Group)
// -----------------------------------------------------------------------------

/// One breadcrumb entry. `action_id` and `local_action` are mutually
/// exclusive (§1.5) - decode rejects payloads carrying both.
#[derive(Debug, Clone, PartialEq, Encode)]
#[cbor(map)]
pub struct BreadcrumbItem {
    #[n(0)]
    pub label: BindRef,
    #[n(1)]
    pub icon: Option<IconRef>,
    #[n(2)]
    pub action_id: Option<String>,
    #[n(3)]
    pub local_action: Option<LocalAction>,
    /// Last item in trail; rendered as non-clickable current location.
    #[n(4)]
    pub is_current: bool,
}

impl<'b, C> Decode<'b, C> for BreadcrumbItem {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let len = d
            .map()?
            .ok_or_else(|| minicbor::decode::Error::message("indefinite-length map forbidden"))?;
        let mut label: Option<BindRef> = None;
        let mut icon: Option<IconRef> = None;
        let mut action_id: Option<String> = None;
        let mut local_action: Option<LocalAction> = None;
        let mut is_current: Option<bool> = None;
        for _ in 0..len {
            let k = d.u8()?;
            match k {
                0 => label = Some(BindRef::decode(d, ctx)?),
                1 => icon = Some(IconRef::decode(d, ctx)?),
                2 => action_id = Some(d.str()?.to_string()),
                3 => local_action = Some(LocalAction::decode(d, ctx)?),
                4 => is_current = Some(d.bool()?),
                other => {
                    return Err(minicbor::decode::Error::message(format!(
                        "unknown BreadcrumbItem key: {other}"
                    )))
                }
            }
        }
        if action_id.is_some() && local_action.is_some() {
            return Err(minicbor::decode::Error::message(
                "BreadcrumbItem: action_id and local_action are mutually exclusive (§1.5)",
            ));
        }
        Ok(BreadcrumbItem {
            label: label
                .ok_or_else(|| minicbor::decode::Error::message("BreadcrumbItem missing label"))?,
            icon,
            action_id,
            local_action,
            is_current: is_current.ok_or_else(|| {
                minicbor::decode::Error::message("BreadcrumbItem missing is_current")
            })?,
        })
    }
}

/// Top-level navigation tab (switches panel).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct NavTab {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub icon: Option<IconRef>,
    #[n(3)]
    pub badge: Option<InlineBadge>,
    #[n(4)]
    pub panel_id: Option<String>,
    #[n(5)]
    pub locked: bool,
}

/// In-panel tab (content swap).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct TabItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub icon: Option<IconRef>,
    #[n(3)]
    pub badge: Option<InlineBadge>,
    #[n(4)]
    pub locked: bool,
    #[n(5)]
    pub content_template_id: Option<String>,
    /// When supplied, only a resolved true includes the tab in the strip.
    #[n(6)]
    pub visible_when: Option<BindRef>,
}

/// Item in a `MenuButton` dropdown.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct MenuItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub icon: Option<IconRef>,
    #[n(3)]
    pub badge: Option<InlineBadge>,
    /// Display-only shortcut hint (e.g. "Ctrl+S").
    #[n(4)]
    pub shortcut: Option<String>,
    /// Visual emphasis (critical color).
    #[n(5)]
    pub danger: bool,
    #[n(6)]
    pub disabled: Option<BindRef>,
    /// Render a visual separator after this item.
    #[n(7)]
    pub divider_after: bool,
}

/// Item in a `Sidebar`. `action_id` and `local_action` are mutually exclusive
/// (§1.5) - decode rejects payloads carrying both. Supports one level of
/// nested children; the 1-level depth constraint is enforced by the host
/// validator (Krok 4).
#[derive(Debug, Clone, PartialEq, Encode)]
#[cbor(map)]
pub struct SidebarItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub icon: Option<IconRef>,
    #[n(2)]
    pub label: BindRef,
    #[n(3)]
    pub badge: Option<InlineBadge>,
    /// Path bound to a bool - when true the item renders in active state.
    #[n(4)]
    pub active_path: Option<StatePath>,
    #[n(5)]
    pub action_id: Option<String>,
    #[n(6)]
    pub local_action: Option<LocalAction>,
    /// Nested items (renderer enforces 1-level limit; nested children MUST be None).
    #[n(7)]
    pub children: Option<Vec<SidebarItem>>,
}

impl<'b, C> Decode<'b, C> for SidebarItem {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let len = d
            .map()?
            .ok_or_else(|| minicbor::decode::Error::message("indefinite-length map forbidden"))?;
        let mut id: Option<String> = None;
        let mut icon: Option<IconRef> = None;
        let mut label: Option<BindRef> = None;
        let mut badge: Option<InlineBadge> = None;
        let mut active_path: Option<StatePath> = None;
        let mut action_id: Option<String> = None;
        let mut local_action: Option<LocalAction> = None;
        let mut children: Option<Vec<SidebarItem>> = None;
        for _ in 0..len {
            let k = d.u8()?;
            match k {
                0 => id = Some(d.str()?.to_string()),
                1 => icon = Some(IconRef::decode(d, ctx)?),
                2 => label = Some(BindRef::decode(d, ctx)?),
                3 => badge = Some(InlineBadge::decode(d, ctx)?),
                4 => active_path = Some(StatePath::decode(d, ctx)?),
                5 => action_id = Some(d.str()?.to_string()),
                6 => local_action = Some(LocalAction::decode(d, ctx)?),
                7 => {
                    let n = d.array()?.ok_or_else(|| {
                        minicbor::decode::Error::message("indefinite-length array forbidden")
                    })?;
                    let mut v = Vec::with_capacity(prealloc(n));
                    for _ in 0..n {
                        v.push(SidebarItem::decode(d, ctx)?);
                    }
                    children = Some(v);
                }
                other => {
                    return Err(minicbor::decode::Error::message(format!(
                        "unknown SidebarItem key: {other}"
                    )))
                }
            }
        }
        if action_id.is_some() && local_action.is_some() {
            return Err(minicbor::decode::Error::message(
                "SidebarItem: action_id and local_action are mutually exclusive (§1.5)",
            ));
        }
        Ok(SidebarItem {
            id: id.ok_or_else(|| minicbor::decode::Error::message("SidebarItem missing id"))?,
            icon,
            label: label
                .ok_or_else(|| minicbor::decode::Error::message("SidebarItem missing label"))?,
            badge,
            active_path,
            action_id,
            local_action,
            children,
        })
    }
}

/// Option inside a `Select` / `Combobox`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SelectOption {
    #[n(0)]
    pub value: SelectValue,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub icon: Option<IconRef>,
    #[n(3)]
    pub disabled: bool,
    #[n(4)]
    pub group_id: Option<String>,
    #[n(5)]
    pub description: Option<BindRef>,
}

/// Group header for `SelectOption.group_id` references.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SelectGroup {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn icon_ref_named_roundtrip() {
        rt(IconRef::Named {
            name: IconName::Search,
            size: Some(IconSize::Md),
            tone: Some(Tone::Primary),
        });
        rt(IconRef::Named {
            name: IconName::Brain,
            size: None,
            tone: None,
        });
    }

    #[test]
    fn icon_ref_asset_roundtrip() {
        rt(IconRef::Asset {
            ref_: "signed-url-123".into(),
            size_px: Some(32),
            alt: Some("Custom logo".into()),
        });
    }

    #[test]
    fn avatar_ref_all_variants_roundtrip() {
        rt(AvatarRef::Image {
            ref_: "url-1".into(),
        });
        rt(AvatarRef::Initials {
            initials: "PJ".into(),
        });
        rt(AvatarRef::Icon {
            icon: IconRef::Named {
                name: IconName::User,
                size: None,
                tone: None,
            },
        });
    }

    #[test]
    fn inline_badge_roundtrip() {
        rt(InlineBadge {
            variant: BadgeVariant::Pulse,
            tone: Tone::Critical,
            label: Some(BindRef::Literal(Value::Text("3".into()))),
            count: None,
            icon: None,
            pulse: true,
        });
    }

    #[test]
    fn trend_roundtrip() {
        rt(Trend {
            direction: TrendDirection::Up,
            percent: 12.5,
            label: None,
            tone: Some(Tone::Success),
        });
    }

    #[test]
    fn footnote_roundtrip() {
        rt(Footnote {
            tone: Tone::Muted,
            icon: None,
            content: BindRef::Literal(Value::Text("Last updated 5m ago".into())),
        });
    }

    #[test]
    fn select_value_all_variants_roundtrip() {
        rt(SelectValue::Text("foo".into()));
        rt(SelectValue::UInt(42));
        rt(SelectValue::Int(-7));
        rt(SelectValue::Bool(true));
    }

    #[test]
    fn breadcrumb_item_roundtrip() {
        rt(BreadcrumbItem {
            label: BindRef::Literal(Value::Text("Cameras".into())),
            icon: None,
            action_id: Some("nav.cameras".into()),
            local_action: None,
            is_current: false,
        });
    }

    #[test]
    fn nav_tab_roundtrip() {
        rt(NavTab {
            id: "main".into(),
            label: BindRef::Literal(Value::Text("Main".into())),
            icon: None,
            badge: None,
            panel_id: Some("main_panel".into()),
            locked: false,
        });
    }

    #[test]
    fn menu_item_roundtrip() {
        rt(MenuItem {
            id: "save".into(),
            label: BindRef::Literal(Value::Text("Save".into())),
            icon: Some(IconRef::Named {
                name: IconName::Save,
                size: None,
                tone: None,
            }),
            badge: None,
            shortcut: Some("Ctrl+S".into()),
            danger: false,
            disabled: None,
            divider_after: false,
        });
    }

    #[test]
    fn sidebar_item_with_children_roundtrip() {
        rt(SidebarItem {
            id: "root".into(),
            icon: None,
            label: BindRef::Literal(Value::Text("Apps".into())),
            badge: None,
            active_path: None,
            action_id: None,
            local_action: None,
            children: Some(vec![SidebarItem {
                id: "child".into(),
                icon: None,
                label: BindRef::Literal(Value::Text("Tentavision".into())),
                badge: None,
                active_path: None,
                action_id: Some("open.tentavision".into()),
                local_action: None,
                children: None,
            }]),
        });
    }

    #[test]
    fn breadcrumb_item_action_id_and_local_action_rejected() {
        // Carry both action_id (key 2) and local_action (key 3) - decode MUST fail.
        // Entries: label(0), action_id(2), local_action(3), is_current(4).
        let mut buf = Vec::new();
        let mut enc = minicbor::Encoder::new(&mut buf);
        enc.map(4).unwrap();
        enc.u8(0).unwrap();
        enc.encode(BindRef::Literal(Value::Text("Home".into())))
            .unwrap();
        enc.u8(2).unwrap().str("nav.home").unwrap();
        enc.u8(3).unwrap().encode(LocalAction::Noop).unwrap();
        enc.u8(4).unwrap().bool(false).unwrap();
        let res: Result<BreadcrumbItem, _> = minicbor::decode(&buf);
        assert!(
            res.is_err(),
            "decode must reject action_id+local_action coexistence"
        );
    }

    #[test]
    fn sidebar_item_action_id_and_local_action_rejected() {
        let mut buf = Vec::new();
        let mut enc = minicbor::Encoder::new(&mut buf);
        enc.map(4).unwrap();
        enc.u8(0).unwrap().str("id1").unwrap();
        enc.u8(2).unwrap();
        enc.encode(BindRef::Literal(Value::Text("X".into())))
            .unwrap();
        enc.u8(5).unwrap().str("nav.x").unwrap();
        enc.u8(6).unwrap().encode(LocalAction::Noop).unwrap();
        let res: Result<SidebarItem, _> = minicbor::decode(&buf);
        assert!(res.is_err());
    }

    #[test]
    fn select_option_and_group_roundtrip() {
        rt(SelectOption {
            value: SelectValue::Text("opt1".into()),
            label: BindRef::Literal(Value::Text("Option 1".into())),
            icon: None,
            disabled: false,
            group_id: Some("g1".into()),
            description: None,
        });
        rt(SelectGroup {
            id: "g1".into(),
            label: BindRef::Literal(Value::Text("Group 1".into())),
        });
    }
}

// -----------------------------------------------------------------------------
// Form items: RadioOption, RadioCardOption, SliderMark
// -----------------------------------------------------------------------------

/// Option inside a `RadioGroup` (catalog §1.5).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RadioOption {
    #[n(0)]
    pub value: SelectValue,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub hint: Option<BindRef>,
    #[n(3)]
    pub disabled: bool,
}

/// Card-style radio option for `RadioCardGroup`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RadioCardOption {
    #[n(0)]
    pub value: SelectValue,
    #[n(1)]
    pub icon: IconRef,
    #[n(2)]
    pub title: BindRef,
    #[n(3)]
    pub description: Option<BindRef>,
    #[n(4)]
    pub badge: Option<InlineBadge>,
    #[n(5)]
    pub disabled: bool,
}

/// Visible mark on a Slider track.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SliderMark {
    #[n(0)]
    pub value: f64,
    #[n(1)]
    pub label: Option<BindRef>,
}

// -----------------------------------------------------------------------------
// Layout: GridChild (uses Component - handled inline)
// -----------------------------------------------------------------------------

/// Cell in a `Grid` layout - wraps a child Component with span/positioning.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GridChild {
    #[n(0)]
    pub component: super::component::Component,
    #[n(1)]
    pub col_span: u8,
    #[n(2)]
    pub row_span: u8,
    #[n(3)]
    pub col_start: Option<u8>,
    #[n(4)]
    pub row_start: Option<u8>,
    #[n(5)]
    pub align_self: Option<super::tokens::FlexAlign>,
    #[n(6)]
    pub justify_self: Option<super::tokens::FlexJustify>,
}

// -----------------------------------------------------------------------------
// Data: KvItem
// -----------------------------------------------------------------------------

/// Item in a `KeyValue` list.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct KvItem {
    #[n(0)]
    pub label: BindRef,
    #[n(1)]
    pub value: BindRef,
    #[n(2)]
    pub hint: Option<BindRef>,
    #[n(3)]
    pub icon: Option<IconRef>,
    #[n(4)]
    pub action_id: Option<String>,
    #[n(5)]
    pub format: Option<super::value_format::ValueFormat>,
}

// -----------------------------------------------------------------------------
// Wizard / Feature / Timeline / Accordion / Alarm / Inbox / Decision
// -----------------------------------------------------------------------------

/// Step descriptor for `WizardShell`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StepDef {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub optional: bool,
    #[n(3)]
    pub status: Option<BindRef>,
    #[n(4)]
    pub description: Option<BindRef>,
}

/// Item in a `FeatureList`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FeatureItem {
    #[n(0)]
    pub icon: IconRef,
    #[n(1)]
    pub title: BindRef,
    #[n(2)]
    pub description: Option<BindRef>,
}

/// Item in a `Timeline` component.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct TimelineItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub ts_ms: i64,
    #[n(2)]
    pub title: BindRef,
    #[n(3)]
    pub description: Option<BindRef>,
    #[n(4)]
    pub icon: Option<IconRef>,
    #[n(5)]
    pub tone: Option<Tone>,
    #[n(6)]
    pub action_id: Option<String>,
}

/// Item in an `Accordion`. Body is a `Vec<Component>` of arbitrary children.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct AccordionItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub header: super::component::Component,
    #[n(2)]
    pub body: Vec<super::component::Component>,
    #[n(3)]
    pub default_expanded: bool,
}

/// Item in an `AlarmList`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct AlarmItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub ts_ms: i64,
    #[n(2)]
    pub tone: Tone,
    #[n(3)]
    pub title: BindRef,
    #[n(4)]
    pub description: Option<BindRef>,
    #[n(5)]
    pub icon: Option<IconRef>,
    #[n(6)]
    pub action_id: Option<String>,
    #[n(7)]
    pub acknowledged: bool,
}

/// Item in an `Inbox` list.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct InboxItem {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub ts_ms: i64,
    #[n(2)]
    pub read: bool,
    #[n(3)]
    pub title: BindRef,
    #[n(4)]
    pub preview: Option<BindRef>,
    #[n(5)]
    pub avatar: Option<AvatarRef>,
    #[n(6)]
    pub badge: Option<InlineBadge>,
    #[n(7)]
    pub action_id: String,
}

/// Option presented to the user in a decision dialog (multi-card chooser).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct DecisionOption {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub icon: IconRef,
    #[n(2)]
    pub title: BindRef,
    #[n(3)]
    pub description: Option<BindRef>,
    #[n(4)]
    pub tone: Option<Tone>,
    #[n(5)]
    pub disabled: bool,
}

// -----------------------------------------------------------------------------
// Permission / Role / Map / Graph / Segment / FilterChip / Heatmap / Gauge / Stack
// -----------------------------------------------------------------------------

/// Permission catalog entry (used in `PermissionMatrix`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PermissionDef {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub description: Option<BindRef>,
    #[n(3)]
    pub category: Option<String>,
}

/// Role catalog entry (used in `PermissionMatrix`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RoleDef {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub color: Option<Tone>,
    #[n(3)]
    pub description: Option<BindRef>,
}

/// Pin on a `MapView`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct MapMarker {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub lat: f64,
    #[n(2)]
    pub lng: f64,
    #[n(3)]
    pub icon: Option<IconRef>,
    #[n(4)]
    pub label: Option<BindRef>,
    #[n(5)]
    pub tone: Option<Tone>,
    #[n(6)]
    pub popup_content: Option<BindRef>,
}

/// Node in a `RelationGraph`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GraphNode {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub node_type: String,
    #[n(3)]
    pub icon: Option<IconRef>,
    #[n(4)]
    pub tone: Option<Tone>,
}

/// Edge in a `RelationGraph`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GraphEdge {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub source_id: String,
    #[n(2)]
    pub target_id: String,
    #[n(3)]
    pub label: Option<BindRef>,
    #[n(4)]
    pub weight: Option<f64>,
    #[n(5)]
    pub tone: Option<Tone>,
}

/// Option in a `SegmentedControl`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SegmentOption {
    #[n(0)]
    pub value: SelectValue,
    #[n(1)]
    pub label: Option<BindRef>,
    #[n(2)]
    pub icon: Option<IconRef>,
    #[n(3)]
    pub badge: Option<InlineBadge>,
}

/// Definition of a chip in a `FilterChipBar`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FilterChipDef {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub icon: Option<IconRef>,
    #[n(3)]
    pub badge: Option<InlineBadge>,
    #[n(4)]
    pub count_path: Option<StatePath>,
}

/// Row label in a `Heatmap`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct HeatmapRow {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
}

/// Column label in a `Heatmap`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct HeatmapColumn {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
}

/// Bucket in a categorical Heatmap scale.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct HeatmapBucket {
    #[n(0)]
    pub threshold: f64,
    #[n(1)]
    pub tone: Tone,
    #[n(2)]
    pub label: Option<BindRef>,
}

/// Threshold tick on a `Gauge`. `value` is f64 (catalog Gauge) - naked
/// numeric fields use f64 to survive the `Value`-roundtrip pathway.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GaugeThreshold {
    #[n(0)]
    pub value: f64,
    #[n(1)]
    pub tone: Tone,
    #[n(2)]
    pub label: Option<BindRef>,
}

/// Segment in a `StackedBar`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StackSegment {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub value: BindRef,
    #[n(2)]
    pub label: Option<BindRef>,
    #[n(3)]
    pub tone: Tone,
}

/// Entry in a `DataDefinitionList`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct DefItem {
    #[n(0)]
    pub term: BindRef,
    #[n(1)]
    pub definition: BindRef,
}

// -----------------------------------------------------------------------------
// File / Date / Range
// -----------------------------------------------------------------------------

/// FileInput row state (catalog §1.5 FileMeta).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FileMeta {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub size_bytes: u64,
    #[n(3)]
    pub mime: String,
    #[n(4)]
    pub ts_ms: i64,
    /// Upload progress 0.0..=1.0.
    #[n(5)]
    pub upload_progress: f64,
    #[n(6)]
    pub status: super::tokens::FileUploadStatus,
    #[n(7)]
    pub signed_url_ref: Option<String>,
    #[n(8)]
    pub error_message: Option<String>,
}

/// Calendar range preset's inline range descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct RangePresetRange {
    #[n(0)]
    pub from_offset_days: i32,
    #[n(1)]
    pub to_offset_days: i32,
}

/// Preset entry for a Range/`DateRangePicker`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RangePreset {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub range: RangePresetRange,
}

// -----------------------------------------------------------------------------
// Chart family - leaf structs (sub-enums already declared in tokens.rs)
// -----------------------------------------------------------------------------

/// One data series in a chart.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ChartSeries {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub name: BindRef,
    #[n(2)]
    pub data_path: StatePath,
    #[n(3)]
    pub tone: Option<Tone>,
    #[n(4)]
    pub style: super::tokens::ChartSeriesStyle,
    #[n(5)]
    pub show_in_legend: bool,
}

/// Chart axis descriptor.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ChartAxis {
    #[n(0)]
    pub label: Option<BindRef>,
    #[n(1)]
    pub format: Option<super::value_format::ValueFormat>,
    #[n(2)]
    pub min: Option<f64>,
    #[n(3)]
    pub max: Option<f64>,
    /// Suggested tick count (renderer hint).
    #[n(4)]
    pub ticks: Option<u8>,
    #[n(5)]
    pub scale: super::tokens::ChartAxisScale,
}

/// Chart legend configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ChartLegend {
    #[n(0)]
    pub position: super::tokens::ChartLegendPosition,
    #[n(1)]
    pub alignment: super::tokens::ChartLegendAlign,
}

/// Chart tooltip configuration.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ChartTooltip {
    #[n(0)]
    pub enabled: bool,
    #[n(1)]
    pub format: Option<super::value_format::ValueFormat>,
}

// -----------------------------------------------------------------------------
// Table family - TablePagination, TableSort, TableColumn
// -----------------------------------------------------------------------------

/// Pagination config for a Table.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct TablePagination {
    #[n(0)]
    pub page_size: u32,
    /// Bound u32 (current 1-based page index).
    #[n(1)]
    pub current_page_path: StatePath,
    #[n(2)]
    pub show_size_picker: bool,
}

/// Active sort hint for a Table.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct TableSort {
    #[n(0)]
    pub column_id: String,
    #[n(1)]
    pub direction: super::tokens::SortDirection,
}

/// Column descriptor for a Table.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct TableColumn {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub header: BindRef,
    /// Path relative to a row; segments-array (not StatePath because rooted at row).
    #[n(2)]
    pub field_path: Vec<super::bind::PathSegment>,
    #[n(3)]
    pub width: TableColumnWidth,
    #[n(4)]
    pub render: super::tokens::ColumnRender,
    #[n(5)]
    pub format: Option<super::value_format::ValueFormat>,
    #[n(6)]
    pub align: Option<super::tokens::TextAlign>,
    #[n(7)]
    pub sortable: bool,
    #[n(8)]
    pub hidden_by_default: bool,
    #[n(9)]
    pub sticky_left: bool,
    /// Id of a `PanelShell.templates` entry the cell is rendered from, with
    /// `["__item", ...]` paths relative to the row. Required exactly when
    /// `render` is `custom_template` (see [`TableColumn::validate_template`]).
    #[n(10)]
    pub template_id: Option<String>,
}

impl TableColumn {
    /// A `custom_template` column names its template; any other render
    /// kind must not, so a stray id cannot silently change nothing.
    pub fn validate_template(&self) -> Result<(), &'static str> {
        let custom = self.render == super::tokens::ColumnRender::CustomTemplate;
        match (custom, &self.template_id) {
            (true, None) => Err("TableColumn: render custom_template requires template_id"),
            (false, Some(_)) => {
                Err("TableColumn: template_id is only valid with render custom_template")
            }
            _ => Ok(()),
        }
    }
}

// -----------------------------------------------------------------------------
// Collection query (List.query) - fixed, non-recursive shape
// -----------------------------------------------------------------------------

/// One filter condition `field op value` over an item of the list. All
/// conditions of a query are AND-ed; there is no OR and no nesting, so a
/// client evaluates a query in one pass per item.
///
/// `field` names a top-level key of the item map. `value` is a literal, a
/// path bound to client state (typically `__ui`, written by a filter
/// control) or a field of another collection's item picked by an `__ui` id
/// (`folder_id In collection_field(folders, __ui.folder, "subtree")` lists a
/// folder's whole subtree); a value that is absent or null switches the
/// condition off instead of matching nothing. The value is resolved once
/// per evaluation, not per item, and an `In` list holds at most
/// [`QUERY_MAX_IN_VALUES`] values, matched through a hash set: a longer one
/// matches nothing.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct QueryCondition {
    #[n(0)]
    pub field: String,
    #[n(1)]
    pub op: super::tokens::QueryOp,
    #[n(2)]
    pub value: BindRef,
}

/// One sort key. Keys apply in order; the client appends an implicit final
/// key `id` ascending, so equal rows keep one stable order everywhere.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct QuerySortKey {
    #[n(0)]
    pub field: String,
    #[n(1)]
    pub direction: super::tokens::SortDirection,
}

/// A named sort order a user picks from a menu ("Newest first", "Pinned on
/// top"). The client applies the preset whose `id` is the value at
/// `CollectionQuery.sort_preset_path`; like `sort`, its keys end with the
/// implicit `id` tiebreaker.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct QuerySortPreset {
    /// Lowercase letters, digits, `_` and `-`, 1..=64 bytes; unique within
    /// the query.
    #[n(0)]
    pub id: String,
    /// 1..=4 sort keys, most significant first.
    #[n(1)]
    pub sort: Vec<QuerySortKey>,
}

/// Client-side query a `List` applies to its items (§10.6). Text matching
/// folds both sides with the spec's diacritic fold table
/// (`protocol::ui::fold`), so `zolw` finds `Żółw`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CollectionQuery {
    /// AND-ed filter conditions.
    #[n(0)]
    pub conditions: Vec<QueryCondition>,
    /// Sort keys, most significant first; `id` is always the last tiebreaker.
    #[n(1)]
    pub sort: Vec<QuerySortKey>,
    /// Item fields searched by `text`.
    #[n(2)]
    pub text_fields: Vec<String>,
    /// Search text, usually bound to an `__ui` path written by a SearchBox.
    /// Every whitespace-separated folded token must occur in the folded
    /// concatenation of `text_fields`.
    #[n(3)]
    pub text: Option<BindRef>,
    /// Sort orders the user can switch between; empty when the order is
    /// fixed by `sort`.
    #[n(4)]
    #[cbor(skip_if = "is_empty_slice")]
    pub sort_presets: Vec<QuerySortPreset>,
    /// `__ui` path holding the `id` of the active preset. While it is
    /// absent, null or names no preset, `sort` applies. Given exactly when
    /// `sort_presets` is not empty.
    #[n(5)]
    pub sort_preset_path: Option<StatePath>,
}

fn is_empty_slice<T>(v: &[T]) -> bool {
    v.is_empty()
}

/// Most buckets of a categorical heatmap scale.
pub const HEATMAP_MAX_BUCKETS: usize = 64;
/// Most explicit columns of a grid track.
pub const GRID_MAX_COLUMNS: usize = 64;

/// Limits of [`CollectionQuery`]; they keep a query cheap to evaluate per
/// keystroke on 10 000 items.
pub const QUERY_MAX_CONDITIONS: usize = 16;
pub const QUERY_MAX_SORT_KEYS: usize = 4;
pub const QUERY_MAX_TEXT_FIELDS: usize = 8;
pub const QUERY_MAX_SORT_PRESETS: usize = 8;
/// Most values of a resolved `In` list (a folder subtree of the largest
/// folder collection fits).
pub const QUERY_MAX_IN_VALUES: usize = 2048;

impl CollectionQuery {
    /// Structural checks a decoder cannot express: limits, non-empty field
    /// names, `text` and `text_fields` given together, no i18n values.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.conditions.len() > QUERY_MAX_CONDITIONS {
            return Err("CollectionQuery: more than 16 conditions");
        }
        if self.sort.len() > QUERY_MAX_SORT_KEYS {
            return Err("CollectionQuery: more than 4 sort keys");
        }
        if self.text_fields.len() > QUERY_MAX_TEXT_FIELDS {
            return Err("CollectionQuery: more than 8 text fields");
        }
        let names = self
            .conditions
            .iter()
            .map(|c| c.field.as_str())
            .chain(self.sort.iter().map(|s| s.field.as_str()))
            .chain(self.text_fields.iter().map(String::as_str));
        for name in names {
            if name.is_empty() {
                return Err("CollectionQuery: empty field name");
            }
        }
        if self.text.is_some() != !self.text_fields.is_empty() {
            return Err("CollectionQuery: text and text_fields go together");
        }
        for condition in &self.conditions {
            super::collection::validate_condition_value(&condition.value)?;
        }
        if let Some(text) = &self.text {
            if !matches!(text, BindRef::Literal(_) | BindRef::Bound(_)) {
                return Err("CollectionQuery: text must be a literal or a bound path");
            }
        }
        self.validate_presets()
    }

    fn validate_presets(&self) -> Result<(), &'static str> {
        if self.sort_presets.len() > QUERY_MAX_SORT_PRESETS {
            return Err("CollectionQuery: more than 8 sort presets");
        }
        match &self.sort_preset_path {
            None if self.sort_presets.is_empty() => return Ok(()),
            Some(path) if !self.sort_presets.is_empty() => {
                if path.root_key() != Some(super::bind::roots::UI) {
                    return Err("CollectionQuery: sort_preset_path must start with __ui");
                }
            }
            _ => return Err("CollectionQuery: sort_presets and sort_preset_path go together"),
        }
        for (i, preset) in self.sort_presets.iter().enumerate() {
            if !super::collection::is_valid_collection_id(&preset.id) {
                return Err("CollectionQuery: a sort preset id must match [a-z0-9_-]{1,64}");
            }
            if self.sort_presets[..i].iter().any(|p| p.id == preset.id) {
                return Err("CollectionQuery: sort preset ids must be unique");
            }
            if preset.sort.is_empty() || preset.sort.len() > QUERY_MAX_SORT_KEYS {
                return Err("CollectionQuery: a sort preset needs 1..=4 sort keys");
            }
            if preset.sort.iter().any(|k| k.field.is_empty()) {
                return Err("CollectionQuery: empty field name");
            }
        }
        Ok(())
    }
}

// -----------------------------------------------------------------------------
// DimensionToken - discriminated union, always CBOR map z `kind`.
// -----------------------------------------------------------------------------

/// CSS dimension token (catalog §1.5). Always wire-encoded as a CBOR map with
/// `kind` key - even for unit variants (`{kind:"auto"}`, etc.).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DimensionToken {
    Auto,
    Full,
    FitContent,
    Px { value: u32 },
    Vh { value: u8 },
    Vw { value: u8 },
    Fr { value: u8 },
    Percent { value: u8 },
    Spacing { value: super::tokens::Spacing },
}

wire_union_meta! {
    DimensionToken => dimension_token {
        Auto = 0 => "auto",
        Full = 1 => "full",
        FitContent = 2 => "fit_content",
        Px = 3 => "px" {
            value = 1: "u32",
        },
        Vh = 4 => "vh" {
            value = 1: "u8",
        },
        Vw = 5 => "vw" {
            value = 1: "u8",
        },
        Fr = 6 => "fr" {
            value = 1: "u8",
        },
        Percent = 7 => "percent" {
            value = 1: "u8",
        },
        Spacing = 8 => "spacing" {
            value = 1: "Enum<Spacing>",
        },
    }
}

impl<C> Encode<C> for DimensionToken {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use dimension_token as k;
        match self {
            Self::Auto => UnionWriter::new(e, k::Auto, 0)?.end(),
            Self::Full => UnionWriter::new(e, k::Full, 0)?.end(),
            Self::FitContent => UnionWriter::new(e, k::FitContent, 0)?.end(),
            Self::Px { value } => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
            Self::Vh { value } => {
                let mut w = UnionWriter::new(e, k::Vh, 1)?;
                w.field(k::Vh::value, value, ctx)?;
                w.end()
            }
            Self::Vw { value } => {
                let mut w = UnionWriter::new(e, k::Vw, 1)?;
                w.field(k::Vw::value, value, ctx)?;
                w.end()
            }
            Self::Fr { value } => {
                let mut w = UnionWriter::new(e, k::Fr, 1)?;
                w.field(k::Fr::value, value, ctx)?;
                w.end()
            }
            Self::Percent { value } => {
                let mut w = UnionWriter::new(e, k::Percent, 1)?;
                w.field(k::Percent::value, value, ctx)?;
                w.end()
            }
            Self::Spacing { value } => {
                let mut w = UnionWriter::new(e, k::Spacing, 1)?;
                w.field(k::Spacing::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for DimensionToken {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use dimension_token as k;
        let (mut r, disc) = UnionReader::begin(d, "DimensionToken")?;
        let v = match disc {
            k::Auto => Self::Auto,
            k::Full => Self::Full,
            k::FitContent => Self::FitContent,
            k::Px => Self::Px {
                value: r.req(k::Px::value, "value", ctx)?,
            },
            k::Vh => Self::Vh {
                value: r.req(k::Vh::value, "value", ctx)?,
            },
            k::Vw => Self::Vw {
                value: r.req(k::Vw::value, "value", ctx)?,
            },
            k::Fr => Self::Fr {
                value: r.req(k::Fr::value, "value", ctx)?,
            },
            k::Percent => Self::Percent {
                value: r.req(k::Percent::value, "value", ctx)?,
            },
            k::Spacing => Self::Spacing {
                value: r.req(k::Spacing::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// AspectRatio - discriminated union, always CBOR map z `kind`.
// -----------------------------------------------------------------------------

/// Aspect-ratio token (catalog §1.5). Always wire-encoded as `{kind: "1:1"|"16:9"|...}`
/// or `{kind: "custom", ratio: f64}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AspectRatio {
    R1To1,
    R16To9,
    R4To3,
    R21To9,
    R3To2,
    R2To1,
    R9To16,
    R3To4,
    Custom { ratio: f64 },
}

wire_union_meta! {
    AspectRatio => aspect_ratio {
        R1To1 = 0 => "1:1",
        R16To9 = 1 => "16:9",
        R4To3 = 2 => "4:3",
        R21To9 = 3 => "21:9",
        R3To2 = 4 => "3:2",
        R2To1 = 5 => "2:1",
        R9To16 = 6 => "9:16",
        R3To4 = 7 => "3:4",
        Custom = 8 => "custom" {
            ratio = 1: "f64",
        },
    }
}

impl<C> Encode<C> for AspectRatio {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use aspect_ratio as k;
        match self {
            Self::R1To1 => UnionWriter::new(e, k::R1To1, 0)?.end(),
            Self::R16To9 => UnionWriter::new(e, k::R16To9, 0)?.end(),
            Self::R4To3 => UnionWriter::new(e, k::R4To3, 0)?.end(),
            Self::R21To9 => UnionWriter::new(e, k::R21To9, 0)?.end(),
            Self::R3To2 => UnionWriter::new(e, k::R3To2, 0)?.end(),
            Self::R2To1 => UnionWriter::new(e, k::R2To1, 0)?.end(),
            Self::R9To16 => UnionWriter::new(e, k::R9To16, 0)?.end(),
            Self::R3To4 => UnionWriter::new(e, k::R3To4, 0)?.end(),
            Self::Custom { ratio } => {
                let mut w = UnionWriter::new(e, k::Custom, 1)?;
                w.field(k::Custom::ratio, ratio, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for AspectRatio {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use aspect_ratio as k;
        let (mut r, disc) = UnionReader::begin(d, "AspectRatio")?;
        let v = match disc {
            k::R1To1 => Self::R1To1,
            k::R16To9 => Self::R16To9,
            k::R4To3 => Self::R4To3,
            k::R21To9 => Self::R21To9,
            k::R3To2 => Self::R3To2,
            k::R2To1 => Self::R2To1,
            k::R9To16 => Self::R9To16,
            k::R3To4 => Self::R3To4,
            k::Custom => Self::Custom {
                ratio: r.req(k::Custom::ratio, "ratio", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// TableColumnWidth - discriminated union.
// -----------------------------------------------------------------------------

/// Width spec for a TableColumn (catalog §1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableColumnWidth {
    Auto,
    MinContent,
    MaxContent,
    Px { value: u32 },
    Fr { value: u8 },
}

wire_union_meta! {
    TableColumnWidth => table_column_width {
        Auto = 0 => "auto",
        MinContent = 1 => "min_content",
        MaxContent = 2 => "max_content",
        Px = 3 => "px" {
            value = 1: "u32",
        },
        Fr = 4 => "fr" {
            value = 1: "u8",
        },
    }
}

impl<C> Encode<C> for TableColumnWidth {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use table_column_width as k;
        match self {
            Self::Auto => UnionWriter::new(e, k::Auto, 0)?.end(),
            Self::MinContent => UnionWriter::new(e, k::MinContent, 0)?.end(),
            Self::MaxContent => UnionWriter::new(e, k::MaxContent, 0)?.end(),
            Self::Px { value } => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
            Self::Fr { value } => {
                let mut w = UnionWriter::new(e, k::Fr, 1)?;
                w.field(k::Fr::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for TableColumnWidth {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use table_column_width as k;
        let (mut r, disc) = UnionReader::begin(d, "TableColumnWidth")?;
        let v = match disc {
            k::Auto => Self::Auto,
            k::MinContent => Self::MinContent,
            k::MaxContent => Self::MaxContent,
            k::Px => Self::Px {
                value: r.req(k::Px::value, "value", ctx)?,
            },
            k::Fr => Self::Fr {
                value: r.req(k::Fr::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// HeatmapScale - discriminated union.
// -----------------------------------------------------------------------------

/// Color-mapping scale for a `Heatmap`.
#[derive(Debug, Clone, PartialEq)]
pub enum HeatmapScale {
    Linear {
        min: f64,
        max: f64,
        color_from: Tone,
        color_to: Tone,
    },
    Logarithmic {
        min: f64,
        max: f64,
        base: f64,
    },
    Categorical {
        buckets: Vec<HeatmapBucket>,
    },
}

wire_union_meta! {
    HeatmapScale => heatmap_scale {
        Linear = 0 => "linear" {
            min = 1: "f64",
            max = 2: "f64",
            color_from = 3: "Enum<Tone>",
            color_to = 4: "Enum<Tone>",
        },
        Logarithmic = 1 => "logarithmic" {
            min = 1: "f64",
            max = 2: "f64",
            base = 3: "f64",
        },
        Categorical = 2 => "categorical" {
            buckets = 1: "Array<Inline<HeatmapBucket>>",
        },
    }
}

impl<C> Encode<C> for HeatmapScale {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use heatmap_scale as k;
        match self {
            Self::Linear {
                min,
                max,
                color_from,
                color_to,
            } => {
                let mut w = UnionWriter::new(e, k::Linear, 4)?;
                w.field(k::Linear::min, min, ctx)?;
                w.field(k::Linear::max, max, ctx)?;
                w.field(k::Linear::color_from, color_from, ctx)?;
                w.field(k::Linear::color_to, color_to, ctx)?;
                w.end()
            }
            Self::Logarithmic { min, max, base } => {
                let mut w = UnionWriter::new(e, k::Logarithmic, 3)?;
                w.field(k::Logarithmic::min, min, ctx)?;
                w.field(k::Logarithmic::max, max, ctx)?;
                w.field(k::Logarithmic::base, base, ctx)?;
                w.end()
            }
            Self::Categorical { buckets } => {
                let mut w = UnionWriter::new(e, k::Categorical, 1)?;
                w.field(k::Categorical::buckets, buckets, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for HeatmapScale {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use heatmap_scale as k;
        let (mut r, disc) = UnionReader::begin(d, "HeatmapScale")?;
        let v = match disc {
            k::Linear => Self::Linear {
                min: r.req(k::Linear::min, "min", ctx)?,
                max: r.req(k::Linear::max, "max", ctx)?,
                color_from: r.req(k::Linear::color_from, "color_from", ctx)?,
                color_to: r.req(k::Linear::color_to, "color_to", ctx)?,
            },
            k::Logarithmic => Self::Logarithmic {
                min: r.req(k::Logarithmic::min, "min", ctx)?,
                max: r.req(k::Logarithmic::max, "max", ctx)?,
                base: r.req(k::Logarithmic::base, "base", ctx)?,
            },
            k::Categorical => Self::Categorical {
                buckets: r.req_list(
                    k::Categorical::buckets,
                    HEATMAP_MAX_BUCKETS,
                    "buckets",
                    ctx,
                )?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// DatePresetResolve + DatePreset
// -----------------------------------------------------------------------------

/// How a `DatePreset` resolves to an actual date (catalog §1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatePresetResolve {
    Today,
    Yesterday,
    Last7Days,
    Last30Days,
    ThisMonth,
    LastMonth,
    Custom { offset_days: i32 },
}

wire_union_meta! {
    DatePresetResolve => date_preset_resolve {
        Today = 0 => "today",
        Yesterday = 1 => "yesterday",
        Last7Days = 2 => "last_7_days",
        Last30Days = 3 => "last_30_days",
        ThisMonth = 4 => "this_month",
        LastMonth = 5 => "last_month",
        Custom = 6 => "custom" {
            offset_days = 1: "i32",
        },
    }
}

impl<C> Encode<C> for DatePresetResolve {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use date_preset_resolve as k;
        match self {
            Self::Today => UnionWriter::new(e, k::Today, 0)?.end(),
            Self::Yesterday => UnionWriter::new(e, k::Yesterday, 0)?.end(),
            Self::Last7Days => UnionWriter::new(e, k::Last7Days, 0)?.end(),
            Self::Last30Days => UnionWriter::new(e, k::Last30Days, 0)?.end(),
            Self::ThisMonth => UnionWriter::new(e, k::ThisMonth, 0)?.end(),
            Self::LastMonth => UnionWriter::new(e, k::LastMonth, 0)?.end(),
            Self::Custom { offset_days } => {
                let mut w = UnionWriter::new(e, k::Custom, 1)?;
                w.field(k::Custom::offset_days, offset_days, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for DatePresetResolve {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use date_preset_resolve as k;
        let (mut r, disc) = UnionReader::begin(d, "DatePresetResolve")?;
        let v = match disc {
            k::Today => Self::Today,
            k::Yesterday => Self::Yesterday,
            k::Last7Days => Self::Last7Days,
            k::Last30Days => Self::Last30Days,
            k::ThisMonth => Self::ThisMonth,
            k::LastMonth => Self::LastMonth,
            k::Custom => Self::Custom {
                offset_days: r.req(k::Custom::offset_days, "offset_days", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Preset entry for a Date picker.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct DatePreset {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub label: BindRef,
    #[n(2)]
    pub resolve: DatePresetResolve,
}

#[cfg(test)]
mod tests_chunk_1_7b {
    use super::*;
    use crate::protocol::ui::component::{Component, FieldMap};
    use crate::protocol::ui::tokens::{
        ChartAxisScale, ChartLegendAlign, ChartLegendPosition, ChartSeriesStyle, ColumnRender,
        FileUploadStatus, FlexAlign, FlexJustify, SortDirection, Spacing, TextAlign,
    };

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

    fn ui_path(key: &str) -> StatePath {
        use crate::protocol::ui::bind::PathSegment;
        StatePath::new(vec![
            PathSegment::Key("__ui".into()),
            PathSegment::Key(key.into()),
        ])
    }

    fn sort_presets_roundtrip_and_rules(base: CollectionQuery) {
        use crate::protocol::ui::bind::PathSegment;
        let key = |field: &str, direction| QuerySortKey {
            field: field.into(),
            direction,
        };
        let with_presets = CollectionQuery {
            sort_presets: vec![
                QuerySortPreset {
                    id: "updated".into(),
                    sort: vec![key("updated_at", SortDirection::Desc)],
                },
                QuerySortPreset {
                    id: "pinned".into(),
                    sort: vec![
                        key("pinned", SortDirection::Desc),
                        key("updated_at", SortDirection::Desc),
                    ],
                },
            ],
            sort_preset_path: Some(ui_path("sort")),
            ..base
        };
        assert_eq!(with_presets.validate(), Ok(()));
        rt(with_presets.clone());
        let bytes = minicbor::to_vec(&with_presets).unwrap();
        assert_eq!(bytes[0], 0xa6, "keys 4 and 5 are written");
        rt(QuerySortPreset {
            id: "a".into(),
            sort: vec![key("t", SortDirection::Asc)],
        });

        let refused = [
            CollectionQuery {
                sort_preset_path: None,
                ..with_presets.clone()
            },
            CollectionQuery {
                sort_presets: vec![],
                ..with_presets.clone()
            },
            CollectionQuery {
                sort_preset_path: Some(StatePath::new(vec![PathSegment::Key("sort".into())])),
                ..with_presets.clone()
            },
            CollectionQuery {
                sort_presets: vec![with_presets.sort_presets[0].clone(); 2],
                ..with_presets.clone()
            },
            CollectionQuery {
                sort_presets: vec![QuerySortPreset {
                    id: "x".into(),
                    sort: vec![],
                }],
                ..with_presets.clone()
            },
            CollectionQuery {
                sort_presets: vec![QuerySortPreset {
                    id: "Bad Id".into(),
                    sort: vec![key("t", SortDirection::Asc)],
                }],
                ..with_presets.clone()
            },
            CollectionQuery {
                sort_presets: (0..=QUERY_MAX_SORT_PRESETS)
                    .map(|i| QuerySortPreset {
                        id: format!("p{i}"),
                        sort: vec![key("t", SortDirection::Asc)],
                    })
                    .collect(),
                ..with_presets
            },
        ];
        for q in refused {
            assert!(q.validate().is_err(), "{q:?}");
        }
    }

    fn empty_comp() -> Component {
        Component {
            tag: 0x0001,
            id: "r".into(),
            fields: FieldMap::default(),
            handlers: None,
            bind: None,
            a11y: None,
            visibility: None,
            test_id: None,
        }
    }

    #[test]
    fn dimension_token_all_variants_roundtrip() {
        rt(DimensionToken::Auto);
        rt(DimensionToken::Full);
        rt(DimensionToken::FitContent);
        rt(DimensionToken::Px { value: 42 });
        rt(DimensionToken::Vh { value: 80 });
        rt(DimensionToken::Vw { value: 50 });
        rt(DimensionToken::Fr { value: 2 });
        rt(DimensionToken::Percent { value: 75 });
        rt(DimensionToken::Spacing { value: Spacing::Md });
    }

    #[test]
    fn aspect_ratio_all_variants_roundtrip() {
        for r in [
            AspectRatio::R1To1,
            AspectRatio::R16To9,
            AspectRatio::R4To3,
            AspectRatio::R21To9,
            AspectRatio::R3To2,
            AspectRatio::R2To1,
            AspectRatio::R9To16,
            AspectRatio::R3To4,
        ] {
            rt(r);
        }
        rt(AspectRatio::Custom { ratio: 1.618 });
    }

    #[test]
    fn table_column_width_variants_roundtrip() {
        rt(TableColumnWidth::Auto);
        rt(TableColumnWidth::MinContent);
        rt(TableColumnWidth::MaxContent);
        rt(TableColumnWidth::Px { value: 200 });
        rt(TableColumnWidth::Fr { value: 1 });
    }

    #[test]
    fn heatmap_scale_variants_roundtrip() {
        rt(HeatmapScale::Linear {
            min: 0.0,
            max: 100.0,
            color_from: Tone::Info,
            color_to: Tone::Critical,
        });
        rt(HeatmapScale::Logarithmic {
            min: 1.0,
            max: 1000.0,
            base: 10.0,
        });
        rt(HeatmapScale::Categorical {
            buckets: vec![HeatmapBucket {
                threshold: 50.0,
                tone: Tone::Warning,
                label: None,
            }],
        });
    }

    #[test]
    fn date_preset_resolve_variants_roundtrip() {
        for r in [
            DatePresetResolve::Today,
            DatePresetResolve::Yesterday,
            DatePresetResolve::Last7Days,
            DatePresetResolve::Last30Days,
            DatePresetResolve::ThisMonth,
            DatePresetResolve::LastMonth,
        ] {
            rt(r);
        }
        rt(DatePresetResolve::Custom { offset_days: -7 });
    }

    #[test]
    fn simple_struct_smoke_roundtrips() {
        use crate::protocol::ui::bind::PathSegment;
        use crate::protocol::value::Value;

        rt(RadioOption {
            value: SelectValue::Text("a".into()),
            label: BindRef::Literal(Value::Text("A".into())),
            hint: None,
            disabled: false,
        });
        rt(SliderMark {
            value: 50.0,
            label: None,
        });
        rt(KvItem {
            label: BindRef::Literal(Value::Text("L".into())),
            value: BindRef::Literal(Value::U64(1)),
            hint: None,
            icon: None,
            action_id: None,
            format: None,
        });
        rt(StepDef {
            id: "s1".into(),
            label: BindRef::Literal(Value::Text("Step".into())),
            optional: false,
            status: None,
            description: None,
        });
        rt(AccordionItem {
            id: "a".into(),
            header: empty_comp(),
            body: vec![empty_comp()],
            default_expanded: true,
        });
        rt(InboxItem {
            id: "i".into(),
            ts_ms: 1,
            read: false,
            title: BindRef::Literal(Value::Text("T".into())),
            preview: None,
            avatar: None,
            badge: None,
            action_id: "open".into(),
        });
        rt(MapMarker {
            id: "m".into(),
            lat: 52.0,
            lng: 21.0,
            icon: None,
            label: None,
            tone: None,
            popup_content: None,
        });
        rt(TableColumn {
            id: "c1".into(),
            header: BindRef::Literal(Value::Text("Name".into())),
            field_path: vec![PathSegment::Key("name".into())],
            width: TableColumnWidth::Auto,
            render: ColumnRender::Text,
            format: None,
            align: Some(TextAlign::Start),
            sortable: true,
            hidden_by_default: false,
            sticky_left: true,
            template_id: None,
        });
        let custom = TableColumn {
            id: "c2".into(),
            header: BindRef::Literal(Value::Text("Note".into())),
            field_path: vec![PathSegment::Key("note".into())],
            width: TableColumnWidth::Auto,
            render: ColumnRender::CustomTemplate,
            format: None,
            align: None,
            sortable: false,
            hidden_by_default: false,
            sticky_left: false,
            template_id: Some("note_cell".into()),
        };
        assert_eq!(custom.validate_template(), Ok(()));
        rt(custom.clone());
        assert!(TableColumn {
            template_id: None,
            ..custom.clone()
        }
        .validate_template()
        .is_err());
        assert!(TableColumn {
            render: ColumnRender::Text,
            ..custom
        }
        .validate_template()
        .is_err());
        rt(I18nArg {
            name: "count".into(),
            value: BindRef::Literal(Value::U64(3)),
        });
        let query = CollectionQuery {
            conditions: vec![QueryCondition {
                field: "tags".into(),
                op: super::super::tokens::QueryOp::Contains,
                value: BindRef::Literal(Value::Text("pilne".into())),
            }],
            sort: vec![QuerySortKey {
                field: "title".into(),
                direction: super::super::tokens::SortDirection::Asc,
            }],
            text_fields: vec!["title".into()],
            text: Some(BindRef::Literal(Value::Text("żółw".into()))),
            sort_presets: vec![],
            sort_preset_path: None,
        };
        assert_eq!(query.validate(), Ok(()));
        rt(query.clone());
        // Without presets only keys 0-3 are written (N2 bytes).
        let plain = minicbor::to_vec(&query).unwrap();
        assert_eq!(plain[0], 0xa4);
        assert!(CollectionQuery {
            text_fields: vec![],
            ..query.clone()
        }
        .validate()
        .is_err());
        assert!(CollectionQuery {
            conditions: vec![QueryCondition {
                field: "x".into(),
                op: super::super::tokens::QueryOp::Eq,
                value: BindRef::I18n {
                    key: "k".into(),
                    args: vec![],
                },
            }],
            ..query.clone()
        }
        .validate()
        .is_err());
        let subtree = |root: &str| CollectionQuery {
            conditions: vec![QueryCondition {
                field: "folder_id".into(),
                op: super::super::tokens::QueryOp::In,
                value: BindRef::CollectionField {
                    collection_id: "folders".into(),
                    id_path: StatePath {
                        segments: vec![
                            super::super::bind::PathSegment::Key(root.into()),
                            super::super::bind::PathSegment::Key("folder".into()),
                        ],
                    },
                    field: "subtree".into(),
                },
            }],
            ..query.clone()
        };
        assert!(subtree("__ui").validate().is_ok());
        assert!(subtree("__item").validate().is_err());
        sort_presets_roundtrip_and_rules(query);
        rt(ChartSeries {
            id: "s".into(),
            name: BindRef::Literal(Value::Text("X".into())),
            data_path: StatePath::default(),
            tone: None,
            style: ChartSeriesStyle::Solid,
            show_in_legend: true,
        });
        rt(ChartAxis {
            label: None,
            format: None,
            min: None,
            max: None,
            ticks: None,
            scale: ChartAxisScale::Linear,
        });
        rt(ChartLegend {
            position: ChartLegendPosition::Bottom,
            alignment: ChartLegendAlign::Center,
        });
        rt(ChartTooltip {
            enabled: true,
            format: None,
        });
        rt(GridChild {
            component: empty_comp(),
            col_span: 1,
            row_span: 1,
            col_start: None,
            row_start: None,
            align_self: Some(FlexAlign::Center),
            justify_self: Some(FlexJustify::SpaceBetween),
        });
        rt(FileMeta {
            id: "f".into(),
            name: "x.txt".into(),
            size_bytes: 100,
            mime: "text/plain".into(),
            ts_ms: 0,
            upload_progress: 0.5,
            status: FileUploadStatus::Uploading,
            signed_url_ref: None,
            error_message: None,
        });
        rt(DatePreset {
            id: "today".into(),
            label: BindRef::Literal(Value::Text("Today".into())),
            resolve: DatePresetResolve::Today,
        });
        rt(RangePreset {
            id: "wk".into(),
            label: BindRef::Literal(Value::Text("Week".into())),
            range: RangePresetRange {
                from_offset_days: -7,
                to_offset_days: 0,
            },
        });
        rt(TableSort {
            column_id: "name".into(),
            direction: SortDirection::Asc,
        });
    }
}

#[cfg(test)]
mod tests_accordion_nontrivial {
    use super::*;
    use crate::protocol::ui::a11y::{Accessibility, EventKind};
    use crate::protocol::ui::bind::{BindSpec, PathSegment, StatePath};
    use crate::protocol::ui::component::{Component, FieldMap, HandlerMap, TestId};
    use crate::protocol::ui::handler::{Handler, LocalAction};
    use crate::protocol::value::Value;

    #[test]
    fn accordion_item_with_populated_component_roundtrip() {
        let header = Component {
            tag: 0x0002, // SectionHeader
            id: "h1".into(),
            fields: FieldMap(vec![(0, Value::Text("Settings".into()))]),
            handlers: Some(HandlerMap(vec![(
                EventKind::Click,
                Handler::Local(LocalAction::Focus {
                    component_id: "input1".into(),
                }),
            )])),
            bind: Some(BindSpec::Show {
                path: StatePath::new(vec![PathSegment::Key("expanded".into())]),
                negate: false,
            }),
            a11y: Some(Accessibility {
                role: Some("region".into()),
                ..Default::default()
            }),
            visibility: None,
            test_id: Some(TestId::new("section-1").unwrap()),
        };
        let body_child = Component {
            tag: 0x0203, // Paragraph
            id: "b1".into(),
            fields: FieldMap(vec![(0, Value::Text("body line".into()))]),
            handlers: None,
            bind: None,
            a11y: None,
            visibility: None,
            test_id: None,
        };
        let item = AccordionItem {
            id: "acc1".into(),
            header,
            body: vec![body_child],
            default_expanded: true,
        };
        let mut b1 = Vec::new();
        minicbor::encode(&item, &mut b1).unwrap();
        let d: AccordionItem = minicbor::decode(&b1).unwrap();
        assert_eq!(d, item);
        let mut b2 = Vec::new();
        minicbor::encode(&d, &mut b2).unwrap();
        assert_eq!(b1, b2);
    }
}

// -----------------------------------------------------------------------------
// InlineChip - non-interactive Chip form used in fields like Header.meta_chips
// -----------------------------------------------------------------------------

/// Inline Chip structure used as a field in other inline struct types
/// (e.g. `Header.meta_chips`). Pure data - NO tag/id/handlers. For an
/// interactive Chip with click/remove handlers use the Component-form
/// (tag `0x020B`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct InlineChip {
    #[n(0)]
    pub variant: super::tokens::ChipVariant,
    #[n(1)]
    pub tone: Tone,
    #[n(2)]
    pub label: BindRef,
    #[n(3)]
    pub icon: Option<IconRef>,
    #[n(4)]
    pub avatar: Option<AvatarRef>,
    #[n(5)]
    pub selected: Option<BindRef>,
    #[n(6)]
    pub removable: bool,
}

// -----------------------------------------------------------------------------
// BorderToken - discriminated union (catalog §1.5).
// -----------------------------------------------------------------------------

/// Border style token (catalog §1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderToken {
    None,
    Hairline,
    Thin,
    Strong,
    Accent { tone: Tone },
}

wire_union_meta! {
    BorderToken => border_token {
        None = 0 => "none",
        Hairline = 1 => "hairline",
        Thin = 2 => "thin",
        Strong = 3 => "strong",
        Accent = 4 => "accent" {
            tone = 1: "Enum<Tone>",
        },
    }
}

impl<C> Encode<C> for BorderToken {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use border_token as k;
        match self {
            Self::None => UnionWriter::new(e, k::None, 0)?.end(),
            Self::Hairline => UnionWriter::new(e, k::Hairline, 0)?.end(),
            Self::Thin => UnionWriter::new(e, k::Thin, 0)?.end(),
            Self::Strong => UnionWriter::new(e, k::Strong, 0)?.end(),
            Self::Accent { tone } => {
                let mut w = UnionWriter::new(e, k::Accent, 1)?;
                w.field(k::Accent::tone, tone, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for BorderToken {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use border_token as k;
        let (mut r, disc) = UnionReader::begin(d, "BorderToken")?;
        let v = match disc {
            k::None => Self::None,
            k::Hairline => Self::Hairline,
            k::Thin => Self::Thin,
            k::Strong => Self::Strong,
            k::Accent => Self::Accent {
                tone: r.req(k::Accent::tone, "tone", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// SplitSize - discriminated union (catalog §3 0x0105 Split).
// -----------------------------------------------------------------------------

/// Primary-pane size for `Split` layout (catalog §3 0x0105).
///
/// `Percent.value` MUST be finite (no NaN/Inf) and within `0.0..=100.0`.
/// Both encode and decode enforce this.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SplitSize {
    Auto,
    Px { value: u32 },
    Percent { value: f64 },
}

fn validate_split_percent(value: f64) -> Result<(), &'static str> {
    if !value.is_finite() {
        return Err("SplitSize.percent value must be finite (no NaN/Inf)");
    }
    if !super::limits::admits("SplitSize", "Percent", "value", value) {
        return Err("SplitSize.percent value out of range 0.0..=100.0");
    }
    Ok(())
}

wire_union_meta! {
    SplitSize => split_size {
        Auto = 0 => "auto",
        Px = 1 => "px" {
            value = 1: "u32",
        },
        Percent = 2 => "percent" {
            value = 1: "f64",
        },
    }
}

impl<C> Encode<C> for SplitSize {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use split_size as k;
        match self {
            Self::Auto => UnionWriter::new(e, k::Auto, 0)?.end(),
            Self::Px { value } => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
            Self::Percent { value } => {
                validate_split_percent(*value).map_err(EncodeError::message)?;
                let mut w = UnionWriter::new(e, k::Percent, 1)?;
                w.field(k::Percent::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for SplitSize {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use split_size as k;
        let (mut r, disc) = UnionReader::begin(d, "SplitSize")?;
        let v = match disc {
            k::Auto => Self::Auto,
            k::Px => Self::Px {
                value: r.req(k::Px::value, "value", ctx)?,
            },
            k::Percent => Self::Percent {
                value: r.req(k::Percent::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        if let Self::Percent { value } = v {
            validate_split_percent(value).map_err(DecodeError::message)?;
        }
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// GridCol - discriminated union (catalog §3 0x0102 Grid).
// -----------------------------------------------------------------------------

/// Single-column track sizing (catalog §3 0x0102 Grid GridCol).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridCol {
    Auto,
    Fill,
    MinContent,
    MaxContent,
    Fr { value: u8 },
    Px { value: u32 },
}

wire_union_meta! {
    GridCol => grid_col {
        Auto = 0 => "auto",
        Fill = 1 => "fill",
        MinContent = 2 => "min_content",
        MaxContent = 3 => "max_content",
        Fr = 4 => "fr" {
            value = 1: "u8",
        },
        Px = 5 => "px" {
            value = 1: "u32",
        },
    }
}

impl<C> Encode<C> for GridCol {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use grid_col as k;
        match self {
            Self::Auto => UnionWriter::new(e, k::Auto, 0)?.end(),
            Self::Fill => UnionWriter::new(e, k::Fill, 0)?.end(),
            Self::MinContent => UnionWriter::new(e, k::MinContent, 0)?.end(),
            Self::MaxContent => UnionWriter::new(e, k::MaxContent, 0)?.end(),
            Self::Fr { value } => {
                let mut w = UnionWriter::new(e, k::Fr, 1)?;
                w.field(k::Fr::value, value, ctx)?;
                w.end()
            }
            Self::Px { value } => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for GridCol {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use grid_col as k;
        let (mut r, disc) = UnionReader::begin(d, "GridCol")?;
        let v = match disc {
            k::Auto => Self::Auto,
            k::Fill => Self::Fill,
            k::MinContent => Self::MinContent,
            k::MaxContent => Self::MaxContent,
            k::Fr => Self::Fr {
                value: r.req(k::Fr::value, "value", ctx)?,
            },
            k::Px => Self::Px {
                value: r.req(k::Px::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// GridTrack - discriminated union (catalog §3 0x0102 Grid).
// -----------------------------------------------------------------------------

/// Column-track spec for `Grid` (catalog §3 0x0102).
#[derive(Debug, Clone, PartialEq)]
pub enum GridTrack {
    Equal { count: u8 },
    Explicit { cols: Vec<GridCol> },
}

wire_union_meta! {
    GridTrack => grid_track {
        Equal = 0 => "equal" {
            count = 1: "u8",
        },
        Explicit = 1 => "explicit" {
            cols = 1: "Array<Inline<GridCol>>",
        },
    }
}

impl<C> Encode<C> for GridTrack {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use grid_track as k;
        match self {
            Self::Equal { count } => {
                let mut w = UnionWriter::new(e, k::Equal, 1)?;
                w.field(k::Equal::count, count, ctx)?;
                w.end()
            }
            Self::Explicit { cols } => {
                let mut w = UnionWriter::new(e, k::Explicit, 1)?;
                w.field(k::Explicit::cols, cols, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for GridTrack {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use grid_track as k;
        let (mut r, disc) = UnionReader::begin(d, "GridTrack")?;
        let v = match disc {
            k::Equal => Self::Equal {
                count: r.req(k::Equal::count, "count", ctx)?,
            },
            k::Explicit => Self::Explicit {
                cols: r.req_list(k::Explicit::cols, GRID_MAX_COLUMNS, "cols", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// LogEvent - inline struct for VirtualizedLog (catalog §8 0x0611).
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// SpaceValue / RadiusValue - discriminated unions (catalog §1.5 BoxStyle).
// -----------------------------------------------------------------------------

/// Spacing value for `BoxStyle` margins/paddings: semantic `Spacing` token or
/// a raw pixel count. Wire: `{kind:"token", value: Spacing}` /
/// `{kind:"px", value: u16}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceValue {
    Token { value: super::tokens::Spacing },
    Px { value: u16 },
}

wire_union_meta! {
    SpaceValue => space_value {
        Token = 0 => "token" {
            value = 1: "Enum<Spacing>",
        },
        Px = 1 => "px" {
            value = 1: "u16",
        },
    }
}

impl<C> Encode<C> for SpaceValue {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use space_value as k;
        match self {
            Self::Token { value } => {
                let mut w = UnionWriter::new(e, k::Token, 1)?;
                w.field(k::Token::value, value, ctx)?;
                w.end()
            }
            Self::Px { value } => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for SpaceValue {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use space_value as k;
        let (mut r, disc) = UnionReader::begin(d, "SpaceValue")?;
        let v = match disc {
            k::Token => Self::Token {
                value: r.req(k::Token::value, "value", ctx)?,
            },
            k::Px => Self::Px {
                value: r.req(k::Px::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

impl From<super::tokens::Spacing> for SpaceValue {
    fn from(value: super::tokens::Spacing) -> Self {
        SpaceValue::Token { value }
    }
}

impl From<u16> for SpaceValue {
    fn from(value: u16) -> Self {
        SpaceValue::Px { value }
    }
}

/// Corner radius value for `BoxStyle`: semantic `RadiusToken` or raw pixels.
/// Wire: `{kind:"token", value: RadiusToken}` / `{kind:"px", value: u16}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadiusValue {
    Token { value: super::tokens::RadiusToken },
    Px { value: u16 },
}

wire_union_meta! {
    RadiusValue => radius_value {
        Token = 0 => "token" {
            value = 1: "Enum<RadiusToken>",
        },
        Px = 1 => "px" {
            value = 1: "u16",
        },
    }
}

impl<C> Encode<C> for RadiusValue {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use radius_value as k;
        match self {
            Self::Token { value } => {
                let mut w = UnionWriter::new(e, k::Token, 1)?;
                w.field(k::Token::value, value, ctx)?;
                w.end()
            }
            Self::Px { value } => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for RadiusValue {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use radius_value as k;
        let (mut r, disc) = UnionReader::begin(d, "RadiusValue")?;
        let v = match disc {
            k::Token => Self::Token {
                value: r.req(k::Token::value, "value", ctx)?,
            },
            k::Px => Self::Px {
                value: r.req(k::Px::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

impl From<super::tokens::RadiusToken> for RadiusValue {
    fn from(value: super::tokens::RadiusToken) -> Self {
        RadiusValue::Token { value }
    }
}

impl From<u16> for RadiusValue {
    fn from(value: u16) -> Self {
        RadiusValue::Px { value }
    }
}

/// Container-width threshold for a `ResponsiveRule`: a semantic `Breakpoint`
/// token or a raw pixel width measured against the CONTAINER (not the viewport).
/// Wire: `{kind:"token", value: Breakpoint}` / `{kind:"px", value: u16}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerWidth {
    Token(super::tokens::Breakpoint),
    Px(u16),
}

wire_union_meta! {
    ContainerWidth => container_width {
        Token = 0 => "token" {
            value = 1: "Enum<Breakpoint>",
        },
        Px = 1 => "px" {
            value = 1: "u16",
        },
    }
}

impl<C> Encode<C> for ContainerWidth {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use container_width as k;
        match self {
            Self::Token(value) => {
                let mut w = UnionWriter::new(e, k::Token, 1)?;
                w.field(k::Token::value, value, ctx)?;
                w.end()
            }
            Self::Px(value) => {
                let mut w = UnionWriter::new(e, k::Px, 1)?;
                w.field(k::Px::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for ContainerWidth {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use container_width as k;
        let (mut r, disc) = UnionReader::begin(d, "ContainerWidth")?;
        let v = match disc {
            k::Token => Self::Token(r.req(k::Token::value, "value", ctx)?),
            k::Px => Self::Px(r.req(k::Px::value, "value", ctx)?),
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

impl From<super::tokens::Breakpoint> for ContainerWidth {
    fn from(value: super::tokens::Breakpoint) -> Self {
        ContainerWidth::Token(value)
    }
}

impl From<u16> for ContainerWidth {
    fn from(value: u16) -> Self {
        ContainerWidth::Px(value)
    }
}

// -----------------------------------------------------------------------------
// BoxStyle - generic container styling (catalog §1.5).
// -----------------------------------------------------------------------------

/// One border edge: width in px + semantic color token + line style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct BorderSide {
    #[n(0)]
    pub width_px: u8,
    #[n(1)]
    pub color: super::tokens::BorderColor,
    #[n(2)]
    pub style: super::tokens::BorderLineStyle,
}

impl BorderSide {
    pub fn new(width_px: u8, color: super::tokens::BorderColor) -> Self {
        Self {
            width_px,
            color,
            style: super::tokens::BorderLineStyle::Solid,
        }
    }
}

/// Per-edge spacing values (margin / padding). Absent edge = renderer leaves
/// the container default untouched. `all`/`x`/`y` shorthands are resolved by
/// SDK builders into explicit edges - the wire carries edges only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct EdgeValues {
    #[n(0)]
    pub top: Option<SpaceValue>,
    #[n(1)]
    pub right: Option<SpaceValue>,
    #[n(2)]
    pub bottom: Option<SpaceValue>,
    #[n(3)]
    pub left: Option<SpaceValue>,
}

impl EdgeValues {
    pub fn all(v: impl Into<SpaceValue>) -> Self {
        let v = v.into();
        Self {
            top: Some(v),
            right: Some(v),
            bottom: Some(v),
            left: Some(v),
        }
    }

    pub fn x(v: impl Into<SpaceValue>) -> Self {
        let v = v.into();
        Self {
            left: Some(v),
            right: Some(v),
            ..Self::default()
        }
    }

    pub fn y(v: impl Into<SpaceValue>) -> Self {
        let v = v.into();
        Self {
            top: Some(v),
            bottom: Some(v),
            ..Self::default()
        }
    }
}

/// Per-edge border sides. Absent edge = no border on that edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct BorderEdges {
    #[n(0)]
    pub top: Option<BorderSide>,
    #[n(1)]
    pub right: Option<BorderSide>,
    #[n(2)]
    pub bottom: Option<BorderSide>,
    #[n(3)]
    pub left: Option<BorderSide>,
}

impl BorderEdges {
    pub fn all(side: BorderSide) -> Self {
        Self {
            top: Some(side),
            right: Some(side),
            bottom: Some(side),
            left: Some(side),
        }
    }
}

/// Per-corner radius values. Absent corner = container default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CornerValues {
    #[n(0)]
    pub top_left: Option<RadiusValue>,
    #[n(1)]
    pub top_right: Option<RadiusValue>,
    #[n(2)]
    pub bottom_right: Option<RadiusValue>,
    #[n(3)]
    pub bottom_left: Option<RadiusValue>,
}

impl CornerValues {
    pub fn all(v: impl Into<RadiusValue>) -> Self {
        let v = v.into();
        Self {
            top_left: Some(v),
            top_right: Some(v),
            bottom_right: Some(v),
            bottom_left: Some(v),
        }
    }
}

/// Shared container styling (catalog §1.5): margins, paddings, borders,
/// background, radii, dimensions and overflow - HTML-like box control without
/// raw CSS. Every field optional; `None` keeps the container's own defaults.
/// Attached to layout containers via their `style` field; renderer applies it
/// on top of the container's token-level fields.
#[derive(Debug, Clone, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct BoxStyle {
    #[n(0)]
    pub margin: Option<EdgeValues>,
    #[n(1)]
    pub padding: Option<EdgeValues>,
    #[n(2)]
    pub border: Option<BorderEdges>,
    #[n(3)]
    pub background: Option<super::tokens::BackgroundToken>,
    #[n(4)]
    pub radius: Option<CornerValues>,
    #[n(5)]
    pub width: Option<DimensionToken>,
    #[n(6)]
    pub height: Option<DimensionToken>,
    #[n(7)]
    pub min_width: Option<DimensionToken>,
    #[n(8)]
    pub min_height: Option<DimensionToken>,
    #[n(9)]
    pub max_width: Option<DimensionToken>,
    #[n(10)]
    pub max_height: Option<DimensionToken>,
    #[n(11)]
    pub overflow_x: Option<super::tokens::Overflow>,
    #[n(12)]
    pub overflow_y: Option<super::tokens::Overflow>,
    #[n(13)]
    pub shadow: Option<super::tokens::ShadowToken>,
}

impl BoxStyle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn margin(mut self, edges: EdgeValues) -> Self {
        self.margin = Some(edges);
        self
    }

    pub fn margin_all(self, v: impl Into<SpaceValue>) -> Self {
        self.margin(EdgeValues::all(v))
    }

    pub fn margin_x(self, v: impl Into<SpaceValue>) -> Self {
        self.margin(EdgeValues::x(v))
    }

    pub fn margin_y(self, v: impl Into<SpaceValue>) -> Self {
        self.margin(EdgeValues::y(v))
    }

    pub fn padding(mut self, edges: EdgeValues) -> Self {
        self.padding = Some(edges);
        self
    }

    pub fn padding_all(self, v: impl Into<SpaceValue>) -> Self {
        self.padding(EdgeValues::all(v))
    }

    pub fn padding_x(self, v: impl Into<SpaceValue>) -> Self {
        self.padding(EdgeValues::x(v))
    }

    pub fn padding_y(self, v: impl Into<SpaceValue>) -> Self {
        self.padding(EdgeValues::y(v))
    }

    pub fn border(mut self, width_px: u8, color: super::tokens::BorderColor) -> Self {
        self.border = Some(BorderEdges::all(BorderSide::new(width_px, color)));
        self
    }

    pub fn border_edges(mut self, edges: BorderEdges) -> Self {
        self.border = Some(edges);
        self
    }

    pub fn bg(mut self, token: super::tokens::BackgroundToken) -> Self {
        self.background = Some(token);
        self
    }

    pub fn radius(mut self, v: impl Into<RadiusValue>) -> Self {
        self.radius = Some(CornerValues::all(v));
        self
    }

    pub fn radius_corners(mut self, corners: CornerValues) -> Self {
        self.radius = Some(corners);
        self
    }

    pub fn width(mut self, v: DimensionToken) -> Self {
        self.width = Some(v);
        self
    }

    pub fn height(mut self, v: DimensionToken) -> Self {
        self.height = Some(v);
        self
    }

    pub fn min_width(mut self, v: DimensionToken) -> Self {
        self.min_width = Some(v);
        self
    }

    pub fn min_height(mut self, v: DimensionToken) -> Self {
        self.min_height = Some(v);
        self
    }

    pub fn max_width(mut self, v: DimensionToken) -> Self {
        self.max_width = Some(v);
        self
    }

    pub fn max_height(mut self, v: DimensionToken) -> Self {
        self.max_height = Some(v);
        self
    }

    pub fn overflow(mut self, v: super::tokens::Overflow) -> Self {
        self.overflow_x = Some(v);
        self.overflow_y = Some(v);
        self
    }

    pub fn overflow_x(mut self, v: super::tokens::Overflow) -> Self {
        self.overflow_x = Some(v);
        self
    }

    pub fn overflow_y(mut self, v: super::tokens::Overflow) -> Self {
        self.overflow_y = Some(v);
        self
    }

    pub fn shadow(mut self, v: super::tokens::ShadowToken) -> Self {
        self.shadow = Some(v);
        self
    }
}

/// Short leading text of a chip in its own tone, e.g. the "#" of a tag in
/// the tag colour before a neutral name. `text` is 1-8 bytes (`limits.rs`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ChipPrefix {
    #[n(0)]
    pub text: String,
    #[n(1)]
    pub tone: Option<super::tokens::Tone>,
}

impl ChipPrefix {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !super::limits::admits("ChipPrefix", "", "text", self.text.len() as f64) {
            return Err("ChipPrefix: text must be 1..=8 bytes");
        }
        Ok(())
    }
}

/// One responsive override applied when the CONTAINER's own width is `<=
/// max_width`. Addon declares layout adaptation semantically (container-query
/// style) instead of shipping media-query CSS. Every override field is optional;
/// `None` leaves the base layout value untouched at that breakpoint. Multiple
/// rules on a container are evaluated smallest-`max_width`-first by the renderer.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ResponsiveRule {
    #[n(0)]
    pub max_width: ContainerWidth,
    #[n(1)]
    pub direction: Option<super::tokens::FlexDirection>,
    #[n(2)]
    pub gap: Option<super::tokens::Spacing>,
    #[n(3)]
    pub align: Option<super::tokens::FlexAlign>,
    #[n(4)]
    pub justify: Option<super::tokens::FlexJustify>,
    #[n(5)]
    pub padding: Option<EdgeValues>,
    #[n(6)]
    pub min_height: Option<DimensionToken>,
    #[n(7)]
    pub order: Option<i32>,
    #[n(8)]
    pub hidden: Option<bool>,
    /// Width override below the threshold (e.g. a fixed side panel going
    /// full-width once the row stacks into a column).
    #[n(9)]
    pub width: Option<DimensionToken>,
    /// Below the threshold the container shows only while the state value at
    /// this path is truthy (one zone of a narrow layout at a time).
    #[n(10)]
    pub hidden_unless: Option<StatePath>,
    /// Below the threshold the container leaves the flow and becomes a
    /// bottom sheet of this height (a phone's context panel).
    #[n(11)]
    pub sheet: Option<super::tokens::SheetDetent>,
    /// Below the threshold the container's children wrap onto further lines
    /// instead of staying one row. A row that hides children by
    /// `Box.collapse_priority` on a wide screen shows all of them wrapped on
    /// a phone.
    #[n(12)]
    pub wrap: Option<bool>,
}

impl ResponsiveRule {
    /// New rule keyed on the container width threshold; all overrides start unset.
    pub fn at(max_width: impl Into<ContainerWidth>) -> Self {
        Self {
            max_width: max_width.into(),
            direction: None,
            gap: None,
            align: None,
            justify: None,
            padding: None,
            min_height: None,
            order: None,
            hidden: None,
            width: None,
            hidden_unless: None,
            sheet: None,
            wrap: None,
        }
    }

    pub fn direction(mut self, v: super::tokens::FlexDirection) -> Self {
        self.direction = Some(v);
        self
    }

    pub fn gap(mut self, v: super::tokens::Spacing) -> Self {
        self.gap = Some(v);
        self
    }

    pub fn align(mut self, v: super::tokens::FlexAlign) -> Self {
        self.align = Some(v);
        self
    }

    pub fn justify(mut self, v: super::tokens::FlexJustify) -> Self {
        self.justify = Some(v);
        self
    }

    pub fn padding(mut self, v: EdgeValues) -> Self {
        self.padding = Some(v);
        self
    }

    pub fn min_height(mut self, v: DimensionToken) -> Self {
        self.min_height = Some(v);
        self
    }

    pub fn order(mut self, v: i32) -> Self {
        self.order = Some(v);
        self
    }

    pub fn hidden(mut self, v: bool) -> Self {
        self.hidden = Some(v);
        self
    }

    pub fn width(mut self, v: DimensionToken) -> Self {
        self.width = Some(v);
        self
    }

    pub fn hidden_unless(mut self, v: StatePath) -> Self {
        self.hidden_unless = Some(v);
        self
    }

    pub fn sheet(mut self, v: super::tokens::SheetDetent) -> Self {
        self.sheet = Some(v);
        self
    }

    pub fn wrap(mut self, v: bool) -> Self {
        self.wrap = Some(v);
        self
    }
}

#[cfg(test)]
mod tests_box_style {
    use super::*;
    use crate::protocol::ui::tokens::{
        BackgroundToken, BorderColor, BorderLineStyle, Breakpoint, FlexAlign, FlexDirection,
        FlexJustify, Overflow, RadiusToken, ShadowToken, Spacing,
    };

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

    #[test]
    fn space_value_variants_roundtrip() {
        rt(SpaceValue::Token { value: Spacing::Md });
        rt(SpaceValue::Px { value: 0 });
        rt(SpaceValue::Px { value: 65535 });
    }

    #[test]
    fn radius_value_variants_roundtrip() {
        rt(RadiusValue::Token {
            value: RadiusToken::Pill,
        });
        rt(RadiusValue::Px { value: 6 });
    }

    #[test]
    fn border_side_and_edges_roundtrip() {
        let side = BorderSide {
            width_px: 2,
            color: BorderColor::Accent,
            style: BorderLineStyle::Dashed,
        };
        rt(side);
        rt(BorderEdges::all(side));
        rt(BorderEdges {
            bottom: Some(side),
            ..BorderEdges::default()
        });
    }

    #[test]
    fn edge_and_corner_values_roundtrip() {
        rt(EdgeValues::all(Spacing::Lg));
        rt(EdgeValues::x(SpaceValue::Px { value: 12 }));
        rt(EdgeValues::y(Spacing::Sm));
        rt(CornerValues::all(RadiusToken::Md));
        rt(CornerValues {
            top_left: Some(RadiusValue::Px { value: 4 }),
            ..CornerValues::default()
        });
    }

    #[test]
    fn box_style_empty_and_full_roundtrip() {
        rt(BoxStyle::default());
        rt(BoxStyle::new()
            .margin_y(Spacing::Md)
            .padding_all(12u16)
            .border(1, BorderColor::Default)
            .bg(BackgroundToken::Subtle)
            .radius(RadiusToken::Lg)
            .width(DimensionToken::Full)
            .height(DimensionToken::Px { value: 240 })
            .min_width(DimensionToken::Px { value: 100 })
            .max_height(DimensionToken::Percent { value: 80 })
            .overflow_y(Overflow::Auto)
            .shadow(ShadowToken::AccentGlow));
    }

    #[test]
    fn box_style_builder_shorthands_resolve_edges() {
        let s = BoxStyle::new().margin_x(Spacing::Sm).padding_all(8u16);
        let m = s.margin.unwrap();
        assert_eq!(m.left, Some(SpaceValue::Token { value: Spacing::Sm }));
        assert_eq!(m.right, Some(SpaceValue::Token { value: Spacing::Sm }));
        assert_eq!(m.top, None);
        assert_eq!(m.bottom, None);
        let p = s.padding.unwrap();
        assert_eq!(p.top, Some(SpaceValue::Px { value: 8 }));
        assert_eq!(p.bottom, Some(SpaceValue::Px { value: 8 }));
    }

    #[test]
    fn container_width_variants_roundtrip() {
        rt(ContainerWidth::Token(Breakpoint::Md));
        rt(ContainerWidth::Px(460));
        rt(ContainerWidth::Px(680));
    }

    #[test]
    fn responsive_rule_full_roundtrip() {
        rt(ResponsiveRule::at(460u16)
            .direction(FlexDirection::Column)
            .gap(Spacing::Sm)
            .align(FlexAlign::Start)
            .justify(FlexJustify::SpaceBetween)
            .padding(EdgeValues::all(Spacing::Md))
            .min_height(DimensionToken::Px { value: 120 })
            .order(-1)
            .hidden(true)
            .wrap(true));
    }

    #[test]
    fn responsive_rule_minimal_roundtrip() {
        rt(ResponsiveRule::at(Breakpoint::Sm));
    }
}

/// One entry in a `VirtualizedLog.events_path` stream (catalog §8 0x0611).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LogEvent {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub ts_ms: i64,
    #[n(2)]
    pub level: super::tokens::LogLevel,
    #[n(3)]
    pub source: Option<String>,
    #[n(4)]
    pub message: BindRef,
    #[n(5)]
    pub details: Option<crate::protocol::control::CborMap>,
    #[n(6)]
    pub trace_id: Option<String>,
}
