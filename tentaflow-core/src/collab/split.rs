// =============================================================================
// File: collab/split.rs - cuts a Yjs v1 update into self-contained updates of
//       bounded size: the sync of a large document reaches a browser that
//       holds at most `COLLAB_PART_PENDING_MAX_BYTES` of one unfinished
//       message, and Core's own rows stay within what one replicated
//       operation carries. A string or array struct larger than the budget is
//       cut into structs of the same client whose clocks continue (UTF-16
//       units for strings) and whose origin is the previous unit, exactly as
//       Yjs splits an item; a large delete set is cut by client and range.
//       Yjs integrates pieces in any order (a struct whose origin has not
//       arrived waits as pending), and together they are the original update.
// Example: for piece in split::pieces(&diff, SYNC_PIECE_BYTES)? { send(piece) }
// =============================================================================

use tentaflow_sdk_spec::protocol::collab::COLLAB_PART_PENDING_MAX_BYTES;

/// A struct that cannot be cut (an embed, a binary, a type) may stand alone
/// in a piece up to this size: still within what a browser holds of one
/// unfinished message, with the frame's own fields.
pub const SINGLE_STRUCT_MAX_BYTES: usize = COLLAB_PART_PENDING_MAX_BYTES - 64 * 1024;

/// Bytes a piece adds around its structs: four varint headers and the empty
/// delete set.
const PIECE_OVERHEAD: usize = 4 * 10 + 1;

/// The update cannot be cut: one uncuttable struct is larger than
/// [`SINGLE_STRUCT_MAX_BYTES`], or the bytes are not a Yjs v1 update.
#[derive(Debug, PartialEq, Eq)]
pub enum SplitError {
    TooLarge,
    Malformed,
}

/// `update` itself when it fits `budget`, otherwise pieces of at most
/// `budget` bytes each (a single uncuttable struct up to
/// [`SINGLE_STRUCT_MAX_BYTES`]).
pub fn pieces(update: &[u8], budget: usize) -> Result<Vec<Vec<u8>>, SplitError> {
    if update.len() <= budget {
        return Ok(vec![update.to_vec()]);
    }
    let room = budget.saturating_sub(PIECE_OVERHEAD).max(64);
    let mut r = Reader {
        data: update,
        at: 0,
    };
    let mut out = Vec::new();
    let clients = r.uint()?;
    for _ in 0..clients {
        let structs = r.uint()?;
        let client = r.uint()?;
        let mut clock = r.uint()?;
        let mut piece = Piece::new(client, clock);
        for _ in 0..structs {
            let start = r.at;
            let parsed = r.read_struct()?;
            let bytes = &update[start..r.at];
            let chunks = if bytes.len() > room {
                cut_struct(update, start..r.at, &parsed, client, clock, room)?
            } else {
                vec![(bytes.to_vec(), parsed.len)]
            };
            for (chunk, len) in chunks {
                if chunk.len() > SINGLE_STRUCT_MAX_BYTES {
                    return Err(SplitError::TooLarge);
                }
                if piece.count > 0 && piece.len() + chunk.len() > budget {
                    out.push(piece.finish(&[0]));
                    piece = Piece::new(client, clock);
                }
                piece.push(&chunk);
                clock += len;
            }
        }
        if piece.count > 0 {
            out.push(piece.finish(&[0]));
        }
    }
    let mut sets = cut_delete_set(&update[r.at..], room)?
        .into_iter()
        .peekable();
    // The last piece takes the first delete set in place of its empty one
    // when it fits; every other set (all of them for an update that only
    // deletes) goes in a piece of its own.
    if let Some(last) = out.last_mut() {
        if let Some(set) = sets.next_if(|set| last.len() - 1 + set.len() <= budget) {
            last.pop();
            last.extend_from_slice(&set);
        }
    }
    out.extend(sets.map(|set| [&[0u8][..], &set].concat()));
    Ok(out)
}

/// What [`Reader::read_struct`] learned about one struct.
struct Parsed {
    info: u8,
    /// Clock length.
    len: u64,
    /// Offset in the update where the content starts (after info, origins
    /// and parent).
    content_at: usize,
    /// Offsets of the encoded right origin, copied into every cut.
    right: Option<(usize, usize)>,
}

