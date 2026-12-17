// ===== File: batch.rs - wire format: batch header, record layout, codec =====
//
// PLAN.md §2.3: the batch is the unit of write/fsync/replication/fetch, so a
// record is never serialized on its own on the hot path. `BatchBuilder`
// accumulates records into one contiguous buffer and hands back a single
// `bytes::Bytes` from `build()`; that exact buffer is what `Segment::append`
// writes, what a replication stream would forward (M2), and what every
// fan-out reader slices from.
//
// Compressed body format: when `flags` selects `Codec::Lz4`, the stored body
// is `lz4_flex::block::compress_prepend_size` output, i.e. a 4-byte
// little-endian *uncompressed* length prefix followed by the raw lz4 block -
// not documented in PLAN §2.3's on-wire diagram, written down here so a
// second implementation reading `body_len` bytes after the header knows it
// must also strip/interpret those first 4 body bytes before calling an lz4
// block decompressor.
//
// CRC: `crc32c` is true Castagnoli CRC-32C (the `crc32c` crate,
// hardware-accelerated where available), computed over the *stored*
// (post-compression) body - matching both the field name and PLAN §2.3's
// "crc32c nad body".
//
// Version 2 (`MAGIC_COMPACTED`) keeps the version 1 layout and changes three
// rules:
// - `crc32c` covers the first 36 header bytes - every field but the CRC
//   itself: `body_len`, `base_offset`, `record_count`, `last_offset_delta`,
//   `base_timestamp_ms`, `magic_version`, `flags` and `producer_epoch` - and
//   then the stored body, so nothing that places a record or an offset can
//   change unnoticed;
// - the batch spans `last_offset_delta + 1` offsets from `base_offset`, and
//   `base_offset + last_offset_delta + 1` fits in a u64;
// - the body holds exactly `record_count` records, from none to one per
//   offset spanned, whose `offset_delta`s strictly increase and never exceed
//   `last_offset_delta`, and nothing after the last one.

use bytes::Bytes;
use smallvec::SmallVec;

use crate::error::{BusError, Result};

/// Batch header size on the wire (PLAN §2.3), little-endian, fixed layout.
pub const BATCH_HEADER_LEN: usize = 40;

/// Fixed-size prefix of a record, including the 4-byte `rec_len` field
/// itself (PLAN §2.3 record layout).
pub const RECORD_FIXED_LEN: usize = 28;

/// Wire version of every batch `BatchBuilder` produces: its records occupy
/// every offset from `base_offset` through `base_offset +
/// last_offset_delta`, so `record_count == last_offset_delta + 1`.
pub const MAGIC_V1: u16 = 0x0001;

/// Wire version of a batch `Partition::rewrite_sealed_segment` rewrote: the
/// V1 layout with the replaced batch's `base_offset`, `last_offset_delta`,
/// base timestamp and producer epoch, but only the records that survived.
/// `record_count` runs from 0 (a header-only batch that still holds its
/// offsets' place in the chain) to `last_offset_delta + 1`, and every record
/// keeps its own `offset_delta`, so the offsets it leaves out are gaps.
///
/// A version of its own, not a flag bit: released builds ignore every flag
/// bit but the codec's (`Codec::from_flags`), so a flagged batch would be
/// read with the contiguous rule and a reader would silently skip the
/// records past `base_offset + record_count`. Every released decoder
/// refuses a version it does not know (`BusError::BadMagic`).
///
/// Its checksum covers the header too (the file header above): here the
/// count and the span are independent, so a damaged count would hide
/// records and a damaged span would move the next batch's offsets, and
/// nothing in the records can tell an extended empty tail from a real one.
pub const MAGIC_COMPACTED: u16 = 0x0002;

/// Header bytes a version 2 checksum covers: every field before `crc32c`.
const CHECKSUMMED_HEADER_LEN: usize = 36;

const FLAG_CODEC_MASK: u16 = 0b0000_0000_0000_0011;
// Bits 2-3 of the batch-level `flags` field are reserved by PLAN §2.3 for
// "external"/"encrypted" batch markers. Nothing in this crate sets or reads
// them yet (M0 has no `BlobRef`/encryption support), so no named constant or
// accessor is defined for them here: do not carry accessors that are dead
// code just because the wire format sets bits aside for later.

/// Record-level flag: payload is a `BlobRef`, not inline bytes (PLAN §2.4).
/// M0 never sets this - large-payload handling is M1 scope - but the bit is
/// defined now so the wire format does not need to change later.
pub const RECORD_FLAG_EXTERNAL: u16 = 1 << 0;

/// Batches whose *uncompressed* body exceeds this size get lz4-compressed
/// by default (PLAN §5.3.9: "compression on by default for batches > 32
/// KiB"). Below the threshold lz4 framing overhead is not worth the CPU.
/// Only applies to `BatchBuilder`'s default (`Codec`-unset) mode - a
/// producer that pins a codec via `with_codec` bypasses this heuristic
/// entirely (PLAN §7.1 `compression = lz4 | none` per topic).
pub const LZ4_COMPRESS_THRESHOLD: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Codec {
    None = 0,
    Lz4 = 1,
}

impl Codec {
    fn from_flags(flags: u16) -> Result<Self> {
        match flags & FLAG_CODEC_MASK {
            0 => Ok(Codec::None),
            1 => Ok(Codec::Lz4),
            other => Err(BusError::UnknownCodec(other)),
        }
    }
}

