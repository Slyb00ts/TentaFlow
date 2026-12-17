// =============================================================================
// File: protocol/wire_union.rs - shared codec of tagged unions
// Purpose: every union of the addon protocol is the map
// `{0: discriminant, 1..n: fields of the variant}` with uint keys, written and
// read here only. The reader asks for a variant's fields in key order: key 0
// must come first, keys must strictly increase (no duplicates, canonical
// order), an unknown key and an explicit null are refused.
// Example:
//   let mut w = UnionWriter::new(e, wire::Show, 2)?;
//   w.field(wire::Show::path, path, ctx)?.field(wire::Show::negate, negate, ctx)?;
//   w.end()
// =============================================================================

use minicbor::data::Type;
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::value::Value;

/// Largest number of items a decoder reserves room for up front. A length
/// read from the wire is a claim, not a size: a header announcing a million
/// items in a short frame must fail on the missing items, not allocate first.
const PREALLOC_MAX: usize = 64;

/// `decode_with` of an optional field of a derived map (paired with
/// `nil = "absent"`): an absent field has no key, so an explicit null is
/// refused instead of being read as `None`.
pub fn decode_present<'b, Ctx, T: Decode<'b, Ctx>>(
    d: &mut Decoder<'b>,
    ctx: &mut Ctx,
) -> Result<Option<T>, DecodeError> {
    if d.datatype()? == Type::Null {
        return Err(DecodeError::message(
            "explicit null; an absent field has no key",
        ));
    }
    T::decode(d, ctx).map(Some)
}

/// `nil` of [`decode_present`]: a missing key is `None`.
pub fn absent<T>() -> Option<Option<T>> {
    Some(None)
}

/// Room to reserve for `n` items announced by a wire header.
#[inline]
pub fn prealloc(n: u64) -> usize {
    usize::try_from(n).map_or(PREALLOC_MAX, |n| n.min(PREALLOC_MAX))
}

/// Writes one union map. `fields` is the number of field entries that follow
/// the discriminant; [`UnionWriter::end`] refuses a different count.
pub struct UnionWriter<'e, W: Write> {
    e: &'e mut Encoder<W>,
    remaining: u64,
    last: u8,
}

impl<'e, W: Write> UnionWriter<'e, W> {
    pub fn new(
        e: &'e mut Encoder<W>,
        discriminant: u16,
        fields: u64,
    ) -> Result<Self, EncodeError<W::Error>> {
        e.map(fields + 1)?.u8(0)?.u16(discriminant)?;
        Ok(Self {
            e,
            remaining: fields,
            last: 0,
        })
    }

    /// Writes the key of the next field and hands out the encoder for its
    /// value, for values no `Encode` impl covers.
    pub fn key(&mut self, key: u8) -> Result<&mut Encoder<W>, EncodeError<W::Error>> {
        if key <= self.last || self.remaining == 0 {
            return Err(EncodeError::message(
                "union field keys must increase and match the declared count",
            ));
        }
        self.last = key;
        self.remaining -= 1;
        self.e.u8(key)?;
        Ok(self.e)
    }

    pub fn field<C, T: Encode<C> + ?Sized>(
        &mut self,
        key: u8,
        value: &T,
        ctx: &mut C,
    ) -> Result<&mut Self, EncodeError<W::Error>> {
        value.encode(self.key(key)?, ctx)?;
        Ok(self)
    }

    /// Writes the field when present; an absent field has no key.
    pub fn opt<C, T: Encode<C>>(
        &mut self,
        key: u8,
        value: &Option<T>,
        ctx: &mut C,
    ) -> Result<&mut Self, EncodeError<W::Error>> {
        if let Some(v) = value {
            self.field(key, v, ctx)?;
        }
        Ok(self)
    }

    pub fn end(self) -> Result<(), EncodeError<W::Error>> {
        if self.remaining != 0 {
            return Err(EncodeError::message(
                "union wrote fewer fields than it declared",
            ));
        }
        Ok(())
    }
}

