//! Listing continuation tokens: the resume marker sealed with AES-256-GCM
//! under the instance token key, bound to the bucket id, so a client can
//! neither forge a position nor replay a token against another bucket.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;

use crate::error::{Error, Result};

const VERSION: u8 = 1;

pub fn seal(key: &[u8; 32], bucket_id: &str, marker: &str) -> String {
    let cipher = Aes256Gcm::new(key.into());
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).expect("OS random source");
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: marker.as_bytes(),
                aad: bucket_id.as_bytes(),
            },
        )
        .expect("AES-GCM encryption of a short marker");
    let mut out = Vec::with_capacity(1 + 12 + ct.len());
    out.push(VERSION);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(out)
}

/// Opens a token sealed under any of `keys`: a node may have sealed it
/// before the instance's shared key reached it.
pub fn open(keys: &[[u8; 32]], bucket_id: &str, token: &str) -> Result<String> {
    let bad = || Error::InvalidArgument("The continuation token provided is incorrect".into());
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token.trim())
        .map_err(|_| bad())?;
    if raw.len() < 1 + 12 + 16 || raw[0] != VERSION {
        return Err(bad());
    }
    let pt = keys
        .iter()
        .find_map(|key| {
            Aes256Gcm::new(key.into())
                .decrypt(
                    Nonce::from_slice(&raw[1..13]),
                    Payload {
                        msg: &raw[13..],
                        aad: bucket_id.as_bytes(),
                    },
                )
                .ok()
        })
        .ok_or_else(bad)?;
    String::from_utf8(pt).map_err(|_| bad())
}