/// Decoded 40-byte batch header. Field names/order follow PLAN §2.3
/// verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchHeader {
    pub body_len: u32,
    pub base_offset: u64,
    pub record_count: u32,
    pub last_offset_delta: u32,
    pub base_timestamp_ms: i64,
    pub magic_version: u16,
    pub flags: u16,
    pub producer_epoch: u32,
    pub crc32c: u32,
}

impl BatchHeader {
    pub fn codec(&self) -> Result<Codec> {
        Codec::from_flags(self.flags)
    }

    /// Whether this batch was rewritten with records left out
    /// (`MAGIC_COMPACTED`).
    pub fn is_compacted(&self) -> bool {
        self.magic_version == MAGIC_COMPACTED
    }

    /// Header plus stored body, the bytes this batch takes on the wire and
    /// on disk. `body_len` comes straight off the wire, so a 32-bit target
    /// could see the sum overflow `usize`.
    pub fn wire_len(&self) -> Result<usize> {
        (self.body_len as usize)
            .checked_add(BATCH_HEADER_LEN)
            .ok_or(BusError::BatchTooLarge {
                len: self.body_len as usize,
            })
    }

    /// How many offsets this batch spans, whether or not a record still
    /// sits at each of them.
    pub fn offset_span(&self) -> u64 {
        u64::from(self.last_offset_delta) + 1
    }

    /// Next absolute offset after this batch - the value a partition's
    /// `log_end_offset` advances to once the batch is durable. One rule for
    /// both versions: a rewritten batch still spans the offsets of the
    /// records it lost, so the next batch's `base_offset` still follows it.
    /// Saturates instead of wrapping for a header `check_offsets` refuses,
    /// so an unchecked one can only fail the offset chain, never wrap
    /// around to an offset the log already holds.
    pub fn next_offset(&self) -> u64 {
        self.base_offset.saturating_add(self.offset_span())
    }

    /// Whether the offsets this header claims can be: a V1 batch holds a
    /// record at every offset it spans, a compacted one at most that many,
    /// and no batch ends past `u64::MAX`. A V1 header is outside its
    /// checksum (only the body is summed), so this is all that keeps a
    /// corrupted count or delta from silently moving every later offset; a
    /// compacted header is also covered by `verify_checksum`.
    pub fn check_offsets(&self) -> Result<()> {
        let count = u64::from(self.record_count);
        let fits = if self.is_compacted() {
            count <= self.offset_span()
        } else {
            count == self.offset_span()
        };
        if fits && self.base_offset.checked_add(self.offset_span()).is_some() {
            Ok(())
        } else {
            Err(BusError::BatchOffsetsInvalid {
                base_offset: self.base_offset,
                record_count: self.record_count,
                last_offset_delta: self.last_offset_delta,
                magic_version: self.magic_version,
            })
        }
    }

    /// The write side of what recovery reads as a whole batch: exactly one
    /// batch, offsets its header can hold, no empty V1 body and a checksum
    /// that matches. Recovery cuts a batch failing any of these together
    /// with every batch written after it, so each write path checks all of
    /// them before a byte lands: a batch a restart would cut is refused,
    /// never acknowledged.
    pub fn check_whole_for_write(batch: &[u8]) -> Result<BatchHeader> {
        let header = BatchHeader::decode(batch)?;
        if header.wire_len()? != batch.len() {
            return Err(BusError::BatchRecordsInvalid {
                base_offset: header.base_offset,
                magic_version: header.magic_version,
                reason: "the bytes are not exactly one batch",
            });
        }
        header.check_writable()?;
        header.verify_checksum(&batch[BATCH_HEADER_LEN..])?;
        Ok(header)
    }

    /// `check_offsets` plus what only the write paths can demand: a V1
    /// batch always holds at least one record, so a V1 header with an
    /// empty body describes no batch at all. Recovery reads exactly that
    /// shape as a torn header and cuts it, together with every batch
    /// written after it, so letting one in would let a later restart drop
    /// acknowledged records. A compacted batch may legitimately be empty.
    pub fn check_writable(&self) -> Result<()> {
        self.check_offsets()?;
        if !self.is_compacted() && self.body_len == 0 {
            return Err(BusError::BatchRecordsInvalid {
                base_offset: self.base_offset,
                magic_version: self.magic_version,
                reason: "a version 1 batch with an empty body holds no record",
            });
        }
        Ok(())
    }

    /// The `crc32c` this header must carry for `stored_body`: the body's
    /// alone for version 1, the released format; for version 2 every header
    /// field before the checksum, then the body.
    pub fn checksum(&self, stored_body: &[u8]) -> u32 {
        crc32c::crc32c_append(self.checksum_seed(), stored_body)
    }

    /// Where `checksum` starts before the stored body: nothing summed yet
    /// for version 1, the header fields for version 2. Folding the body in
    /// with `crc32c::crc32c_append`, whole or piece by piece in order, gives
    /// `checksum`.
    pub(crate) fn checksum_seed(&self) -> u32 {
        if self.is_compacted() {
            let mut header = [0u8; BATCH_HEADER_LEN];
            self.encode(&mut header);
            crc32c::crc32c(&header[..CHECKSUMMED_HEADER_LEN])
        } else {
            0
        }
    }

    pub fn verify_checksum(&self, stored_body: &[u8]) -> Result<()> {
        let computed = self.checksum(stored_body);
        if computed == self.crc32c {
            Ok(())
        } else {
            Err(BusError::CrcMismatch {
                expected: self.crc32c,
                computed,
            })
        }
    }

