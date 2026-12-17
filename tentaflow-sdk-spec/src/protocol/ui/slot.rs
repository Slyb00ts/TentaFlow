// =============================================================================
// File: protocol/ui/slot.rs - SlotDecl + slot enums + StateEntry (§6.2)
// Purpose: PanelShell's slot declarations, default-state/cache/visibility
// policies, and the tuple (path, value) used for initial_state and
// state_overlay arrays.
// =============================================================================

use crate::protocol::wire_union::{UnionReader, UnionWriter};
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::value::Value;

use super::bind::StatePath;
use super::component::Component;

wire_enum! {
    /// Slot role hint that guides the renderer.
    pub enum SlotSemantics {
        MainContent = 0 => "main_content",
        Modal = 1 => "modal",
        Drawer = 2 => "drawer",
        Toast = 3 => "toast",
        SidePanel = 4 => "side_panel",
        TabPane = 5 => "tab_pane",
        Popover = 6 => "popover",
        Custom = 7 => "custom",
    }
}

wire_enum! {
    /// Who fills a slot: the addon through Core (`server`, the default when
    /// `SlotDecl.owner` is absent) or the addon's client module in the
    /// browser (`client`).
    pub enum SlotOwner {
        Server = 0 => "server",
        Client = 1 => "client",
    }
}

/// Initial content of a slot before the addon sends its first SlotContent.
#[derive(Debug, Clone, PartialEq)]
pub enum SlotDefault {
    Empty,
    Loading,
    Static { fragment: Component },
}

wire_union_meta! {
    SlotDefault => slot_default {
        Empty = 0 => "empty",
        Loading = 1 => "loading",
        Static = 2 => "static" {
            fragment = 1: "Component",
        },
    }
}

impl<C> Encode<C> for SlotDefault {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use slot_default as k;
        match self {
            Self::Empty => UnionWriter::new(e, k::Empty, 0)?.end(),
            Self::Loading => UnionWriter::new(e, k::Loading, 0)?.end(),
            Self::Static { fragment } => {
                let mut w = UnionWriter::new(e, k::Static, 1)?;
                w.field(k::Static::fragment, fragment, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for SlotDefault {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use slot_default as k;
        let (mut r, disc) = UnionReader::begin(d, "SlotDefault")?;
        let v = match disc {
            k::Empty => Self::Empty,
            k::Loading => Self::Loading,
            k::Static => Self::Static {
                fragment: r.req(k::Static::fragment, "fragment", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Cache lifecycle for slot content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CachePolicy {
    None,
    OnNavigateBack,
    TtlSeconds { value: u32 },
}

wire_union_meta! {
    CachePolicy => cache_policy {
        None = 0 => "none",
        OnNavigateBack = 1 => "on_navigate_back",
        TtlSeconds = 2 => "ttl_seconds" {
            value = 1: "u32",
        },
    }
}

impl<C> Encode<C> for CachePolicy {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use cache_policy as k;
        match self {
            Self::None => UnionWriter::new(e, k::None, 0)?.end(),
            Self::OnNavigateBack => UnionWriter::new(e, k::OnNavigateBack, 0)?.end(),
            Self::TtlSeconds { value } => {
                let mut w = UnionWriter::new(e, k::TtlSeconds, 1)?;
                w.field(k::TtlSeconds::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for CachePolicy {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use cache_policy as k;
        let (mut r, disc) = UnionReader::begin(d, "CachePolicy")?;
        let v = match disc {
            k::None => Self::None,
            k::OnNavigateBack => Self::OnNavigateBack,
            k::TtlSeconds => Self::TtlSeconds {
                value: r.req(k::TtlSeconds::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Visibility policy for a slot.
#[derive(Debug, Clone, PartialEq)]
pub enum SlotVisibility {
    Always,
    Hidden,
    Conditional { path: StatePath },
}

wire_union_meta! {
    SlotVisibility => slot_visibility {
        Always = 0 => "always",
        Hidden = 1 => "hidden",
        Conditional = 2 => "conditional" {
            path = 1: "StatePath",
        },
    }
}

impl<C> Encode<C> for SlotVisibility {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use slot_visibility as k;
        match self {
            Self::Always => UnionWriter::new(e, k::Always, 0)?.end(),
            Self::Hidden => UnionWriter::new(e, k::Hidden, 0)?.end(),
            Self::Conditional { path } => {
                let mut w = UnionWriter::new(e, k::Conditional, 1)?;
                w.field(k::Conditional::path, path, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for SlotVisibility {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use slot_visibility as k;
        let (mut r, disc) = UnionReader::begin(d, "SlotVisibility")?;
        let v = match disc {
            k::Always => Self::Always,
            k::Hidden => Self::Hidden,
            k::Conditional => Self::Conditional {
                path: r.req(k::Conditional::path, "path", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Per-slot declaration in a PanelShell (§6.2).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SlotDecl {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub semantics: SlotSemantics,
    #[n(2)]
    pub default_state: SlotDefault,
    #[n(3)]
    pub cache_policy: CachePolicy,
    #[n(4)]
    pub visibility: SlotVisibility,
    #[n(5)]
    pub max_payload_bytes: Option<u32>,
    /// Absent = [`SlotOwner::Server`].
    #[n(6)]
    #[cbor(
        decode_with = "crate::protocol::wire_union::decode_present",
        nil = "crate::protocol::wire_union::absent"
    )]
    pub owner: Option<SlotOwner>,
}

/// Tuple `(path, value)` used in state arrays where map keys would otherwise be
/// complex CBOR structures (§6.4 explanation).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StateEntry {
    #[n(0)]
    pub path: StatePath,
    #[n(1)]
    pub value: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::PathSegment;
    use crate::protocol::ui::component::{Component, FieldMap};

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
    fn slot_default_variants_roundtrip() {
        rt(SlotDefault::Empty);
        rt(SlotDefault::Loading);
        rt(SlotDefault::Static {
            fragment: empty_component(),
        });
    }

    #[test]
    fn cache_policy_variants_roundtrip() {
        rt(CachePolicy::None);
        rt(CachePolicy::OnNavigateBack);
        rt(CachePolicy::TtlSeconds { value: 300 });
    }

    #[test]
    fn slot_visibility_variants_roundtrip() {
        rt(SlotVisibility::Always);
        rt(SlotVisibility::Hidden);
        rt(SlotVisibility::Conditional {
            path: StatePath::new(vec![PathSegment::Key("show".into())]),
        });
    }

    #[test]
    fn slot_decl_full_roundtrip() {
        rt(SlotDecl {
            id: "main".into(),
            semantics: SlotSemantics::MainContent,
            default_state: SlotDefault::Loading,
            cache_policy: CachePolicy::TtlSeconds { value: 60 },
            visibility: SlotVisibility::Always,
            max_payload_bytes: Some(64 * 1024),
            owner: None,
        });
    }

    #[test]
    fn state_entry_roundtrip() {
        rt(StateEntry {
            path: StatePath::new(vec![PathSegment::Key("count".into())]),
            value: Value::U64(42),
        });
    }
}
