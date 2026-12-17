// =============================================================================
// File: dispatch/collab.rs - browser side of the collab room channel. A
//       `CollabCbor` frame (Join, Update, Presence, Leave, Flush,
//       ApplyMarkdown, Transcribe, ReadAttachment, FetchImage, GetSource,
//       InsertMarkdown, Part) bypasses the generic dispatcher like a UI frame:
//       it takes no dispatch slot and gets no transport response, every
//       answer goes through the connection's collab outbox. Only bytes that
//       are not a client frame at all are a protocol error.
// Example: dispatch::collab::handle_collab_frame(conn_id, &cbor)?;
// =============================================================================

use tentaflow_protocol::message_body::ProtocolError;
use tentaflow_sdk_spec::protocol::collab::COLLAB_FRAME_MAX_BYTES;

use crate::collab::{self, validate};

/// Handles one browser collab frame of an authenticated connection.
pub(crate) fn handle_collab_frame(connection_id: u64, cbor: &[u8]) -> Result<(), ProtocolError> {
    if cbor.len() > COLLAB_FRAME_MAX_BYTES {
        return Err(ProtocolError::bad_request(
            "collab frame exceeds 256 KiB; send it as Part frames",
        ));
    }
    let frame = validate::decode_client_frame(cbor, false)
        .map_err(|r| ProtocolError::bad_request(format!("collab frame refused: {}", r.kind())))?;
    collab::global()
        .on_frame(connection_id, frame)
        .map_err(|r| ProtocolError::bad_request(format!("collab frame refused: {}", r.kind())))
}