    /// The header of the batch at the front of `raw`, once it can be trusted
    /// to say which offsets the batch spans - all a reader skipping the
    /// batch, or a leader feeding it on, goes by without decoding records:
    /// `check_offsets` for both versions, and for a compacted batch the
    /// checksum, which covers its header. A V1 header is outside its
    /// checksum, so its body is left to `BatchView::parse`.
    pub fn decode_checked(raw: &[u8]) -> Result<Self> {
        let header = Self::decode(raw)?;
        header.check_offsets()?;
        if header.is_compacted() {
            let end = header.wire_len()?;
            let body = raw
                .get(BATCH_HEADER_LEN..end)
                .ok_or(BusError::TruncatedBatch {
                    needed: end,
                    available: raw.len(),
                })?;
            header.verify_checksum(body)?;
        }
        Ok(header)
    }

    pub fn encode(&self, out: &mut [u8; BATCH_HEADER_LEN]) {
        out[0..4].copy_from_slice(&self.body_len.to_le_bytes());
        out[4..12].copy_from_slice(&self.base_offset.to_le_bytes());
        out[12..16].copy_from_slice(&self.record_count.to_le_bytes());
        out[16..20].copy_from_slice(&self.last_offset_delta.to_le_bytes());
        out[20..28].copy_from_slice(&self.base_timestamp_ms.to_le_bytes());
        out[28..30].copy_from_slice(&self.magic_version.to_le_bytes());
        out[30..32].copy_from_slice(&self.flags.to_le_bytes());
        out[32..36].copy_from_slice(&self.producer_epoch.to_le_bytes());
        out[36..40].copy_from_slice(&self.crc32c.to_le_bytes());
    }

    /// Decodes the first `BATCH_HEADER_LEN` bytes of `buf`. `buf` may be
    /// longer than the header (the body follows) or, safely, shorter than
    /// it - the length check happens *before* any indexing, so a caller
    /// never needs to pre-slice `buf` to exactly 40 bytes itself:
    /// `&batch[..BATCH_HEADER_LEN]` at a call site would panic on a short
    /// buffer before this function's own bounds check ever ran.
    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() < BATCH_HEADER_LEN {
            return Err(BusError::TruncatedBatch {
                needed: BATCH_HEADER_LEN,
                available: buf.len(),
            });
        }
        let header = BatchHeader {
            body_len: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            base_offset: u64::from_le_bytes(buf[4..12].try_into().unwrap()),
            record_count: u32::from_le_bytes(buf[12..16].try_into().unwrap()),
            last_offset_delta: u32::from_le_bytes(buf[16..20].try_into().unwrap()),
            base_timestamp_ms: i64::from_le_bytes(buf[20..28].try_into().unwrap()),
            magic_version: u16::from_le_bytes(buf[28..30].try_into().unwrap()),
            flags: u16::from_le_bytes(buf[30..32].try_into().unwrap()),
            producer_epoch: u32::from_le_bytes(buf[32..36].try_into().unwrap()),
            crc32c: u32::from_le_bytes(buf[36..40].try_into().unwrap()),
        };
        if header.magic_version != MAGIC_V1 && header.magic_version != MAGIC_COMPACTED {
            return Err(BusError::BadMagic(header.magic_version));
        }
        Ok(header)
    }
}

/// One (key, value) header pair, both raw bytes on the wire - string
/// decoding is the caller's job, this crate never touches header content.
pub type HeaderPair = (Bytes, Bytes);

/// Producer-facing input record. Consumed by `BatchBuilder::push`.
#[derive(Debug, Clone)]
pub struct RecordInput {
    pub key: Option<Bytes>,
    pub headers: SmallVec<[HeaderPair; 4]>,
    pub payload: Bytes,
    pub schema_id: u32,
    pub external: bool,
    pub timestamp_ms: i64,
}

impl RecordInput {
    pub fn new(payload: Bytes, timestamp_ms: i64) -> Self {
        Self {
            key: None,
            headers: SmallVec::new(),
            payload,
            schema_id: 0,
            external: false,
            timestamp_ms,
        }
    }

    pub fn with_key(mut self, key: Bytes) -> Self {
        self.key = Some(key);
        self
    }

    pub fn with_header(mut self, key: impl Into<Bytes>, value: impl Into<Bytes>) -> Self {
        self.headers.push((key.into(), value.into()));
        self
    }

    pub fn with_schema_id(mut self, schema_id: u32) -> Self {
        self.schema_id = schema_id;
        self
    }
}

/// Accumulates records into one batch buffer and finalizes it into the
/// on-wire `Bytes` (header + optionally-compressed body). One builder is
/// used for exactly one batch; offsets are assigned as 0-based deltas in
/// push order, matching `base_offset + offset_delta` on decode.
///
/// `raw_body` reserves its first `BATCH_HEADER_LEN` bytes up front and
/// records are appended after them, so the common (uncompressed) `build()`
/// path patches the header in place and hands the same buffer to `Bytes`
/// with zero extra copies of the body (the previous version built the body
/// into `raw_body` at offset 0, then `Vec::extend_from_slice`d the whole
/// thing into a second, header-prefixed buffer on every batch).
pub struct BatchBuilder {
    base_offset: u64,
    producer_epoch: u32,
    base_timestamp_ms: Option<i64>,
    record_count: u32,
    last_offset_delta: u32,
    raw_body: Vec<u8>,
    /// `None` = auto (default heuristic: compress when the body clears
    /// `LZ4_COMPRESS_THRESHOLD` *and* compression actually shrinks it).
    /// `Some(codec)` pins the codec unconditionally (PLAN §7.1 per-topic
    /// `compression = lz4 | none`).
    codec: Option<Codec>,
}

