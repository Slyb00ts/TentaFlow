// =============================================================================
// File: s3/keys.rs - S3 access keys of an instance (plan LH-01 §7.1).
//
//       Access Key ID: `TF` + 18 base32 characters (20, like AWS). Secret: 40
//       characters, base64 of 30 random bytes, returned once to the caller
//       and stored only sealed (`encrypt_bound`, context
//       `s3-key|<instance>|<org>|<akid>`). It never enters the ledger, the
//       audit log, a log line or a `Debug` output.
//
//       Rotation makes a new key for the same identity (same user, same
//       service API key, so bucket ownership and ACL grants carry over) and
//       gives the old key an end `overlap_secs` from now. Both happen or
//       neither does.
//
//       A project key is its person in the project: it never ends later than
//       their part in it ([`key_end`]).
// =============================================================================

use std::sync::Arc;

use anyhow::{anyhow, Result};
use base64::Engine as _;
use tentaflow_protocol::s3::{S3KeyInfo, S3KeyScope, S3KeySpec};
use zeroize::Zeroizing;

use crate::db::repository::s3 as repo;
use crate::db::DbPool;

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Default overlap of a rotated key with its successor (plan §7.1).
pub const DEFAULT_ROTATION_OVERLAP_SECS: u32 = 24 * 3600;

/// Longest overlap a rotation may ask for.
pub const MAX_ROTATION_OVERLAP_SECS: u32 = 30 * 24 * 3600;

/// What is wrong with the key somebody asked for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// The field of the request.
    #[error("the key's {0} is not valid")]
    Invalid(&'static str),
    /// The person's part in the project ends at this time (ms).
    #[error("the key would outlive the project")]
    PastProjectEnd(i64),
    #[error("no such key")]
    Unknown,
    #[error("an inactive key cannot be rotated")]
    Inactive,
    #[error("the key changed while it was being rotated")]
    Changed,
}

/// The end of a new key: what was asked for, but not in the past. `limit` is
/// the end of the person's part in a project key's project: a later one is
/// refused, and no end means that one.
pub fn key_end(
    asked: Option<i64>,
    limit: Option<i64>,
    field: &'static str,
) -> std::result::Result<Option<i64>, KeyError> {
    let now = chrono::Utc::now().timestamp_millis();
    if asked.is_some_and(|e| e <= now) {
        return Err(KeyError::Invalid(field));
    }
    match (asked, limit) {
        (Some(e), Some(l)) if e > l => Err(KeyError::PastProjectEnd(l)),
        (None, l) => Ok(l),
        (e, _) => Ok(e),
    }
}

/// The end of the key that replaces `old`: `asked` as in `KeyRotateRequest`
/// (`None` = that of the old one, `Some(0)` = none), within `limit`.
pub fn rotated_end(
    old: &repo::DbS3AccessKey,
    asked: Option<i64>,
    limit: Option<i64>,
) -> std::result::Result<Option<i64>, KeyError> {
    // Rotating would hand out an active key for an identity someone switched
    // off.
    if old.status != "active" {
        return Err(KeyError::Inactive);
    }
    let asked = match asked {
        Some(0) => None,
        Some(e) => Some(e),
        // The project may end earlier now than when the old key was made.
        None => match (old.expires_at, limit) {
            (Some(e), Some(l)) => Some(e.min(l)),
            (e, _) => e,
        },
    };
    key_end(asked, limit, "new_expires_at_ms")
}

pub fn new_access_key_id() -> Result<String> {
    let mut raw = [0u8; 18];
    getrandom::fill(&mut raw).map_err(|e| anyhow!("random: {e}"))?;
    let mut id = String::with_capacity(20);
    id.push_str("TF");
    // 256 is a multiple of 32: the low five bits are uniform.
    id.extend(raw.iter().map(|b| BASE32[(b & 31) as usize] as char));
    Ok(id)
}

pub fn new_secret() -> Result<Zeroizing<String>> {
    let mut raw = Zeroizing::new([0u8; 30]);
    getrandom::fill(raw.as_mut()).map_err(|e| anyhow!("random: {e}"))?;
    Ok(Zeroizing::new(
        base64::engine::general_purpose::STANDARD.encode(&raw[..]),
    ))
}

