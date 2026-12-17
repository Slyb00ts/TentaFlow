// =============================================================================
// File: protocol/value.rs - generic CBOR Value for opaque payload fields
// Purpose: typed representation of arbitrary CBOR data items used where the
// protocol declares `Value` or `map<tstr, Value>` (e.g. Capability.params,
// Event.payload). Refuses indefinite-length items per §2.1 canonical profile.
// =============================================================================

use crate::protocol::canonical::MAX_NESTING_DEPTH;
use crate::protocol::wire_union::prealloc;
use core::cmp::Ordering;

use minicbor::data::Type;
use minicbor::{CborLen, Decode, Decoder, Encode, Encoder};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    U64(u64),
    I64(i64),
    F64(f64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
}

impl<C> Encode<C> for Value {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match self {
            Value::Null => {
                e.null()?;
            }
            Value::Bool(b) => {
                e.bool(*b)?;
            }
            Value::U64(n) => {
                e.u64(*n)?;
            }
            Value::I64(n) => {
                e.i64(*n)?;
            }
            Value::F64(f) => {
                e.f64(*f)?;
            }
            Value::Bytes(b) => {
                e.bytes(b)?;
            }
            Value::Text(s) => {
                e.str(s)?;
            }
            Value::Array(items) => {
                e.array(items.len() as u64)?;
                for item in items {
                    item.encode(e, ctx)?;
                }
            }
            Value::Map(entries) => {
                e.map(entries.len() as u64)?;
                if let Some(cmp) = cheap_key_order(entries) {
                    // Hot path: a panel list encodes thousands of small
                    // text-keyed maps, and encoding every key into its own
                    // buffer just to sort dominated the guest's fuel.
                    if entries
                        .windows(2)
                        .all(|w| cmp(&w[0].0, &w[1].0) != Ordering::Greater)
                    {
                        for (k, v) in entries {
                            k.encode(e, ctx)?;
                            v.encode(e, ctx)?;
                        }
                    } else {
                        let mut sorted: Vec<&(Value, Value)> = entries.iter().collect();
                        sorted.sort_by(|a, b| cmp(&a.0, &b.0));
                        for (k, v) in sorted {
                            k.encode(e, ctx)?;
                            v.encode(e, ctx)?;
                        }
                    }
                    return Ok(());
                }
                // Canonical key order (§2.1): sort by bytewise CBOR encoding of key.
                let mut indexed: Vec<(Vec<u8>, &(Value, Value))> =
                    Vec::with_capacity(entries.len());
                for entry in entries {
                    let mut key_bytes = Vec::new();
                    {
                        let mut key_enc = Encoder::new(&mut key_bytes);
                        entry.0.encode(&mut key_enc, ctx).expect(
                            "Vec writer is infallible; Value::encode only fails on writer errors",
                        );
                    }
                    indexed.push((key_bytes, entry));
                }
                indexed.sort_by(|a, b| a.0.cmp(&b.0));
                for (_, (k, v)) in &indexed {
                    k.encode(e, ctx)?;
                    v.encode(e, ctx)?;
                }
            }
        }
        Ok(())
    }
}

type KeyOrder = fn(&Value, &Value) -> Ordering;

/// The bytewise order of the encoded keys, computed without encoding them,
/// when every key is text or every key is an unsigned integer. A CBOR text
/// header grows with the length, so encoded text keys order by length, then
/// bytes; encoded unsigned integers order numerically. `None` for any other
/// key mix, which keeps the bytewise sort.
fn cheap_key_order(entries: &[(Value, Value)]) -> Option<KeyOrder> {
    fn text(a: &Value, b: &Value) -> Ordering {
        match (a, b) {
            (Value::Text(x), Value::Text(y)) => x
                .len()
                .cmp(&y.len())
                .then_with(|| x.as_bytes().cmp(y.as_bytes())),
            _ => Ordering::Equal,
        }
    }
    fn uint(a: &Value, b: &Value) -> Ordering {
        match (a, b) {
            (Value::U64(x), Value::U64(y)) => x.cmp(y),
            _ => Ordering::Equal,
        }
    }
    if entries.iter().all(|(k, _)| matches!(k, Value::Text(_))) {
        Some(text)
    } else if entries.iter().all(|(k, _)| matches!(k, Value::U64(_))) {
        Some(uint)
    } else {
        None
    }
}