impl BatchBuilder {
    pub fn new(base_offset: u64, producer_epoch: u32) -> Self {
        Self::with_capacity(base_offset, producer_epoch, 4096)
    }

    pub fn with_capacity(base_offset: u64, producer_epoch: u32, capacity: usize) -> Self {
        let mut raw_body = Vec::with_capacity(BATCH_HEADER_LEN + capacity);
        raw_body.resize(BATCH_HEADER_LEN, 0);
        Self {
            base_offset,
            producer_epoch,
            base_timestamp_ms: None,
            record_count: 0,
            last_offset_delta: 0,
            raw_body,
            codec: None,
        }
    }

    /// Pins the codec `build()` uses, overriding the size-threshold
    /// heuristic entirely. `Codec::None` never compresses;
    /// `Codec::Lz4` always compresses (even below `LZ4_COMPRESS_THRESHOLD`),
    /// still falling back to storing the raw body if compression would not
    /// shrink it.
    pub fn with_codec(mut self, codec: Codec) -> Self {
        self.codec = Some(codec);
        self
    }

    pub fn base_offset(&self) -> u64 {
        self.base_offset
    }

    pub fn record_count(&self) -> u32 {
        self.record_count
    }

    /// Raw (pre-compression) body size accumulated so far - what a producer
    /// compares against `batch_max_bytes` while deciding whether to flush.
    /// Excludes the reserved 40-byte header slot.
    pub fn raw_body_len(&self) -> usize {
        self.raw_body.len() - BATCH_HEADER_LEN
    }

    pub fn push(&mut self, record: RecordInput) -> Result<()> {
        let offset_delta = self.record_count;
        let base_ts = *self.base_timestamp_ms.get_or_insert(record.timestamp_ms);
        let ts_delta = record.timestamp_ms - base_ts;
        let ts_delta_ms: i32 = ts_delta
            .try_into()
            .map_err(|_| BusError::RecordFieldTooLarge {
                field: "ts_delta_ms",
                len: ts_delta.unsigned_abs() as usize,
            })?;

        let key_len = record.key.as_ref().map_or(0, |k| k.len());
        if key_len > u32::MAX as usize {
            return Err(BusError::RecordFieldTooLarge {
                field: "key_len",
                len: key_len,
            });
        }
        let payload_len = record.payload.len();
        if payload_len > u32::MAX as usize {
            return Err(BusError::RecordFieldTooLarge {
                field: "payload_len",
                len: payload_len,
            });
        }
        if record.headers.len() > u16::MAX as usize {
            return Err(BusError::TooManyHeaders {
                count: record.headers.len(),
            });
        }

        let mut headers_len = 0usize;
        for (k, v) in &record.headers {
            if k.len() > u16::MAX as usize {
                return Err(BusError::RecordFieldTooLarge {
                    field: "header_key_len",
                    len: k.len(),
                });
            }
            if v.len() > u32::MAX as usize {
                return Err(BusError::RecordFieldTooLarge {
                    field: "header_val_len",
                    len: v.len(),
                });
            }
            headers_len += 2 + k.len() + 4 + v.len();
        }

        let flags: u16 = if record.external {
            RECORD_FLAG_EXTERNAL
        } else {
            0
        };
        let variable_len = key_len + headers_len + payload_len;
        // rec_len covers everything *after* the rec_len field itself, so a
        // reader that has just consumed those 4 bytes knows exactly how far
        // to skip without decoding the rest.
        let rec_len = (RECORD_FIXED_LEN - 4 + variable_len) as u32;

        self.raw_body.reserve(4 + rec_len as usize);
        self.raw_body.extend_from_slice(&rec_len.to_le_bytes());
        self.raw_body.extend_from_slice(&offset_delta.to_le_bytes());
        self.raw_body.extend_from_slice(&ts_delta_ms.to_le_bytes());
        self.raw_body
            .extend_from_slice(&record.schema_id.to_le_bytes());
        self.raw_body
            .extend_from_slice(&(record.headers.len() as u16).to_le_bytes());
        self.raw_body.extend_from_slice(&flags.to_le_bytes());
        self.raw_body
            .extend_from_slice(&(key_len as u32).to_le_bytes());
        self.raw_body
            .extend_from_slice(&(payload_len as u32).to_le_bytes());
        if let Some(k) = &record.key {
            self.raw_body.extend_from_slice(k);
        }
        for (k, v) in &record.headers {
            self.raw_body
                .extend_from_slice(&(k.len() as u16).to_le_bytes());
            self.raw_body.extend_from_slice(k);
            self.raw_body
                .extend_from_slice(&(v.len() as u32).to_le_bytes());
            self.raw_body.extend_from_slice(v);
        }
        self.raw_body.extend_from_slice(&record.payload);

        self.last_offset_delta = offset_delta;
        self.record_count += 1;
        Ok(())
    }

