//! Stateless STS sessions (plan §7.5): temporary credentials every node can
//! check without shared state, from the instance's STS key alone.
//!
//! - access key: `TS` + the 4-character id of the STS key + 14 random
//!   characters (base32, 20 in all);
//! - secret: `base64(HMAC(K_secret, "secret|" + access key)[..30])`, so
//!   SigV4 verification (s3s asks for a secret by access key only) needs no
//!   lookup;
//! - session token: `base64url(1 || key id (4) || nonce (12) ||
//!   AES-256-GCM(K_token, CBOR(Claims)))`, additional data
//!   `tentaflow-s3/sts-token/v1|<key id>`. It names the parent key, the
//!   expiry and the session policy; the parent key is looked up again on
//!   every request, so revoking it ends its sessions at once.
//!
//! `K_secret` and `K_token` are derived from the STS key with HMAC-SHA256 and
//! distinct labels.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::platform::InstanceKey;

type HmacSha256 = Hmac<Sha256>;

pub const SESSION_PREFIX: &str = "TS";
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const KEY_ID_LEN: usize = 4;
const ACCESS_KEY_LEN: usize = 20;
const TOKEN_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
/// Largest session token accepted (an 8 KiB session policy fits).
pub const MAX_TOKEN_LEN: usize = 16 * 1024;

fn random_base32(n: usize) -> Result<String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| Error::Internal(format!("random source: {e}")))?;
    // 256 is a multiple of 32: every character is equally likely.
    Ok(b.iter()
        .map(|x| ALPHABET[(*x as usize) % 32] as char)
        .collect())
}

/// A new STS key id (4 base32 characters).
pub fn new_key_id() -> Result<String> {
    random_base32(KEY_ID_LEN)
}

/// Is this an STS session access key (by its form)?
pub fn is_session_key(access_key: &str) -> bool {
    access_key.len() == ACCESS_KEY_LEN
        && access_key.starts_with(SESSION_PREFIX)
        && access_key[SESSION_PREFIX.len()..]
            .bytes()
            .all(|c| ALPHABET.contains(&c))
}

/// The STS key id a session access key was made with.
pub fn key_id_of(access_key: &str) -> Option<&str> {
    is_session_key(access_key)
        .then(|| &access_key[SESSION_PREFIX.len()..SESSION_PREFIX.len() + KEY_ID_LEN])
}

fn derive(key: &InstanceKey, label: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut m = <HmacSha256 as hmac::KeyInit>::new_from_slice(&key.key.0[..])
        .expect("HMAC accepts any key length");
    m.update(label);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&m.finalize().into_bytes());
    out
}

/// The secret of a session access key.
pub fn session_secret(key: &InstanceKey, access_key: &str) -> String {
    let k = derive(key, b"tentaflow-s3/sts/secret/v1");
    let mut m =
        <HmacSha256 as hmac::KeyInit>::new_from_slice(&k[..]).expect("HMAC accepts any key length");
    m.update(b"secret|");
    m.update(access_key.as_bytes());
    let full = m.finalize().into_bytes();
    base64::engine::general_purpose::STANDARD.encode(&full[..30])
}

/// What a session token carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub access_key: String,
    /// Access key of the long-lived key the session was made from.
    pub parent: String,
    pub expires_ms: i64,
    pub issued_ms: i64,
    /// Session policy (JSON as given, validated when issued).
    pub policy: Option<String>,
    pub role_arn: Option<String>,
    pub session_name: Option<String>,
}

fn token_aad(key_id: &str) -> Vec<u8> {
    format!("tentaflow-s3/sts-token/v1|{key_id}").into_bytes()
}

pub fn seal_token(key: &InstanceKey, claims: &Claims) -> Result<String> {
    if key.id.len() != KEY_ID_LEN {
        return Err(Error::Internal("STS key id must have 4 characters".into()));
    }
    let k = derive(key, b"tentaflow-s3/sts/token/v1");
    let cipher = Aes256Gcm::new((&*k).into());
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|e| Error::Internal(format!("random source: {e}")))?;
    let mut plain = Vec::new();
    ciborium::ser::into_writer(claims, &mut plain)
        .map_err(|e| Error::Internal(format!("session claims: {e}")))?;
    let aad = token_aad(&key.id);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plain,
                aad: &aad,
            },
        )
        .map_err(|_| Error::Internal("session token sealing failed".into()))?;
    let mut out = Vec::with_capacity(1 + KEY_ID_LEN + NONCE_LEN + ct.len());
    out.push(TOKEN_VERSION);
    out.extend_from_slice(key.id.as_bytes());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(out))
}

/// The STS key id named by a token, before it is opened.
pub fn token_key_id(token: &str) -> Option<String> {
    if token.len() > MAX_TOKEN_LEN {
        return None;
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token.trim())
        .ok()?;
    if raw.len() < 1 + KEY_ID_LEN + NONCE_LEN + 16 || raw[0] != TOKEN_VERSION {
        return None;
    }
    let id = std::str::from_utf8(&raw[1..1 + KEY_ID_LEN]).ok()?;
    id.bytes()
        .all(|c| ALPHABET.contains(&c))
        .then(|| id.to_string())
}

