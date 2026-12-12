// =============================================================================
// File: protocol/ui/patch.rs - PatchOp + PatchOpKind (§6.4)
// Purpose: typed state mutation operations used both in StatePatch wire
// messages and embedded in Handler.Backend.optimistic / Handler.Both.optimistic.
// Tagged union schema lives in catalog §6.4 of ADDON_BINARY_PROTOCOL_v1.md.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::control::CborMap;
use crate::protocol::value::Value;

use super::bind::StatePath;
use crate::protocol::wire_union::{UnionReader, UnionWriter};

/// Single mutation applied at a state path.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PatchOp {
    #[n(0)]
    pub path: StatePath,
    #[n(1)]
    pub op: PatchOpKind,
}

/// Discriminated mutation kind.
#[derive(Debug, Clone, PartialEq)]
pub enum PatchOpKind {
    Set { value: Value },
    Delete,
    AppendArray { value: Value },
    PrependArray { value: Value },
    InsertArray { index: u32, value: Value },
    RemoveArray { index: u32 },
    MergeMap { value: CborMap },
    Increment { delta: i64 },
}

wire_union_meta! {
    PatchOpKind => patch_op_kind {
        Set = 0 => "set" { value = 1: "Value" },
        Delete = 1 => "delete",
        AppendArray = 2 => "append_array" { value = 1: "Value" },
        PrependArray = 3 => "prepend_array" { value = 1: "Value" },
        InsertArray = 4 => "insert_array" { index = 1: "u32", value = 2: "Value" },
        RemoveArray = 5 => "remove_array" { index = 1: "u32" },
        MergeMap = 6 => "merge_map" { value = 1: "CborMap" },
        Increment = 7 => "increment" { delta = 1: "i64" },
    }
}

impl<C> Encode<C> for PatchOpKind {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use patch_op_kind as k;
        match self {
            Self::Set { value } => {
                let mut w = UnionWriter::new(e, k::Set, 1)?;
                w.field(k::Set::value, value, ctx)?;
                w.end()
            }
            Self::Delete => UnionWriter::new(e, k::Delete, 0)?.end(),
            Self::AppendArray { value } => {
                let mut w = UnionWriter::new(e, k::AppendArray, 1)?;
                w.field(k::AppendArray::value, value, ctx)?;
                w.end()
            }
            Self::PrependArray { value } => {
                let mut w = UnionWriter::new(e, k::PrependArray, 1)?;
                w.field(k::PrependArray::value, value, ctx)?;
                w.end()
            }
            Self::InsertArray { index, value } => {
                let mut w = UnionWriter::new(e, k::InsertArray, 2)?;
                w.field(k::InsertArray::index, index, ctx)?.field(
                    k::InsertArray::value,
                    value,
                    ctx,
                )?;
                w.end()
            }
            Self::RemoveArray { index } => {
                let mut w = UnionWriter::new(e, k::RemoveArray, 1)?;
                w.field(k::RemoveArray::index, index, ctx)?;
                w.end()
            }
            Self::MergeMap { value } => {
                let mut w = UnionWriter::new(e, k::MergeMap, 1)?;
                w.field(k::MergeMap::value, value, ctx)?;
                w.end()
            }
            Self::Increment { delta } => {
                let mut w = UnionWriter::new(e, k::Increment, 1)?;
                w.field(k::Increment::delta, delta, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for PatchOpKind {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use patch_op_kind as k;
        let (mut r, disc) = UnionReader::begin(d, "PatchOpKind")?;
        let v = match disc {
            k::Set => Self::Set {
                value: r.value(k::Set::value, "value")?,
            },
            k::Delete => Self::Delete,
            k::AppendArray => Self::AppendArray {
                value: r.value(k::AppendArray::value, "value")?,
            },
            k::PrependArray => Self::PrependArray {
                value: r.value(k::PrependArray::value, "value")?,
            },
            k::InsertArray => Self::InsertArray {
                index: r.req(k::InsertArray::index, "index", ctx)?,
                value: r.value(k::InsertArray::value, "value")?,
            },
            k::RemoveArray => Self::RemoveArray {
                index: r.req(k::RemoveArray::index, "index", ctx)?,
            },
            k::MergeMap => Self::MergeMap {
                value: r.req(k::MergeMap::value, "value", ctx)?,
            },
            k::Increment => Self::Increment {
                delta: r.req(k::Increment::delta, "delta", ctx)?,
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
    use crate::protocol::ui::bind::{PathSegment, StatePath};

    fn rt<T>(v: T)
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
    }

    fn p(seg: &str) -> StatePath {
        StatePath::new(vec![PathSegment::Key(seg.into())])
    }

    #[test]
    fn patch_op_set_roundtrip() {
        rt(PatchOp {
            path: p("count"),
            op: PatchOpKind::Set {
                value: Value::U64(42),
            },
        });
    }

    #[test]
    fn patch_op_kind_all_variants_roundtrip() {
        rt(PatchOpKind::Set {
            value: Value::Bool(true),
        });
        rt(PatchOpKind::Delete);
        rt(PatchOpKind::AppendArray {
            value: Value::Text("x".into()),
        });
        rt(PatchOpKind::PrependArray {
            value: Value::U64(1),
        });
        rt(PatchOpKind::InsertArray {
            index: 2,
            value: Value::Null,
        });
        rt(PatchOpKind::RemoveArray { index: 0 });
        rt(PatchOpKind::MergeMap {
            value: CborMap(vec![("k".into(), Value::U64(7))]),
        });
        rt(PatchOpKind::Increment { delta: -3 });
    }
}
