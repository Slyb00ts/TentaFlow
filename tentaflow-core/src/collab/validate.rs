// =============================================================================
// File: collab/validate.rs - checks every byte a browser or an addon puts
//       into a room: Yjs update decoding, the client-id rule (inserts only
//       under the handle's own client ids), size limits and the reassembly
//       of `Part` frames with a per-connection byte budget.
// Example: let update = check_client_update(&data, &[handle.client_id()])?;
// =============================================================================

use std::collections::HashMap;

use tentaflow_sdk_spec::protocol::collab::COLLAB_PART_DATA_MAX_BYTES;
use tentaflow_sdk_spec::CollabFrame;
use yrs::updates::decoder::Decode;
use yrs::{StateVector, Update};

/// One update a browser sends, after reassembly (plan A.4.3).
pub const MAX_UPDATE_BYTES: usize = 4 * 1024 * 1024;
/// Bytes of accepted updates a room holds while they wait for missing
/// predecessors (P0 K6).
pub const MAX_HELD_BYTES: usize = 1024 * 1024;
/// One encoded relative position of a presence frame.
pub const MAX_POSITION_BYTES: usize = 1024;
/// A document id names one parent row; anything longer is not an id.
pub const MAX_DOC_ID_BYTES: usize = 256;
/// Title of a document written without a client.
pub const MAX_TITLE_BYTES: usize = 4 * 1024;
/// URL of an external image (`FetchImage`).
pub const MAX_URL_BYTES: usize = 4 * 1024;
/// Unfinished `Part` messages one connection may have open at once.
const MAX_OPEN_PART_MESSAGES: usize = 16;

/// Why a frame or an update was refused. Never carries document text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a Yjs v1 update, a state vector or a well-formed frame.
    Malformed,
    /// An insert under a client id the sender does not own.
    ForeignClient,
    TooLarge,
}

impl Refusal {
    pub fn kind(self) -> &'static str {
        match self {
            Refusal::Malformed => "malformed",
            Refusal::ForeignClient => "foreign_client",
            Refusal::TooLarge => "too_large",
        }
    }
}

/// A client update that passed [`check_client_update`].
pub struct ClientUpdate {
    pub update: Update,
    /// It inserts something; an update that only deletes cannot grow the
    /// document past its size limit.
    pub inserts: bool,
}

/// Decodes an update from a client and checks that every struct it inserts
/// (deleted ones included) carries one of `allowed` client ids. Its delete
/// set may name anybody's structs: that is ordinary deleting.
pub fn check_client_update(data: &[u8], allowed: &[u64]) -> Result<ClientUpdate, Refusal> {
    if data.len() > MAX_UPDATE_BYTES {
        return Err(Refusal::TooLarge);
    }
    let update = Update::decode_v1(data).map_err(|_| Refusal::Malformed)?;
    let insertions = update.insertions(true);
    let mut clients = insertions.client_ids().peekable();
    let inserts = clients.peek().is_some();
    if clients.any(|client| !allowed.contains(&client.get())) {
        return Err(Refusal::ForeignClient);
    }
    Ok(ClientUpdate { update, inserts })
}

/// Decodes an update an addon built itself (`collab_apply_v1` with
/// `CollabContent::Update`). Its inserts must come from one client id the
/// document has never seen, so no (client, clock) pair can be reused.
pub fn check_addon_update(data: &[u8], known: &StateVector) -> Result<Update, Refusal> {
    if data.len() > MAX_UPDATE_BYTES {
        return Err(Refusal::TooLarge);
    }
    let update = Update::decode_v1(data).map_err(|_| Refusal::Malformed)?;
    let insertions = update.insertions(true);
    let mut clients = insertions.client_ids();
    let first = clients.next();
    if clients.next().is_some() || first.is_some_and(|client| known.contains_client(&client)) {
        return Err(Refusal::ForeignClient);
    }
    Ok(update)
}