/// Opens a token sealed with `key`; `None` when it is not one (forged,
/// damaged, another key).
pub fn open_token(key: &InstanceKey, token: &str) -> Option<Claims> {
    if token.len() > MAX_TOKEN_LEN {
        return None;
    }
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token.trim())
        .ok()?;
    if raw.len() < 1 + KEY_ID_LEN + NONCE_LEN + 16
        || raw[0] != TOKEN_VERSION
        || &raw[1..1 + KEY_ID_LEN] != key.id.as_bytes()
    {
        return None;
    }
    let k = derive(key, b"tentaflow-s3/sts/token/v1");
    let cipher = Aes256Gcm::new((&*k).into());
    let nonce = &raw[1 + KEY_ID_LEN..1 + KEY_ID_LEN + NONCE_LEN];
    let aad = token_aad(&key.id);
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: &raw[1 + KEY_ID_LEN + NONCE_LEN..],
                    aad: &aad,
                },
            )
            .ok()?,
    );
    ciborium::de::from_reader(plain.as_slice()).ok()
}

/// Credentials of a new session. `Debug` hides the secret and the token.
#[derive(Clone)]
pub struct Issued {
    pub access_key: String,
    pub secret: String,
    pub token: String,
    pub expires_ms: i64,
}

impl std::fmt::Debug for Issued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issued")
            .field("access_key", &self.access_key)
            .field("expires_ms", &self.expires_ms)
            .finish_non_exhaustive()
    }
}

/// The latest instant this process stamped a session with, of any
/// instance: a revocation is placed after it, so a session issued just
/// after an earlier revocation (stamped one past it) is never left out
/// (review S3-6-3 W11).
static LAST_ISSUED_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// See [`LAST_ISSUED_MS`].
pub fn last_issued_ms() -> i64 {
    LAST_ISSUED_MS.load(std::sync::atomic::Ordering::Acquire)
}

/// Makes the credentials of a new session of `parent`.
pub fn issue(
    key: &InstanceKey,
    parent: &str,
    duration_secs: u32,
    policy: Option<String>,
    role_arn: Option<String>,
    session_name: Option<String>,
    now_ms: i64,
) -> Result<Issued> {
    let access_key = format!(
        "{SESSION_PREFIX}{}{}",
        key.id,
        random_base32(ACCESS_KEY_LEN - SESSION_PREFIX.len() - KEY_ID_LEN)?
    );
    let expires_ms = now_ms + i64::from(duration_secs) * 1000;
    let claims = Claims {
        access_key: access_key.clone(),
        parent: parent.to_string(),
        expires_ms,
        issued_ms: now_ms,
        policy,
        role_arn,
        session_name,
    };
    let token = seal_token(key, &claims)?;
    LAST_ISSUED_MS.fetch_max(now_ms, std::sync::atomic::Ordering::AcqRel);
    Ok(Issued {
        secret: session_secret(key, &access_key),
        token,
        access_key,
        expires_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::sse::KeyBytes;

    fn key(id: &str, b: u8) -> InstanceKey {
        InstanceKey {
            id: id.to_string(),
            key: KeyBytes::new([b; 32]),
        }
    }

    #[test]
    fn sessions_round_trip_and_bind_to_their_key() {
        let k = key("AB23", 1);
        let s = issue(
            &k,
            "AKPARENT",
            3600,
            Some("{}".into()),
            None,
            Some("s".into()),
            1_000,
        )
        .unwrap();
        assert!(is_session_key(&s.access_key));
        assert_eq!(key_id_of(&s.access_key), Some("AB23"));
        assert_eq!(token_key_id(&s.token).as_deref(), Some("AB23"));
        assert_eq!(s.secret.len(), 40);
        assert_eq!(s.secret, session_secret(&k, &s.access_key));
        let c = open_token(&k, &s.token).unwrap();
        assert_eq!(c.access_key, s.access_key);
        assert_eq!(c.parent, "AKPARENT");
        assert_eq!(c.expires_ms, 1_000 + 3_600_000);
        // Another key (same id, other bytes) or a changed token opens nothing.
        assert!(open_token(&key("AB23", 2), &s.token).is_none());
        assert!(open_token(&key("CD45", 1), &s.token).is_none());
        let mut raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&s.token)
            .unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 1;
        let forged = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        assert!(open_token(&k, &forged).is_none());
        // Secrets differ per access key and per STS key.
        assert_ne!(
            session_secret(&k, "TSAB23AAAAAAAAAAAAAA"),
            session_secret(&k, "TSAB23AAAAAAAAAAAAAB")
        );
        assert_ne!(
            session_secret(&k, &s.access_key),
            session_secret(&key("AB23", 2), &s.access_key)
        );
        assert!(!is_session_key("AKIAIOSFODNN7EXAMPLE"));
        assert!(!is_session_key("TSab23AAAAAAAAAAAAAA"));
    }

    /// Debug output (a `{:?}` in a log line) never carries the secret or
    /// the token of a session.
    #[test]
    fn issued_credentials_hide_secret_and_token_in_debug() {
        let s = issue(&key("AB23", 1), "AKPARENT", 900, None, None, None, 1_000).unwrap();
        let shown = format!("{s:?} {s:#?}");
        assert!(shown.contains(&s.access_key));
        assert!(!shown.contains(&s.secret), "{shown}");
        assert!(!shown.contains(&s.token), "{shown}");
    }
}