/// Cuts one oversized struct (`span` of `update`, described by `parsed`)
/// into structs of at most about `room` bytes each. Strings are
/// cut at char boundaries (a UTF-16 pair stays whole), JSON and Any arrays
/// between elements; any other struct stays whole.
fn cut_struct(
    update: &[u8],
    span: std::ops::Range<usize>,
    parsed: &Parsed,
    client: u64,
    clock: u64,
    room: usize,
) -> Result<Vec<(Vec<u8>, u64)>, SplitError> {
    let mut r = Reader {
        data: update,
        at: parsed.content_at,
    };
    // Units of the content, read as the cut walks them (a 20 MB string
    // never becomes a list of its chars): byte range of the encoded unit,
    // clock length.
    let kind = parsed.info & 0x1f;
    let mut units: Box<dyn Iterator<Item = Result<(usize, usize, u64), SplitError>> + '_> =
        match kind {
            4 => {
                let len = r.uint()?;
                let from = r.at;
                r.skip(len)?;
                let text =
                    std::str::from_utf8(&update[from..r.at]).map_err(|_| SplitError::Malformed)?;
                Box::new(text.char_indices().map(move |(offset, ch)| {
                    let at = from + offset;
                    Ok((at, at + ch.len_utf8(), ch.len_utf16() as u64))
                }))
            }
            2 | 8 => {
                let count = r.uint()?;
                let mut left = count;
                Box::new(std::iter::from_fn(move || {
                    if left == 0 {
                        return None;
                    }
                    left -= 1;
                    let from = r.at;
                    let read = if kind == 2 {
                        r.string().map(|_| ())
                    } else {
                        r.any()
                    };
                    Some(read.map(|()| (from, r.at, 1)))
                }))
            }
            _ => return Ok(vec![(update[span].to_vec(), parsed.len)]),
        };
    let head = &update[span.start..parsed.content_at];
    let mut out = Vec::new();
    let mut offset = 0u64;
    let mut next = units.next().transpose()?;
    while next.is_some() {
        let mut encoded = if out.is_empty() {
            head.to_vec()
        } else {
            // A cut continues the previous unit of the same client: its
            // origin is that unit, its parent follows from it.
            let mut h = vec![(parsed.info & 0x1f) | 0x80 | (parsed.info & 0x40)];
            write_uint(&mut h, client);
            write_uint(&mut h, clock + offset - 1);
            if let Some((from, to)) = parsed.right {
                h.extend_from_slice(&update[from..to]);
            }
            h
        };
        let mut body = Vec::new();
        let mut count = 0u64;
        let mut len = 0u64;
        while let Some((from, to, unit_len)) = next {
            if count > 0 && encoded.len() + body.len() + (to - from) + 10 > room {
                break;
            }
            body.extend_from_slice(&update[from..to]);
            count += 1;
            len += unit_len;
            next = units.next().transpose()?;
        }
        // A string carries its byte length, an array its element count.
        write_uint(
            &mut encoded,
            if kind == 4 { body.len() as u64 } else { count },
        );
        encoded.extend_from_slice(&body);
        out.push((encoded, len));
        offset += len;
    }
    Ok(out)
}

/// The delete set cut into sets of at most about `room` bytes; none when it
/// is empty.
fn cut_delete_set(delete_set: &[u8], room: usize) -> Result<Vec<Vec<u8>>, SplitError> {
    if delete_set == [0] {
        return Ok(Vec::new());
    }
    if delete_set.len() <= room {
        return Ok(vec![delete_set.to_vec()]);
    }
    let mut r = Reader {
        data: delete_set,
        at: 0,
    };
    let mut out = Vec::new();
    let mut set: Vec<(u64, Vec<(u64, u64)>)> = Vec::new();
    // Upper bound of the encoded size: 10 bytes per varint.
    let mut bytes = 10;
    for _ in 0..r.uint()? {
        let client = r.uint()?;
        let ranges = r.uint()?;
        set.push((client, Vec::new()));
        bytes += 20;
        for _ in 0..ranges {
            let range = (r.uint()?, r.uint()?);
            if bytes + 20 > room {
                out.push(encode_delete_set(&set));
                set = vec![(client, Vec::new())];
                bytes = 30;
            }
            set.last_mut().expect("pushed above").1.push(range);
            bytes += 20;
        }
    }
    if set.iter().any(|(_, ranges)| !ranges.is_empty()) {
        out.push(encode_delete_set(&set));
    }
    Ok(out)
}