pub fn to_info(row: &repo::DbS3AccessKey) -> S3KeyInfo {
    S3KeyInfo {
        access_key_id: row.access_key_id.clone(),
        kind: row.kind.clone(),
        name: row.name.clone(),
        user_id: row.user_id.clone(),
        project_id: row.project_id.clone(),
        subject: row.subject(),
        scope: serde_json::from_str(&row.scope_json).unwrap_or_default(),
        status: row.status.clone(),
        created_at_ms: row.created_at,
        created_by: row.created_by.clone(),
        expires_at_ms: row.expires_at,
        last_used_at_ms: row.last_used_at,
    }
}

fn validate_scope(scope: &S3KeyScope) -> std::result::Result<(), KeyError> {
    for a in &scope.actions {
        if !matches!(a.as_str(), "read" | "write" | "admin") {
            return Err(KeyError::Invalid("actions"));
        }
    }
    for p in &scope.prefixes {
        match p.split_once('/') {
            Some((b, _)) if !b.is_empty() => {}
            _ => return Err(KeyError::Invalid("prefixes")),
        }
    }
    if scope.buckets.iter().any(|b| b.is_empty()) {
        return Err(KeyError::Invalid("buckets"));
    }
    // An entry that does not read would let the key in from nowhere.
    let address = |a: &String| tentaflow_s3::policy::parse_cidr(a).is_some();
    if !scope.source_ips.iter().all(address) {
        return Err(KeyError::Invalid("source_ips"));
    }
    Ok(())
}

fn seal(
    cipher: &crate::crypto::SettingsCipher,
    row: &repo::DbS3AccessKey,
    secret: &str,
) -> Result<String> {
    cipher.encrypt_bound(
        secret,
        &repo::secret_context(&row.instance_id, &row.org_id, &row.access_key_id),
    )
}

/// Creates a key. `owner_user_id` is the user a `user`/`project` key acts
/// as; a `service` key gets its own API key, with `rights` in the buckets
/// they name. Returns the row and the secret.
#[allow(clippy::too_many_arguments)]
pub fn create(
    db: &DbPool,
    cipher: &Arc<crate::crypto::SettingsCipher>,
    instance_id: &str,
    org_id: &str,
    spec: &S3KeySpec,
    rights: &[repo::KeyRight],
    owner_user_id: Option<&str>,
    actor_user_id: &str,
    node_id: Option<&str>,
) -> Result<(repo::DbS3AccessKey, Zeroizing<String>)> {
    let name = spec.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(KeyError::Invalid("name").into());
    }
    validate_scope(&spec.scope)?;
    let expires_at = key_end(spec.expires_at_ms, None, "expires_at_ms")?;
    let now = chrono::Utc::now().timestamp_millis();
    let (user_id, project_id) = match spec.kind.as_str() {
        "user" => (Some(owner_user_id.ok_or_else(|| anyhow!("no user"))?), None),
        "project" => (
            Some(owner_user_id.ok_or_else(|| anyhow!("no user"))?),
            Some(
                spec.project_id
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .ok_or(KeyError::Invalid("project_id"))?,
            ),
        ),
        "service" => (None, None),
        _ => return Err(KeyError::Invalid("kind").into()),
    };
    // A project key is the user narrowed to the project's data (plan 7.1):
    // without a bucket or prefix list it would reach all of the user's
    // buckets.
    if project_id.is_some() && spec.scope.buckets.is_empty() && spec.scope.prefixes.is_empty() {
        return Err(KeyError::Invalid("buckets").into());
    }
    let row = repo::DbS3AccessKey {
        access_key_id: new_access_key_id()?,
        instance_id: instance_id.to_string(),
        org_id: org_id.to_string(),
        kind: spec.kind.clone(),
        user_id: user_id.map(str::to_string),
        project_id: project_id.map(str::to_string),
        api_key_uid: None,
        name: name.to_string(),
        scope_json: serde_json::to_string(&spec.scope)?,
        status: "active".into(),
        created_at: now,
        created_by: actor_user_id.to_string(),
        expires_at,
        last_used_at: None,
        updated_at: now,
        status_version: String::new(),
    };
    let secret = new_secret()?;
    let sealed = seal(cipher, &row, &secret)?;
    let api_key_name = format!("S3 {name} ({instance_id})");
    let details = format!(
        "kind={} name={} user={} project={} scope={}",
        row.kind,
        row.name,
        row.user_id.as_deref().unwrap_or("-"),
        row.project_id.as_deref().unwrap_or("-"),
        row.scope_json
    );
    let row = repo::s3_key_insert(
        db,
        row,
        &sealed,
        (spec.kind == "service").then_some(api_key_name.as_str()),
        "s3.key.create",
        &details,
        rights,
        Some(actor_user_id),
        node_id,
    )?;
    Ok((row, secret))
}

