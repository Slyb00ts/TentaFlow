// =============================================================================
// File: mesh/ufp2/send.rs - UFP/2 mesh sender path
// Purpose: turn `(destination_pubkey, MESH_MSG_*, body)` into signed UFP/2
// envelope wire bytes ready to feed into iroh's `send_to_peer`. Replaces
// the legacy `[discriminator || raw_body]` shape one message type at a
// time; existing send paths that have not migrated yet keep using
// `tentaflow_protocol::mesh::MESH_MSG_*` directly.
// =============================================================================

use ed25519_dalek::SigningKey;

use tentaflow_sdk_spec::protocol::frame::{
    envelope::NODE_ID_LEN, error::FrameError, sign::sign_envelope,
};

use super::codec::{build_envelope, encode_envelope};

/// Build, sign, and CBOR-encode a UFP/2 envelope carrying a mesh payload.
/// Returns the wire bytes ready for the iroh stream.
///
/// All four crypto inputs come from the caller's mesh security layer:
/// - `signing_key`: the node's Ed25519 private key (used to sign the envelope).
/// - `source_node_pubkey`: the corresponding public key. MUST match
///   `signing_key.verifying_key()` or `sign_envelope` returns
///   `BodyValidationFailed` - sender-side correctness check.
/// - `destination_node_pubkey`: the trusted peer's pubkey (looked up from
///   the iroh node id by callers).
/// - `epoch`: current policy_epoch for this org (§6.2 revocation flow).
pub fn build_signed_envelope_wire(
    signing_key: &SigningKey,
    source_node_pubkey: [u8; NODE_ID_LEN],
    destination_node_pubkey: [u8; NODE_ID_LEN],
    legacy_discriminator: u8,
    body: Vec<u8>,
    epoch: u32,
) -> Result<Vec<u8>, FrameError> {
    let mut envelope = build_envelope(
        source_node_pubkey,
        destination_node_pubkey,
        legacy_discriminator,
        body,
        epoch,
    );
    sign_envelope(&mut envelope, signing_key)?;
    encode_envelope(&envelope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::protocol::frame::sign::public_key_bytes;

    fn fresh_key() -> SigningKey {
        crate::crypto::generate_signing_key().expect("Losowanie klucza Ed25519")
    }

    #[test]
    fn signed_envelope_rejects_subject_id_mismatch() {
        let key = fresh_key();
        let other = fresh_key();
        let wrong_source = public_key_bytes(&other);
        let dest = [0x22u8; NODE_ID_LEN];
        // source pubkey passed in does NOT match the signing key - sign
        // rejects this before producing wire bytes.
        let r = build_signed_envelope_wire(
            &key,
            wrong_source,
            dest,
            tentaflow_protocol::mesh::MESH_MSG_HEARTBEAT,
            b"x".to_vec(),
            1,
        );
        assert!(r.is_err());
    }
}