/// Exact encoded size, so a sender can cut chunks to a byte budget without
/// encoding every item twice.
impl<C> CborLen<C> for Value {
    fn cbor_len(&self, ctx: &mut C) -> usize {
        let head = |n: usize, ctx: &mut C| (n as u64).cbor_len(ctx);
        match self {
            Value::Null | Value::Bool(_) => 1,
            Value::U64(n) => n.cbor_len(ctx),
            Value::I64(n) => n.cbor_len(ctx),
            Value::F64(f) => f.cbor_len(ctx),
            Value::Bytes(b) => head(b.len(), ctx) + b.len(),
            Value::Text(s) => head(s.len(), ctx) + s.len(),
            Value::Array(items) => {
                head(items.len(), ctx) + items.iter().map(|v| v.cbor_len(ctx)).sum::<usize>()
            }
            Value::Map(entries) => {
                head(entries.len(), ctx)
                    + entries
                        .iter()
                        .map(|(k, v)| k.cbor_len(ctx) + v.cbor_len(ctx))
                        .sum::<usize>()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for Value {
    fn decode(d: &mut Decoder<'b>, _ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        decode_nested(d, 0)
    }
}

/// Decodes one item `depth` containers below the outermost `Value`. The
/// depth is bounded so a guest or peer cannot overflow the host stack with a
/// deeply nested payload; every recursive walk over a decoded `Value`
/// (drop, JSON or TOML conversion) is then bounded by the same limit.
fn decode_nested(d: &mut Decoder<'_>, depth: u32) -> Result<Value, minicbor::decode::Error> {
    match d.datatype()? {
        Type::Null => {
            d.null()?;
            Ok(Value::Null)
        }
        Type::Undefined => Err(minicbor::decode::Error::message(
            "CBOR `undefined` is not allowed in deterministic profile",
        )),
        Type::Bool => Ok(Value::Bool(d.bool()?)),
        Type::U8 | Type::U16 | Type::U32 | Type::U64 => Ok(Value::U64(d.u64()?)),
        Type::I8 | Type::I16 | Type::I32 | Type::I64 => Ok(Value::I64(d.i64()?)),
        Type::F16 | Type::F32 | Type::F64 => Ok(Value::F64(d.f64()?)),
        Type::Bytes => Ok(Value::Bytes(d.bytes()?.to_vec())),
        Type::String => Ok(Value::Text(d.str()?.to_string())),
        Type::Array => {
            let len = d.array()?.ok_or_else(|| {
                minicbor::decode::Error::message(
                    "indefinite-length array forbidden by canonical profile",
                )
            })?;
            let inner = enter(depth)?;
            let mut v = Vec::with_capacity(prealloc(len));
            for _ in 0..len {
                v.push(decode_nested(d, inner)?);
            }
            Ok(Value::Array(v))
        }
        Type::Map => {
            let len = d.map()?.ok_or_else(|| {
                minicbor::decode::Error::message(
                    "indefinite-length map forbidden by canonical profile",
                )
            })?;
            let inner = enter(depth)?;
            let mut entries = Vec::with_capacity(prealloc(len));
            for _ in 0..len {
                let k = decode_nested(d, inner)?;
                let v = decode_nested(d, inner)?;
                entries.push((k, v));
            }
            Ok(Value::Map(entries))
        }
        Type::BytesIndef | Type::StringIndef | Type::ArrayIndef | Type::MapIndef => {
            Err(minicbor::decode::Error::message(
                "indefinite-length items forbidden by canonical profile",
            ))
        }
        Type::Tag => Err(minicbor::decode::Error::message(
            "CBOR semantic tags are not allowed in v1 (see §2.3)",
        )),
        Type::Simple => Err(minicbor::decode::Error::message(
            "unknown CBOR simple value",
        )),
        Type::Break => Err(minicbor::decode::Error::message(
            "unexpected CBOR break stop code",
        )),
        Type::Unknown(_) => Err(minicbor::decode::Error::message(
            "unsupported CBOR major type",
        )),
        Type::Int => Err(minicbor::decode::Error::message(
            "ambiguous CBOR integer width - encoder must use preferred serialization",
        )),
    }
}

/// The depth of the items inside a container opened at `depth`, refused past
/// `MAX_NESTING_DEPTH` (the same bound as the canonical validator).
fn enter(depth: u32) -> Result<u32, minicbor::decode::Error> {
    if depth >= MAX_NESTING_DEPTH {
        return Err(minicbor::decode::Error::message(
            "CBOR nesting exceeds MAX_NESTING_DEPTH",
        ));
    }
    Ok(depth + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(v: &Value) -> Value {
        let mut buf = Vec::new();
        minicbor::encode(v, &mut buf).expect("encode");
        minicbor::decode(&buf).expect("decode")
    }

    #[test]
    fn roundtrip_scalars() {
        for v in [
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::U64(0),
            Value::U64(23),
            Value::U64(24),
            Value::U64(u64::MAX),
            Value::I64(-1),
            Value::I64(-256),
            Value::Text("café".into()),
            Value::Bytes(vec![0, 1, 2, 3]),
        ] {
            assert_eq!(roundtrip(&v), v);
        }
    }

    #[test]
    fn roundtrip_nested() {
        let v = Value::Map(vec![
            (
                Value::Text("a".into()),
                Value::Array(vec![Value::U64(1), Value::U64(2)]),
            ),
            (Value::Text("b".into()), Value::Null),
        ]);
        assert_eq!(roundtrip(&v), v);
    }

    /// The allocation-free key order must give the bytes of the bytewise
    /// sort (wire contract), across the 23/24-byte text header boundary,
    /// and `cbor_len` must match the encoding exactly (chunk budgets).
    #[test]
    fn cheap_key_order_matches_bytewise_sort_and_len_is_exact() {
        let bytewise = |entries: &[(Value, Value)]| {
            let mut keyed: Vec<(Vec<u8>, &(Value, Value))> = entries
                .iter()
                .map(|en| (minicbor::to_vec(&en.0).unwrap(), en))
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0));
            let mut out = Vec::new();
            let mut enc = Encoder::new(&mut out);
            enc.map(entries.len() as u64).unwrap();
            for (_, (k, v)) in keyed {
                enc.encode(k).unwrap().encode(v).unwrap();
            }
            out
        };
        let t = |s: &str| Value::Text(s.into());
        let text_keys = vec![
            (t(&"z".repeat(24)), Value::F64(1.5)),
            (t("b"), Value::I64(-300)),
            (t(&"a".repeat(23)), Value::Bytes(vec![1; 30])),
            (t("ab"), Value::Array(vec![Value::Null, Value::Bool(true)])),
            (t("a"), Value::U64(70_000)),
        ];
        let uint_keys = vec![
            (Value::U64(300), t("x")),
            (Value::U64(5), t("y")),
            (Value::U64(24), t(&"long".repeat(70))),
        ];
        for entries in [text_keys.clone(), uint_keys] {
            let v = Value::Map(entries.clone());
            let bytes = minicbor::to_vec(&v).unwrap();
            assert_eq!(bytes, bytewise(&entries));
            assert_eq!(minicbor::len(&v), bytes.len());
        }
        let nested = Value::Array(vec![Value::Map(text_keys), t("tail")]);
        assert_eq!(
            minicbor::len(&nested),
            minicbor::to_vec(&nested).unwrap().len()
        );
    }
}