    /// Finalizes the batch: compresses the body per the configured codec
    /// policy, computes the CRC over the stored (possibly compressed)
    /// bytes, and writes the 40-byte header into the buffer's reserved
    /// prefix. The returned `Bytes` is the exact buffer that goes to disk.
    pub fn build(self) -> Result<Bytes> {
        if self.record_count == 0 {
            return Err(BusError::EmptyBatch);
        }

        let raw_len = self.raw_body.len() - BATCH_HEADER_LEN;
        let want_compress = match self.codec {
            Some(Codec::None) => false,
            Some(Codec::Lz4) => true,
            None => raw_len > LZ4_COMPRESS_THRESHOLD,
        };
        seal_batch(
            self.raw_body,
            want_compress,
            BatchHeader {
                body_len: 0,
                base_offset: self.base_offset,
                record_count: self.record_count,
                last_offset_delta: self.last_offset_delta,
                base_timestamp_ms: self.base_timestamp_ms.unwrap_or(0),
                magic_version: MAGIC_V1,
                flags: 0,
                producer_epoch: self.producer_epoch,
                crc32c: 0,
            },
        )
    }
}

/// Finishes a batch buffer whose first `BATCH_HEADER_LEN` bytes are a
/// reserved header slot and whose rest is the raw record body: lz4-compresses
/// the body when `compress` is set and that actually shrinks it, then writes
/// `header` into the slot with its `body_len`, codec bits and `crc32c` filled
/// in from what is stored - the checksum last, since a version 2 one covers
/// the other two. The returned `Bytes` is the exact buffer that goes to disk.
fn seal_batch(raw: Vec<u8>, compress: bool, mut header: BatchHeader) -> Result<Bytes> {
    let raw_len = raw.len() - BATCH_HEADER_LEN;
    let (codec, mut out): (Codec, Vec<u8>) = if compress {
        let compressed = lz4_flex::block::compress_prepend_size(&raw[BATCH_HEADER_LEN..]);
        if compressed.len() < raw_len {
            let mut out = Vec::with_capacity(BATCH_HEADER_LEN + compressed.len());
            out.resize(BATCH_HEADER_LEN, 0);
            out.extend_from_slice(&compressed);
            (Codec::Lz4, out)
        } else {
            (Codec::None, raw)
        }
    } else {
        (Codec::None, raw)
    };

    let body_len = out.len() - BATCH_HEADER_LEN;
    if body_len > u32::MAX as usize {
        return Err(BusError::BatchTooLarge { len: body_len });
    }
    header.body_len = body_len as u32;
    header.flags = (header.flags & !FLAG_CODEC_MASK) | codec as u16;
    header.crc32c = header.checksum(&out[BATCH_HEADER_LEN..]);
    let header_buf: &mut [u8; BATCH_HEADER_LEN] =
        (&mut out[..BATCH_HEADER_LEN]).try_into().unwrap();
    header.encode(header_buf);
    Ok(Bytes::from(out))
}

/// A parsed, CRC-validated, decompressed batch ready for record iteration.
/// When the batch is stored uncompressed, `body` is a zero-copy slice of the
/// input `Bytes`; lz4-compressed batches pay one decompression copy here.
#[derive(Debug, Clone)]
pub struct BatchView {
    header: BatchHeader,
    body: Bytes,
}

impl BatchView {
    /// Parses one batch (header + stored body) out of `raw`. `raw` may carry
    /// trailing bytes belonging to the next batch - only `body_len` bytes
    /// after the header are consumed and CRC-checked. A compacted batch is
    /// also checked record by record (`validate_records`): its offset range
    /// is what readers skip by and what a follower's log end advances by.
    pub fn parse(raw: Bytes) -> Result<Self> {
        if raw.len() < BATCH_HEADER_LEN {
            return Err(BusError::TruncatedBatch {
                needed: BATCH_HEADER_LEN,
                available: raw.len(),
            });
        }
        let header = BatchHeader::decode(&raw[..BATCH_HEADER_LEN])?;
        let needed = header.wire_len()?;
        if raw.len() < needed {
            return Err(BusError::TruncatedBatch {
                needed,
                available: raw.len(),
            });
        }
        let stored_body = raw.slice(BATCH_HEADER_LEN..needed);

        header.verify_checksum(&stored_body)?;
        header.check_offsets()?;

        let body = match header.codec()? {
            Codec::None => stored_body,
            Codec::Lz4 => {
                let decompressed = lz4_flex::block::decompress_size_prepended(&stored_body)
                    .map_err(|e| BusError::Compression(e.to_string()))?;
                Bytes::from(decompressed)
            }
        };

        let view = BatchView { header, body };
        if header.is_compacted() {
            view.validate_records()?;
        }
        Ok(view)
    }

    /// Whether the body holds exactly the records the header promises:
    /// `record_count` of them, their `offset_delta`s strictly increasing and
    /// within `last_offset_delta` - for version 1 exactly 0, 1, 2, ... - and
    /// no byte after the last one.
    pub(crate) fn validate_records(&self) -> Result<()> {
        let header = &self.header;
        let invalid = |reason| BusError::BatchRecordsInvalid {
            base_offset: header.base_offset,
            magic_version: header.magic_version,
            reason,
        };
        let mut iter = self.records();
        let mut previous: Option<u32> = None;
        let mut seen = 0u32;
        while let Some(item) = iter.next_with_range() {
            let delta = item?.0.offset_delta;
            if previous.is_some_and(|p| delta <= p) {
                return Err(invalid("record offsets do not strictly increase"));
            }
            if delta > header.last_offset_delta {
                return Err(invalid("a record lies past the batch's last offset"));
            }
            if !header.is_compacted() && delta != seen {
                return Err(invalid("a version 1 batch skips an offset"));
            }
            previous = Some(delta);
            seen += 1;
        }
        if iter.pos != self.body.len() {
            return Err(invalid("bytes follow the last record"));
        }
        Ok(())
    }

