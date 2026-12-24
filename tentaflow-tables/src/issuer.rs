// =============================================================================
// File: issuer.rs - the tokens the programs believe.
//
//       A small part of OpenID Connect, for programs only: the address of the
//       public key and tokens for ten minutes. Trino believes a token of ours
//       about a person, the catalog one about a program. There are no accounts
//       in either.
// =============================================================================

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use rcgen::KeyPair;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::secrets::Secrets;

/// TentaFlow's name in the network of the containers.
pub const ISSUER: &str = "http://tentaflow:8080";
pub const FOR_QUERIES: &str = "queries";
pub const FOR_CATALOG: &str = "catalog";
/// Who TentaFlow itself is towards the programs. A person's name in a token is
/// their id, which never looks like this.
pub const OURSELVES: &str = "tentaflow";
/// Who TentaFlow is when it reads the files the tables name: it may read those
/// columns and nothing else ([`crate::decide::reads_only`]).
pub const CHECKER: &str = "tentaflow-files";
const LIFE_SECS: u64 = 600;

pub struct Issuer {
    key: EncodingKey,
    kid: String,
    keys: String,
}

impl Issuer {
    pub fn new(secrets: &Secrets) -> Result<Self> {
        let pair = KeyPair::from_pem(&secrets.signing_key)?;
        // An uncompressed point of P-256: 4, then both coordinates.
        let point = pair.public_key_raw();
        let (x, y) = match point.split_first() {
            Some((4, xy)) if xy.len() == 64 => xy.split_at(32),
            _ => return Err(anyhow!("the signing key is not on P-256")),
        };
        let kid = hex::encode(&Sha256::digest(point)[..8]);
        let keys = json!({ "keys": [{
            "kty": "EC", "crv": "P-256", "use": "sig", "alg": "ES256", "kid": kid,
            "x": URL_SAFE_NO_PAD.encode(x), "y": URL_SAFE_NO_PAD.encode(y),
        }]});
        Ok(Self {
            key: EncodingKey::from_ec_pem(secrets.signing_key.as_bytes())?,
            kid,
            keys: keys.to_string(),
        })
    }

    /// The public key, as the programs fetch it.
    pub fn keys(&self) -> &str {
        &self.keys
    }

    pub fn discovery() -> String {
        json!({
            "issuer": ISSUER,
            "jwks_uri": format!("{ISSUER}/keys"),
            "token_endpoint": format!("{ISSUER}/token"),
            // Nobody signs in here, but a reader may insist on the field.
            "authorization_endpoint": format!("{ISSUER}/none"),
            "response_types_supported": ["token"],
            "grant_types_supported": ["client_credentials"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["ES256"],
        })
        .to_string()
    }

    /// A token about `subject` for one audience, good for ten minutes.
    pub fn token(&self, subject: &str, audience: &str) -> Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        let claims = json!({
            "iss": ISSUER, "sub": subject, "aud": audience,
            "iat": now, "nbf": now, "exp": now + LIFE_SECS,
        });
        Ok(jsonwebtoken::encode(&header, &claims, &self.key)?)
    }

    pub const fn life_secs() -> u64 {
        LIFE_SECS
    }
}