/// Number of fields of a variant: the required ones plus each optional one
/// that is present.
pub fn count(required: u64, optional: &[bool]) -> u64 {
    required + optional.iter().filter(|p| **p).count() as u64
}

/// Reads one union map; `begin` returns the reader and the discriminant.
/// `begin_struct` reads a struct map with the same rules, its fields keyed
/// from 0.
pub struct UnionReader<'d, 'b> {
    d: &'d mut Decoder<'b>,
    ty: &'static str,
    remaining: u64,
    last: Option<u8>,
    /// Key read but not consumed yet (the caller asked for a lower one).
    pending: Option<u8>,
}

impl<'d, 'b> UnionReader<'d, 'b> {
    pub fn begin(d: &'d mut Decoder<'b>, ty: &'static str) -> Result<(Self, u16), DecodeError> {
        let len = d.map()?.ok_or_else(|| {
            DecodeError::message(format!("{ty}: indefinite-length map forbidden"))
        })?;
        if len == 0 || d.u8()? != 0 {
            return Err(DecodeError::message(format!(
                "{ty}: the discriminant must be key 0 and come first"
            )));
        }
        let discriminant = d.u16()?;
        Ok((
            Self {
                d,
                ty,
                remaining: len - 1,
                last: Some(0),
                pending: None,
            },
            discriminant,
        ))
    }

    pub fn begin_struct(d: &'d mut Decoder<'b>, ty: &'static str) -> Result<Self, DecodeError> {
        let len = d.map()?.ok_or_else(|| {
            DecodeError::message(format!("{ty}: indefinite-length map forbidden"))
        })?;
        Ok(Self {
            d,
            ty,
            remaining: len,
            last: None,
            pending: None,
        })
    }

    pub fn unknown_variant(&self, discriminant: u16) -> DecodeError {
        DecodeError::message(format!("{}: unknown variant {discriminant}", self.ty))
    }

    pub fn invalid(&self, what: impl core::fmt::Display) -> DecodeError {
        DecodeError::message(format!("{}: {what}", self.ty))
    }

    fn next_key(&mut self) -> Result<Option<u8>, DecodeError> {
        if let Some(k) = self.pending {
            return Ok(Some(k));
        }
        if self.remaining == 0 {
            return Ok(None);
        }
        let k = self.d.u8()?;
        if self.last.is_some_and(|last| k <= last) {
            return Err(self.invalid(format!("key {k} repeated or out of order")));
        }
        self.last = Some(k);
        self.remaining -= 1;
        self.pending = Some(k);
        Ok(Some(k))
    }

    /// Positions the decoder at the value of `key` when the map has it. Keys
    /// are asked for in increasing order, so a smaller pending key is one the
    /// variant does not have.
    fn take(&mut self, key: u8) -> Result<bool, DecodeError> {
        match self.next_key()? {
            Some(k) if k == key => {
                self.pending = None;
                Ok(true)
            }
            Some(k) if k < key => Err(self.invalid(format!("unknown key {k}"))),
            _ => Ok(false),
        }
    }

    fn not_null(&mut self, key: u8) -> Result<(), DecodeError> {
        if self.d.datatype()? == Type::Null {
            return Err(self.invalid(format!("key {key} is null; an absent field has no key")));
        }
        Ok(())
    }