fn encode_delete_set(set: &[(u64, Vec<(u64, u64)>)]) -> Vec<u8> {
    let set: Vec<_> = set.iter().filter(|(_, r)| !r.is_empty()).collect();
    let mut out = Vec::new();
    write_uint(&mut out, set.len() as u64);
    for (client, ranges) in set {
        write_uint(&mut out, *client);
        write_uint(&mut out, ranges.len() as u64);
        for (clock, len) in ranges {
            write_uint(&mut out, *clock);
            write_uint(&mut out, *len);
        }
    }
    out
}

/// One client's run of consecutive structs.
struct Piece {
    body: Vec<u8>,
    count: u64,
    client: u64,
    clock: u64,
}

impl Piece {
    fn new(client: u64, clock: u64) -> Self {
        Self {
            body: Vec::new(),
            count: 0,
            client,
            clock,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.body.extend_from_slice(bytes);
        self.count += 1;
    }

    /// Upper bound of the finished size.
    fn len(&self) -> usize {
        self.body.len() + PIECE_OVERHEAD
    }

    fn finish(self, delete_set: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.body.len() + PIECE_OVERHEAD);
        write_uint(&mut out, 1);
        write_uint(&mut out, self.count);
        write_uint(&mut out, self.client);
        write_uint(&mut out, self.clock);
        out.extend_from_slice(&self.body);
        out.extend_from_slice(delete_set);
        out
    }
}