/// The key a person's console session signs with (`console.rs`): the
/// person's own rights, an end, and no name of theirs.
pub fn create_console(
    db: &DbPool,
    cipher: &Arc<crate::crypto::SettingsCipher>,
    instance_id: &str,
    org_id: &str,
    user_id: &str,
    expires_at_ms: i64,
    node_id: &str,
) -> Result<(repo::DbS3AccessKey, Zeroizing<String>)> {
    let now = chrono::Utc::now().timestamp_millis();
    let row = repo::DbS3AccessKey {
        access_key_id: new_access_key_id()?,
        instance_id: instance_id.to_string(),
        org_id: org_id.to_string(),
        kind: super::console::KIND.into(),
        user_id: Some(user_id.to_string()),
        project_id: None,
        api_key_uid: None,
        name: "console".into(),
        scope_json: serde_json::to_string(&S3KeyScope::default())?,
        status: "active".into(),
        created_at: now,
        created_by: user_id.to_string(),
        expires_at: Some(expires_at_ms),
        last_used_at: None,
        updated_at: now,
        status_version: String::new(),
    };
    let secret = new_secret()?;
    let sealed = seal(cipher, &row, &secret)?;
    let row = repo::s3_key_insert(
        db,
        row,
        &sealed,
        None,
        "s3.console_key.create",
        &format!("user={user_id} expires_at_ms={expires_at_ms}"),
        &[],
        Some(user_id),
        Some(node_id),
    )?;
    Ok((row, secret))
}

/// A new key for the identity of `old`, with the end [`rotated_end`] gave;
/// the old key ends `overlap_secs` from now (or keeps an earlier end).
/// Returns the new row, its secret and the old key's end.
pub fn rotate(
    db: &DbPool,
    cipher: &Arc<crate::crypto::SettingsCipher>,
    old: &repo::DbS3AccessKey,
    overlap_secs: u32,
    expires_at: Option<i64>,
    actor_user_id: &str,
    node_id: Option<&str>,
) -> Result<(repo::DbS3AccessKey, Zeroizing<String>, i64)> {
    let now = chrono::Utc::now().timestamp_millis();
    let new_row = repo::DbS3AccessKey {
        access_key_id: new_access_key_id()?,
        created_at: now,
        created_by: actor_user_id.to_string(),
        last_used_at: None,
        updated_at: now,
        status_version: String::new(),
        expires_at,
        ..old.clone()
    };
    let secret = new_secret()?;
    let sealed = seal(cipher, &new_row, &secret)?;
    let end = now + i64::from(overlap_secs) * 1000;
    let rotated = repo::s3_key_rotate(
        db,
        old,
        &new_row,
        &sealed,
        end,
        overlap_secs,
        Some(actor_user_id),
        node_id,
    )?;
    let gone = match rotated {
        repo::KeyChange::Done(old) => return Ok((new_row, secret, old.expires_at.unwrap_or(end))),
        repo::KeyChange::Unknown => KeyError::Unknown,
        repo::KeyChange::Inactive => KeyError::Inactive,
        repo::KeyChange::Changed => KeyError::Changed,
    };
    Err(gone.into())
}