    pub fn opt<C, T: Decode<'b, C>>(
        &mut self,
        key: u8,
        ctx: &mut C,
    ) -> Result<Option<T>, DecodeError> {
        if !self.take(key)? {
            return Ok(None);
        }
        self.not_null(key)?;
        T::decode(self.d, ctx).map(Some)
    }

    pub fn req<C, T: Decode<'b, C>>(
        &mut self,
        key: u8,
        name: &str,
        ctx: &mut C,
    ) -> Result<T, DecodeError> {
        self.opt(key, ctx)?
            .ok_or_else(|| self.invalid(format!("missing {name}")))
    }

    /// A required field whose payload type decides about null: the key must
    /// be present, and a null under it is whatever `T` makes of it (a
    /// `Value::Null`, an `Option::None`), never an absent field.
    pub fn present<C, T: Decode<'b, C>>(
        &mut self,
        key: u8,
        name: &str,
        ctx: &mut C,
    ) -> Result<T, DecodeError> {
        if !self.take(key)? {
            return Err(self.invalid(format!("missing {name}")));
        }
        T::decode(self.d, ctx)
    }

    /// A state value: null is a value here, not an absent field.
    pub fn value(&mut self, key: u8, name: &str) -> Result<Value, DecodeError> {
        self.present(key, name, &mut ())
    }

    /// A definite array of at most `max` items; `None` when the key is absent.
    pub fn list<C, T: Decode<'b, C>>(
        &mut self,
        key: u8,
        max: usize,
        ctx: &mut C,
    ) -> Result<Option<Vec<T>>, DecodeError> {
        if !self.take(key)? {
            return Ok(None);
        }
        self.not_null(key)?;
        let n = self
            .d
            .array()?
            .ok_or_else(|| self.invalid("indefinite-length array forbidden"))?;
        if n > max as u64 {
            return Err(self.invalid(format!("key {key} holds more than {max} items")));
        }
        let mut items = Vec::with_capacity(prealloc(n));
        for _ in 0..n {
            items.push(T::decode(self.d, ctx)?);
        }
        Ok(Some(items))
    }

    /// A field whose absence means `T::default()`. An explicit default is
    /// refused, so a value has one encoding and re-encoding gives the bytes.
    pub fn opt_or_default<C, T: Decode<'b, C> + Default + PartialEq>(
        &mut self,
        key: u8,
        name: &str,
        ctx: &mut C,
    ) -> Result<T, DecodeError> {
        match self.opt(key, ctx)? {
            None => Ok(T::default()),
            Some(v) if v == T::default() => {
                Err(self.invalid(format!("{name} holds its default; it must be omitted")))
            }
            Some(v) => Ok(v),
        }
    }

    /// A list whose absence means empty. An explicit `[]` is refused, for
    /// the same single encoding as [`Self::opt_or_default`].
    pub fn list_or_empty<C, T: Decode<'b, C>>(
        &mut self,
        key: u8,
        max: usize,
        name: &str,
        ctx: &mut C,
    ) -> Result<Vec<T>, DecodeError> {
        match self.list(key, max, ctx)? {
            None => Ok(Vec::new()),
            Some(v) if v.is_empty() => {
                Err(self.invalid(format!("{name} is empty; it must be omitted")))
            }
            Some(v) => Ok(v),
        }
    }

    pub fn req_list<C, T: Decode<'b, C>>(
        &mut self,
        key: u8,
        max: usize,
        name: &str,
        ctx: &mut C,
    ) -> Result<Vec<T>, DecodeError> {
        self.list(key, max, ctx)?
            .ok_or_else(|| self.invalid(format!("missing {name}")))
    }

    /// The decoder at the value of `key` (not null), for values no `Decode`
    /// impl covers; `None` when the key is absent.
    pub fn raw(&mut self, key: u8) -> Result<Option<&mut Decoder<'b>>, DecodeError> {
        if !self.take(key)? {
            return Ok(None);
        }
        self.not_null(key)?;
        Ok(Some(self.d))
    }

    /// Every key must have been asked for.
    pub fn end(mut self) -> Result<(), DecodeError> {
        match self.next_key()? {
            Some(k) => Err(self.invalid(format!("unknown key {k}"))),
            None => Ok(()),
        }
    }
}