/// Decodes the state vector of a `Join`.
pub fn decode_state_vector(data: &[u8]) -> Result<StateVector, Refusal> {
    if data.len() > MAX_UPDATE_BYTES {
        return Err(Refusal::TooLarge);
    }
    StateVector::decode_v1(data).map_err(|_| Refusal::Malformed)
}

/// Reassembles `Part` frames of one connection. Parts of one message may
/// arrive in any order; the sum of unfinished bytes is capped at the
/// receiver's budget (`COLLAB_CORE_PART_PENDING_MAX_BYTES` in Core, which
/// takes the source of a note at its size limit;
/// `COLLAB_PART_PENDING_MAX_BYTES` in a browser).
pub struct PartAssembler {
    messages: HashMap<u32, Partial>,
    pending_bytes: usize,
    budget: usize,
}

struct Partial {
    parts: Vec<Option<Vec<u8>>>,
    received: usize,
}

impl PartAssembler {
    pub fn new(budget: usize) -> Self {
        Self {
            messages: HashMap::new(),
            pending_bytes: 0,
            budget,
        }
    }

    /// Takes one part. `Ok(Some(bytes))` once the message is complete: the
    /// encoded frame it carried. A refused part drops every unfinished
    /// message of the connection, since the sender broke the protocol.
    pub fn push(
        &mut self,
        msg: u32,
        index: u16,
        total: u16,
        data: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, Refusal> {
        let refused = |this: &mut Self, why| {
            this.messages.clear();
            this.pending_bytes = 0;
            Err(why)
        };
        if total < 2 || index >= total || data.is_empty() || data.len() > COLLAB_PART_DATA_MAX_BYTES
        {
            return refused(self, Refusal::Malformed);
        }
        if self.pending_bytes + data.len() > self.budget {
            return refused(self, Refusal::TooLarge);
        }
        if !self.messages.contains_key(&msg) && self.messages.len() >= MAX_OPEN_PART_MESSAGES {
            return refused(self, Refusal::TooLarge);
        }
        let partial = self.messages.entry(msg).or_insert_with(|| Partial {
            parts: vec![None; usize::from(total)],
            received: 0,
        });
        if partial.parts.len() != usize::from(total) {
            return refused(self, Refusal::Malformed);
        }
        let slot = &mut partial.parts[usize::from(index)];
        if slot.is_some() {
            return refused(self, Refusal::Malformed);
        }
        self.pending_bytes += data.len();
        *slot = Some(data);
        partial.received += 1;
        if partial.received < usize::from(total) {
            return Ok(None);
        }
        let Some(partial) = self.messages.remove(&msg) else {
            return Ok(None);
        };
        let mut bytes = Vec::with_capacity(partial.parts.iter().flatten().map(Vec::len).sum());
        for part in partial.parts.into_iter().flatten() {
            self.pending_bytes -= part.len();
            bytes.extend_from_slice(&part);
        }
        Ok(Some(bytes))
    }
}

/// Decodes the frame a browser sent (whole or reassembled). Frames only Core
/// sends are refused, and a `Part` never nests in another one.
pub fn decode_client_frame(bytes: &[u8], reassembled: bool) -> Result<CollabFrame, Refusal> {
    let frame: CollabFrame = crate::addon::host_functions::cbor_io::decode_cbor_exact(bytes)
        .map_err(|_| Refusal::Malformed)?;
    if !frame.from_client() || (reassembled && matches!(frame, CollabFrame::Part { .. })) {
        return Err(Refusal::Malformed);
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::protocol::collab::COLLAB_PART_PENDING_MAX_BYTES;
    use yrs::{Doc, GetString, Options, ReadTxn, Text, Transact};

    fn doc(client: u64) -> Doc {
        let mut options = Options::with_client_id(yrs::ClientID::new(client));
        options.offset_kind = yrs::OffsetKind::Utf16;
        Doc::with_options(options)
    }

    fn typed(client: u64, text: &str) -> Vec<u8> {
        let d = doc(client);
        let t = d.get_or_insert_text("title");
        let mut txn = d.transact_mut();
        t.insert(&mut txn, 0, text);
        txn.encode_update_v1()
    }

    /// Z2: an update inserting under a client id the handle was not given
    /// is refused, also when it is merged with the handle's own; deleting
    /// another client's text is allowed.
    #[test]
    fn inserts_under_a_foreign_client_id_are_refused() {
        let own = typed(7, "zażółć");
        let foreign = typed(8, "gęślą");
        assert!(check_client_update(&own, &[7]).is_ok());
        assert_eq!(
            check_client_update(&foreign, &[7]).err(),
            Some(Refusal::ForeignClient)
        );
        let merged = yrs::merge_updates_v1([own.as_slice(), foreign.as_slice()]).expect("merge");
        assert_eq!(
            check_client_update(&merged, &[7]).err(),
            Some(Refusal::ForeignClient)
        );

        // Client 7 deletes what client 8 wrote: only a delete set names 8.
        let d = doc(7);
        let t = d.get_or_insert_text("title");
        d.transact_mut()
            .apply_update(Update::decode_v1(&foreign).expect("decode"))
            .expect("apply");
        let sv = d.transact().state_vector();
        let delete = {
            let mut txn = d.transact_mut();
            t.remove_range(&mut txn, 0, 2);
            txn.encode_update_v1()
        };
        assert!(check_client_update(&delete, &[7]).is_ok());
        assert_eq!(t.get_string(&d.transact()), "ślą");
        assert!(!sv.is_empty());
        assert_eq!(
            check_client_update(b"\xff\xff", &[7]).err(),
            Some(Refusal::Malformed)
        );
    }

    /// Z5: a message split into parts is reassembled in any order, and the
    /// per-connection budget refuses what would exceed it.
    #[test]
    fn parts_reassemble_and_respect_the_pending_budget() {
        let frame = CollabFrame::Update {
            handle: 1,
            seq: 1,
            data: vec![7; 600 * 1024],
            epoch: 0,
        };
        let encoded = minicbor::to_vec(&frame).expect("encode");
        let parts = CollabFrame::split_into_parts(&encoded, 9).expect("split");
        assert!(parts.len() >= 3);
        let mut asm = PartAssembler::new(COLLAB_PART_PENDING_MAX_BYTES);
        let mut done = None;
        for part in parts.into_iter().rev() {
            let CollabFrame::Part {
                msg,
                index,
                total,
                data,
            } = part
            else {
                unreachable!()
            };
            if let Some(bytes) = asm.push(msg, index, total, data).expect("part") {
                done = Some(bytes);
            }
        }
        let bytes = done.expect("complete");
        assert_eq!(decode_client_frame(&bytes, true).expect("frame"), frame);
        assert_eq!(asm.pending_bytes, 0);

        // Budget: eight full parts fit, the ninth does not.
        let mut asm = PartAssembler::new(COLLAB_PART_PENDING_MAX_BYTES);
        let chunk = vec![1u8; COLLAB_PART_DATA_MAX_BYTES];
        let fit = COLLAB_PART_PENDING_MAX_BYTES / COLLAB_PART_DATA_MAX_BYTES;
        for index in 0..fit {
            assert_eq!(asm.push(1, index as u16, 60, chunk.clone()), Ok(None));
        }
        assert_eq!(
            asm.push(1, fit as u16, 60, chunk.clone()),
            Err(Refusal::TooLarge)
        );
        assert_eq!(asm.pending_bytes, 0);
        // A repeated index is a protocol error.
        assert_eq!(asm.push(2, 0, 3, vec![1]), Ok(None));
        assert_eq!(asm.push(2, 0, 3, vec![1]), Err(Refusal::Malformed));
        // A frame only Core sends never comes from a browser.
        let hello = minicbor::to_vec(&CollabFrame::Resync { handle: 1 }).expect("encode");
        assert_eq!(
            decode_client_frame(&hello, false).err(),
            Some(Refusal::Malformed)
        );
    }
}