    /// Total on-wire length of this batch (header + stored body), i.e. what
    /// `parse` consumed from the front of its input.
    pub fn wire_len(&self) -> usize {
        BATCH_HEADER_LEN + self.header.body_len as usize
    }

    pub fn header(&self) -> &BatchHeader {
        &self.header
    }

    pub fn records(&self) -> RecordIter<'_> {
        RecordIter {
            body: &self.body,
            pos: 0,
            remaining: self.header.record_count,
        }
    }

    /// Iterates only the records whose absolute offset
    /// (`header.base_offset + offset_delta`) is `>= from_offset`.
    ///
    /// `PartitionReader::fetch_from_offset` returns whole batches: its
    /// sparse index only gives a *floor* position, so the first returned
    /// batch may start before the requested offset, same as Kafka. Callers
    /// that need to resume reading from an exact offset should drive
    /// iteration through this helper on the first batch of a fetch result
    /// rather than `records()` directly, instead of re-deriving the filter
    /// themselves. In a compacted batch `from_offset` may name a removed
    /// record; the first record yielded is then the next one still present.
    pub fn records_from(&self, from_offset: u64) -> impl Iterator<Item = Result<RecordView>> + '_ {
        let base = self.header.base_offset;
        self.records().filter(move |r| match r {
            Ok(rv) => base + rv.offset_delta as u64 >= from_offset,
            Err(_) => true,
        })
    }

    /// This batch without the records `keep` rejects, given each record's
    /// absolute offset: `None` when it keeps them all, otherwise the
    /// rewritten batch (`MAGIC_COMPACTED`) and how many records it lost.
    /// Kept records are copied byte for byte, flags included, so a record
    /// flag this build does not know survives the rewrite. The rewritten
    /// batch keeps this one's offsets, timestamps, producer epoch and
    /// codec choice; one that loses every record is a header-only batch.
    /// A batch whose records do not match its header is refused first:
    /// sealed again under a fresh, valid checksum, the damage would stick.
    pub(crate) fn retain_records(
        &self,
        mut keep: impl FnMut(u64, &RecordView) -> bool,
    ) -> Result<Option<(Bytes, u32)>> {
        self.validate_records()?;
        let base = self.header.base_offset;
        let mut raw = Vec::with_capacity(BATCH_HEADER_LEN + self.body.len());
        raw.resize(BATCH_HEADER_LEN, 0);
        let mut kept = 0u32;
        let mut removed = 0u32;
        let mut iter = self.records();
        while let Some(item) = iter.next_with_range() {
            let (record, range) = item?;
            if keep(base + u64::from(record.offset_delta), &record) {
                raw.extend_from_slice(&self.body[range]);
                kept += 1;
            } else {
                removed += 1;
            }
        }
        if removed == 0 {
            return Ok(None);
        }
        let compress = self.header.codec()? == Codec::Lz4;
        let rewritten = seal_batch(
            raw,
            compress,
            BatchHeader {
                body_len: 0,
                record_count: kept,
                magic_version: MAGIC_COMPACTED,
                crc32c: 0,
                ..self.header
            },
        )?;
        Ok(Some((rewritten, removed)))
    }
}

/// A decoded record, borrowed zero-copy (via `Bytes::slice` refcount bumps,
/// no memcpy) from the batch's decompressed body.
#[derive(Debug, Clone)]
pub struct RecordView {
    pub offset_delta: u32,
    pub ts_delta_ms: i32,
    pub schema_id: u32,
    pub external: bool,
    pub key: Option<Bytes>,
    pub headers: SmallVec<[HeaderPair; 4]>,
    pub payload: Bytes,
}

pub struct RecordIter<'a> {
    body: &'a Bytes,
    pos: usize,
    remaining: u32,
}

impl<'a> Iterator for RecordIter<'a> {
    type Item = Result<RecordView>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_with_range()
            .map(|item| item.map(|(record, _)| record))
    }
}

impl<'a> RecordIter<'a> {
    /// The next record together with its whole byte range in the
    /// decompressed body, `rec_len` prefix included - what a rewrite copies
    /// to keep the record.
    fn next_with_range(&mut self) -> Option<Result<(RecordView, std::ops::Range<usize>)>> {
        if self.remaining == 0 {
            return None;
        }
        let start = self.pos;
        let item = self.decode_one();
        if item.is_err() {
            // A malformed record poisons the rest of the iteration: `pos`
            // cannot be trusted to point at the next record boundary, so
            // stop instead of decoding garbage as if it were a fresh
            // record header.
            self.remaining = 0;
        }
        Some(item.map(|record| (record, start..self.pos)))
    }

    /// Reads a `u32`/`u16` field at `p..p+width` if it fits within `buf`;
    /// otherwise reports a `TruncatedBatch` naming the field.
    fn checked_range(buf_len: usize, p: usize, len: usize, field: &'static str) -> Result<()> {
        let end = p.checked_add(len).ok_or(BusError::RecordFieldOutOfBounds {
            field,
            pos: p,
            len,
            record_end: buf_len,
        })?;
        if end > buf_len {
            return Err(BusError::RecordFieldOutOfBounds {
                field,
                pos: p,
                len,
                record_end: buf_len,
            });
        }
        Ok(())
    }