/// `wire_union_meta!`: a field is optional when its wire is `Option<...>`.
pub const fn is_optional_wire(wire: &str) -> bool {
    let w = wire.as_bytes();
    let p = b"Option<";
    if w.len() < p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        if w[i] != p[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// `wire_union_meta!`: discriminants of one union are unique.
pub const fn check_discriminants(ds: &[u16]) {
    let mut i = 0;
    while i < ds.len() {
        let mut j = i + 1;
        while j < ds.len() {
            assert!(ds[i] != ds[j], "repeated union discriminant");
            j += 1;
        }
        i += 1;
    }
}

/// `wire_union_meta!`: field keys start at 1 and increase in declaration
/// order, the order the codec reads them in.
pub const fn check_keys(keys: &[u8]) {
    let mut last = 0;
    let mut i = 0;
    while i < keys.len() {
        assert!(
            keys[i] > last,
            "union field keys must start at 1 and increase"
        );
        last = keys[i];
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use crate::protocol::ui::bind::BindSpec;

    fn decode(build: impl FnOnce(&mut minicbor::Encoder<&mut Vec<u8>>)) -> String {
        let mut buf = Vec::new();
        build(&mut minicbor::Encoder::new(&mut buf));
        match minicbor::decode::<BindSpec>(&buf) {
            Ok(v) => panic!("decoded {v:?}"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn reader_refuses_misplaced_discriminant_repeated_unknown_and_null_keys() {
        // BindSpec::Show = {0: 3, 1: path, 2: negate}; Text = {0: 0, 1: path, 2?: format}.
        let err = decode(|e| {
            e.map(3).unwrap().u8(1).unwrap().array(0).unwrap();
            e.u8(0)
                .unwrap()
                .u8(3)
                .unwrap()
                .u8(2)
                .unwrap()
                .bool(true)
                .unwrap();
        });
        assert!(err.contains("key 0 and come first"), "{err}");
        let err = decode(|e| {
            e.map(3).unwrap().u8(0).unwrap().u8(3).unwrap();
            e.u8(1)
                .unwrap()
                .array(0)
                .unwrap()
                .u8(1)
                .unwrap()
                .array(0)
                .unwrap();
        });
        assert!(err.contains("repeated or out of order"), "{err}");
        let err = decode(|e| {
            e.map(4).unwrap().u8(0).unwrap().u8(3).unwrap();
            e.u8(1)
                .unwrap()
                .array(0)
                .unwrap()
                .u8(2)
                .unwrap()
                .bool(true)
                .unwrap();
            e.u8(3).unwrap().u8(0).unwrap();
        });
        assert!(err.contains("unknown key 3"), "{err}");
        let err = decode(|e| {
            e.map(3).unwrap().u8(0).unwrap().u8(0).unwrap();
            e.u8(1)
                .unwrap()
                .array(0)
                .unwrap()
                .u8(2)
                .unwrap()
                .null()
                .unwrap();
        });
        assert!(err.contains("null"), "{err}");
        // A path segment is a bare tstr or uint, never a map or another type.
        use crate::protocol::ui::bind::PathSegment;
        for bad in [&[0xa0u8][..], &[0xf5], &[0x20]] {
            assert!(minicbor::decode::<PathSegment>(bad).is_err(), "{bad:02x?}");
        }
    }

    /// A length header is a claim: a frame announcing 2^40 items but carrying
    /// one fails on the missing items. Reserving the announced room first
    /// would abort the process (or take hundreds of MB per frame from a
    /// browser), before the frame is ever refused.
    #[test]
    fn a_huge_declared_length_fails_without_reserving_it() {
        use crate::protocol::control::CborMap;
        use crate::protocol::value::Value;
        let huge = 1u64 << 40;
        let mut array = vec![0x9b];
        array.extend_from_slice(&huge.to_be_bytes());
        array.push(0x01);
        assert!(minicbor::decode::<Value>(&array).is_err());
        let mut map = vec![0xbb];
        map.extend_from_slice(&huge.to_be_bytes());
        map.extend_from_slice(&[0x61, b'a', 0x01]);
        assert!(minicbor::decode::<CborMap>(&map).is_err());
        assert!(minicbor::decode::<Value>(&map).is_err());
        assert_eq!(super::prealloc(huge), 64);
    }
}