fn write_uint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// lib0 v1 reading, only as far as struct boundaries need.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, SplitError> {
        let b = *self.data.get(self.at).ok_or(SplitError::Malformed)?;
        self.at += 1;
        Ok(b)
    }

    fn uint(&mut self) -> Result<u64, SplitError> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            if shift >= 64 {
                return Err(SplitError::Malformed);
            }
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    fn skip(&mut self, n: u64) -> Result<(), SplitError> {
        let n = usize::try_from(n).map_err(|_| SplitError::Malformed)?;
        let end = self.at.checked_add(n).ok_or(SplitError::Malformed)?;
        if end > self.data.len() {
            return Err(SplitError::Malformed);
        }
        self.at = end;
        Ok(())
    }

    /// A string; returns its length in UTF-16 units (a Yjs string clock).
    fn string(&mut self) -> Result<u64, SplitError> {
        let len = self.uint()?;
        let start = self.at;
        self.skip(len)?;
        let text =
            std::str::from_utf8(&self.data[start..self.at]).map_err(|_| SplitError::Malformed)?;
        Ok(text.encode_utf16().count() as u64)
    }

    fn any(&mut self) -> Result<(), SplitError> {
        match self.byte()? {
            127 | 126 | 121 | 120 => Ok(()),
            125 => {
                while self.byte()? & 0x80 != 0 {}
                Ok(())
            }
            124 => self.skip(4),
            123 | 122 => self.skip(8),
            119 => self.string().map(|_| ()),
            118 => {
                for _ in 0..self.uint()? {
                    self.string()?;
                    self.any()?;
                }
                Ok(())
            }
            117 => {
                for _ in 0..self.uint()? {
                    self.any()?;
                }
                Ok(())
            }
            116 => {
                let len = self.uint()?;
                self.skip(len)
            }
            _ => Err(SplitError::Malformed),
        }
    }

    /// Reads one struct, leaving the reader past its end.
    fn read_struct(&mut self) -> Result<Parsed, SplitError> {
        let info = self.byte()?;
        if matches!(info & 0x1f, 0 | 10) {
            // GC and Skip: a length only.
            let len = self.uint()?;
            return Ok(Parsed {
                info,
                len,
                content_at: self.at,
                right: None,
            });
        }
        if info & 0x80 != 0 {
            self.uint()?;
            self.uint()?;
        }
        let mut right = None;
        if info & 0x40 != 0 {
            let from = self.at;
            self.uint()?;
            self.uint()?;
            right = Some((from, self.at));
        }
        if info & 0xc0 == 0 {
            if self.uint()? == 1 {
                self.string()?;
            } else {
                self.uint()?;
                self.uint()?;
            }
            if info & 0x20 != 0 {
                self.string()?;
            }
        }
        let content_at = self.at;
        let len = match info & 0x1f {
            // Deleted.
            1 => self.uint()?,
            // JSON: strings.
            2 => {
                let len = self.uint()?;
                for _ in 0..len {
                    self.string()?;
                }
                len
            }
            // Binary.
            3 => {
                let len = self.uint()?;
                self.skip(len)?;
                1
            }
            4 => self.string()?,
            // Embed.
            5 => {
                self.string()?;
                1
            }
            // Format: key, value.
            6 => {
                self.string()?;
                self.string()?;
                1
            }
            // Type; XmlElement and XmlHook carry a name.
            7 => {
                let type_ref = self.uint()?;
                if type_ref == 3 || type_ref == 5 {
                    self.string()?;
                }
                1
            }
            // Any.
            8 => {
                let len = self.uint()?;
                for _ in 0..len {
                    self.any()?;
                }
                len
            }
            // Doc: guid, options.
            9 => {
                self.string()?;
                self.any()?;
                1
            }
            _ => return Err(SplitError::Malformed),
        };
        Ok(Parsed {
            info,
            len,
            content_at,
            right,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::pieces;
    use yrs::updates::decoder::Decode;
    use yrs::{GetString, ReadTxn, StateVector, Text, Transact, Update};

    /// One text struct far over the budget (multi-byte chars at the cuts)
    /// and a delete set spread over many ranges arrive as pieces within the
    /// budget that rebuild the same document in any order.
    #[test]
    fn an_oversized_struct_and_delete_set_rebuild_in_any_order() {
        let doc = yrs::Doc::with_client_id(7);
        let text = doc.get_or_insert_text("t");
        let unit = "zażółć gęślą jaźń ";
        text.insert(&mut doc.transact_mut(), 0, &unit.repeat(20_000));
        {
            // Offsets are bytes: drop the ASCII "z" opening every fourth
            // unit (`i` bytes are gone before the i-th).
            let mut txn = doc.transact_mut();
            for i in 0..5_000u32 {
                text.remove_range(&mut txn, i * 4 * unit.len() as u32 - i, 1);
            }
        }
        let full = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        // Small enough that the delete set (~20 KiB) is cut too.
        let budget = 16 * 1024;
        let cut = pieces(&full, budget).expect("pieces");
        assert!(cut.len() > 3, "{} pieces", cut.len());
        assert!(cut.iter().all(|p| p.len() <= budget), "a piece over budget");
        let expected = text.get_string(&doc.transact());
        for order in [false, true] {
            let copy = yrs::Doc::with_client_id(8);
            let mut txn = copy.transact_mut();
            let mut list: Vec<&Vec<u8>> = cut.iter().collect();
            if order {
                list.reverse();
            }
            for piece in list {
                txn.apply_update(Update::decode_v1(piece).expect("decode"))
                    .expect("apply");
            }
            assert!(txn.store().pending_update().is_none());
            drop(txn);
            let got = copy.get_or_insert_text("t").get_string(&copy.transact());
            assert_eq!(got, expected);
        }
    }

    /// An update that only deletes, with a delete set over the budget,
    /// arrives whole: no fragment of the set is dropped.
    #[test]
    fn an_update_that_only_deletes_keeps_every_deletion() {
        let doc = yrs::Doc::with_client_id(7);
        let text = doc.get_or_insert_text("t");
        // Every insert its own struct, so every deletion its own range.
        for _ in 0..20_000 {
            let len = text.len(&doc.transact());
            text.insert(&mut doc.transact_mut(), len, "ab");
        }
        let base = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let deletes = {
            let mut txn = doc.transact_mut();
            for i in 0..20_000u32 {
                text.remove_range(&mut txn, i, 1);
            }
            txn.encode_update_v1()
        };
        let budget = 16 * 1024;
        assert!(deletes.len() > budget, "{} bytes", deletes.len());
        let cut = pieces(&deletes, budget).expect("pieces");
        assert!(cut.len() > 1 && cut.iter().all(|p| p.len() <= budget));
        let copy = yrs::Doc::with_client_id(8);
        let mut txn = copy.transact_mut();
        txn.apply_update(Update::decode_v1(&base).expect("base"))
            .expect("apply");
        for piece in &cut {
            txn.apply_update(Update::decode_v1(piece).expect("decode"))
                .expect("apply");
        }
        drop(txn);
        let got = copy.get_or_insert_text("t").get_string(&copy.transact());
        assert_eq!(got, text.get_string(&doc.transact()));
        assert_eq!(got, "b".repeat(20_000));
    }
}