    fn decode_one(&mut self) -> Result<RecordView> {
        let buf = self.body;
        if buf.len() < self.pos + 4 {
            return Err(BusError::TruncatedBatch {
                needed: self.pos + 4,
                available: buf.len(),
            });
        }
        let rec_len = u32::from_le_bytes(buf[self.pos..self.pos + 4].try_into().unwrap()) as usize;
        if rec_len < RECORD_FIXED_LEN - 4 {
            return Err(BusError::TruncatedBatch {
                needed: RECORD_FIXED_LEN,
                available: rec_len + 4,
            });
        }
        let record_end = self
            .pos
            .checked_add(4)
            .and_then(|p| p.checked_add(rec_len))
            .ok_or(BusError::RecordFieldOutOfBounds {
                field: "rec_len",
                pos: self.pos,
                len: rec_len,
                record_end: buf.len(),
            })?;
        if buf.len() < record_end {
            return Err(BusError::TruncatedBatch {
                needed: record_end,
                available: buf.len(),
            });
        }

        let mut p = self.pos + 4;
        let offset_delta = u32::from_le_bytes(buf[p..p + 4].try_into().unwrap());
        p += 4;
        let ts_delta_ms = i32::from_le_bytes(buf[p..p + 4].try_into().unwrap());
        p += 4;
        let schema_id = u32::from_le_bytes(buf[p..p + 4].try_into().unwrap());
        p += 4;
        let header_count = u16::from_le_bytes(buf[p..p + 2].try_into().unwrap());
        p += 2;
        let flags = u16::from_le_bytes(buf[p..p + 2].try_into().unwrap());
        p += 2;
        let key_len = u32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as usize;
        p += 4;
        let payload_len = u32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as usize;
        p += 4;

        // Every variable-length field below is validated to land within
        // `record_end` - the record's *own* declared boundary, not merely
        // the whole buffer - before it is ever sliced. `Bytes::slice`
        // panics on an out-of-range index; a batch with a maliciously (or
        // corruption-induced) large `key_len`/`payload_len` that would
        // otherwise still fall inside the buffer but past this record's
        // end must be rejected, not silently handed back as if it were
        // this record's data.
        Self::checked_range(record_end, p, key_len, "key_len")?;
        let key = if key_len > 0 {
            let k = self.body.slice(p..p + key_len);
            p += key_len;
            Some(k)
        } else {
            None
        };

        let mut headers = SmallVec::new();
        for _ in 0..header_count {
            Self::checked_range(record_end, p, 2, "header_key_len")?;
            let klen = u16::from_le_bytes(buf[p..p + 2].try_into().unwrap()) as usize;
            p += 2;
            Self::checked_range(record_end, p, klen, "header_key")?;
            let hk = self.body.slice(p..p + klen);
            p += klen;
            Self::checked_range(record_end, p, 4, "header_val_len")?;
            let vlen = u32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
            Self::checked_range(record_end, p, vlen, "header_val")?;
            let hv = self.body.slice(p..p + vlen);
            p += vlen;
            headers.push((hk, hv));
        }

        Self::checked_range(record_end, p, payload_len, "payload_len")?;
        let payload = self.body.slice(p..p + payload_len);
        p += payload_len;
        if p != record_end {
            return Err(BusError::RecordFieldOutOfBounds {
                field: "record_trailer",
                pos: p,
                len: 0,
                record_end,
            });
        }

        self.pos = record_end;
        self.remaining -= 1;

        Ok(RecordView {
            offset_delta,
            ts_delta_ms,
            schema_id,
            external: flags & RECORD_FLAG_EXTERNAL != 0,
            key,
            headers,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(n: usize) -> Bytes {
        Bytes::from(vec![0xAB; n])
    }

    #[test]
    fn roundtrip_multiple_records_with_key_and_headers() {
        let mut b = BatchBuilder::new(0, 1);
        for i in 0..5u32 {
            let rec = RecordInput::new(payload(32), 2_000 + i as i64 * 10)
                .with_key(Bytes::from(format!("key-{i}")))
                .with_header("tf.actor", "unit-test")
                .with_header("tf.org", "org-1")
                .with_schema_id(42);
            b.push(rec).unwrap();
        }
        let raw = b.build().unwrap();
        let view = BatchView::parse(raw).unwrap();
        assert_eq!(view.header().record_count, 5);
        assert_eq!(view.header().last_offset_delta, 4);

        let records: Vec<_> = view.records().collect::<Result<_>>().unwrap();
        assert_eq!(records.len(), 5);
        for (i, rec) in records.iter().enumerate() {
            assert_eq!(rec.offset_delta, i as u32);
            assert_eq!(rec.ts_delta_ms, i as i32 * 10);
            assert_eq!(rec.schema_id, 42);
            assert_eq!(rec.key.as_deref(), Some(format!("key-{i}").as_bytes()));
            assert_eq!(rec.headers.len(), 2);
            assert_eq!(rec.headers[0].1.as_ref(), b"unit-test");
        }
    }

    #[test]
    fn crc_mismatch_is_detected() {
        let mut b = BatchBuilder::new(0, 1);
        b.push(RecordInput::new(payload(8), 0)).unwrap();
        let raw = b.build().unwrap();
        let mut corrupted = raw.to_vec();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xFF; // flip a payload byte, header's CRC now stale
        let err = BatchView::parse(Bytes::from(corrupted)).unwrap_err();
        assert!(matches!(err, BusError::CrcMismatch { .. }));
    }

    /// A record whose `payload_len` claims far more bytes than remain in
    /// the record (and would even reach past the whole batch buffer) must
    /// be rejected with a clean error, never a `Bytes::slice` panic.
    #[test]
    fn malicious_field_lengths_are_rejected_not_panicking() {
        let mut b = BatchBuilder::new(0, 1);
        b.push(RecordInput::new(payload(8), 0)).unwrap();
        let raw = b.build().unwrap();
        let mut corrupted = raw.to_vec();

        // payload_len lives at header(40) + rec_len(4) + offset_delta(4)
        // + ts_delta(4) + schema_id(4) + header_count(2) + flags(2)
        // + key_len(4) = byte 64, a u32.
        let payload_len_pos = BATCH_HEADER_LEN + 4 + 4 + 4 + 4 + 2 + 2 + 4;
        corrupted[payload_len_pos..payload_len_pos + 4]
            .copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());

        // CRC no longer matches the mutated body, so recompute it - this
        // test targets the *field-bounds* check inside record decoding,
        // not CRC validation, and must reach that code path.
        let stored_body = &corrupted[BATCH_HEADER_LEN..];
        let crc = crc32c::crc32c(stored_body);
        corrupted[36..40].copy_from_slice(&crc.to_le_bytes());

        let view = BatchView::parse(Bytes::from(corrupted)).unwrap();
        let err = view.records().collect::<Result<Vec<_>>>().unwrap_err();
        assert!(matches!(err, BusError::RecordFieldOutOfBounds { .. }));
    }

    /// Version 1 stays as every existing log holds it: the checksum covers
    /// the body alone.
    #[test]
    fn a_version_1_checksum_covers_the_body_only() {
        let mut b = BatchBuilder::new(0, 1);
        b.push(RecordInput::new(payload(8), 0)).unwrap();
        let raw = b.build().unwrap();
        let header = BatchHeader::decode(&raw).unwrap();
        assert_eq!(header.magic_version, MAGIC_V1);
        assert_eq!(header.crc32c, crc32c::crc32c(&raw[BATCH_HEADER_LEN..]));
    }

    /// Records 100 and 102 of three, as a rewrite leaves them: a version 2
    /// batch over offsets 100-102.
    fn compacted() -> Bytes {
        let mut b = BatchBuilder::new(100, 1);
        for ts in 0..3 {
            b.push(RecordInput::new(payload(8), ts)).unwrap();
        }
        let view = BatchView::parse(b.build().unwrap()).unwrap();
        let (raw, _) = view
            .retain_records(|offset, _| offset != 101)
            .unwrap()
            .unwrap();
        raw
    }

    /// `raw` changed by `edit` - header and stored body - and checksummed
    /// again, as a buggy or forged copy would carry it.
    fn resealed(raw: &Bytes, edit: impl FnOnce(&mut BatchHeader, &mut [u8])) -> Bytes {
        let mut out = raw.to_vec();
        let mut header = BatchHeader::decode(&out).unwrap();
        edit(&mut header, &mut out[BATCH_HEADER_LEN..]);
        header.crc32c = header.checksum(&out[BATCH_HEADER_LEN..]);
        header.encode((&mut out[..BATCH_HEADER_LEN]).try_into().unwrap());
        Bytes::from(out)
    }

    /// Every header field of a version 2 batch but the length and the
    /// checksum itself is under its checksum: a damaged count, offset or
    /// end is caught before anything trusts it.
    #[test]
    fn a_version_2_checksum_covers_the_header() {
        let raw = compacted();
        assert_eq!(
            BatchView::parse(raw.clone()).unwrap().header().record_count,
            2
        );
        for at in 4..36 {
            let mut damaged = raw.to_vec();
            damaged[at] ^= 0x01;
            let err = BatchView::parse(Bytes::from(damaged)).err();
            let expected = if (28..30).contains(&at) {
                matches!(err, Some(BusError::BadMagic(_)))
            } else {
                matches!(err, Some(BusError::CrcMismatch { .. }))
            };
            assert!(expected, "header byte {at}: {err:?}");
        }
    }

    /// A version 2 batch whose header disagrees with its records is refused
    /// even with a matching checksum.
    #[test]
    fn a_checksummed_version_2_batch_must_agree_with_its_records() {
        let raw = compacted();
        let view = BatchView::parse(raw.clone()).unwrap();
        assert_eq!(view.header().last_offset_delta, 2);
        // Past the second record's `rec_len` prefix.
        let second_delta_at = view.records().next_with_range().unwrap().unwrap().1.end + 4;

        type Edit = Box<dyn FnOnce(&mut BatchHeader, &mut [u8])>;
        let records_invalid = |e: &BusError| matches!(e, BusError::BatchRecordsInvalid { .. });
        let cases: [(&str, Edit, fn(&BusError) -> bool); 5] = [
            (
                "fewer records claimed than held",
                Box::new(|h, _| h.record_count = 1),
                records_invalid,
            ),
            (
                "more records claimed than held",
                Box::new(|h, _| h.record_count = 3),
                |e| matches!(e, BusError::TruncatedBatch { .. }),
            ),
            (
                "a record past the last offset",
                Box::new(|h, _| h.last_offset_delta = 1),
                records_invalid,
            ),
            (
                "record offsets out of order",
                Box::new(move |_, body| {
                    body[second_delta_at..second_delta_at + 4].copy_from_slice(&0u32.to_le_bytes())
                }),
                records_invalid,
            ),
            (
                "offsets past the largest one",
                Box::new(|h, _| h.base_offset = u64::MAX - 1),
                |e| matches!(e, BusError::BatchOffsetsInvalid { .. }),
            ),
        ];
        for (case, edit, expected) in cases {
            let err = BatchView::parse(resealed(&raw, edit)).err();
            assert!(err.as_ref().is_some_and(expected), "{case}: {err:?}");
        }
    }
}
