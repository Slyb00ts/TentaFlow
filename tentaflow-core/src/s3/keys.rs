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
//       gives the old key an end `overlap_secs` from now.
// =============================================================================

use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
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

fn validate_scope(scope: &S3KeyScope) -> Result<()> {
    for a in &scope.actions {
        if !matches!(a.as_str(), "read" | "write" | "admin") {
            bail!("scope action must be read, write or admin");
        }
    }
    for p in &scope.prefixes {
        match p.split_once('/') {
            Some((b, _)) if !b.is_empty() => {}
            _ => bail!("scope prefix must be 'bucket/prefix'"),
        }
    }
    if scope.buckets.iter().any(|b| b.is_empty()) {
        bail!("scope bucket name is empty");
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
/// as; a `service` key gets its own API key. Returns the row and the secret.
#[allow(clippy::too_many_arguments)]
pub fn create(
    db: &DbPool,
    cipher: &Arc<crate::crypto::SettingsCipher>,
    instance_id: &str,
    org_id: &str,
    spec: &S3KeySpec,
    owner_user_id: Option<&str>,
    actor_user_id: &str,
    node_id: Option<&str>,
) -> Result<(repo::DbS3AccessKey, Zeroizing<String>)> {
    let name = spec.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        bail!("key name must have 1-64 characters");
    }
    validate_scope(&spec.scope)?;
    let now = chrono::Utc::now().timestamp_millis();
    if spec.expires_at_ms.is_some_and(|e| e <= now) {
        bail!("expiry is in the past");
    }
    let (user_id, project_id) = match spec.kind.as_str() {
        "user" => (Some(owner_user_id.ok_or_else(|| anyhow!("no user"))?), None),
        "project" => (
            Some(owner_user_id.ok_or_else(|| anyhow!("no user"))?),
            Some(
                spec.project_id
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| anyhow!("a project key needs project_id"))?,
            ),
        ),
        "service" => (None, None),
        _ => bail!("key kind must be user, project or service"),
    };
    // A project key is the user narrowed to the project's data (plan 7.1):
    // without a bucket or prefix list it would reach all of the user's
    // buckets.
    if project_id.is_some() && spec.scope.buckets.is_empty() && spec.scope.prefixes.is_empty() {
        bail!("a project key needs the project's buckets or prefixes in its scope");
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
        expires_at: spec.expires_at_ms,
        last_used_at: None,
        updated_at: now,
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
        Some(user_id),
        Some(node_id),
    )?;
    Ok((row, secret))
}

/// A new key for the identity of `old`; the old key ends `overlap_secs` from
/// now (or keeps an earlier end). Returns the new row, its secret and the
/// old key's end.
pub fn rotate(
    db: &DbPool,
    cipher: &Arc<crate::crypto::SettingsCipher>,
    old: &repo::DbS3AccessKey,
    overlap_secs: u32,
    actor_user_id: &str,
    node_id: Option<&str>,
) -> Result<(repo::DbS3AccessKey, Zeroizing<String>, i64)> {
    if overlap_secs > MAX_ROTATION_OVERLAP_SECS {
        bail!("overlap is longer than 30 days");
    }
    // Rotating would hand out an active key for an identity someone switched
    // off.
    if old.status != "active" {
        bail!("an inactive key cannot be rotated");
    }
    let now = chrono::Utc::now().timestamp_millis();
    let new_row = repo::DbS3AccessKey {
        access_key_id: new_access_key_id()?,
        created_at: now,
        created_by: actor_user_id.to_string(),
        last_used_at: None,
        updated_at: now,
        status: "active".into(),
        ..old.clone()
    };
    let secret = new_secret()?;
    let sealed = seal(cipher, &new_row, &secret)?;
    let new_row = repo::s3_key_insert(
        db,
        new_row,
        &sealed,
        None,
        "s3.key.rotate",
        &format!(
            "rotated_from={} overlap_secs={overlap_secs}",
            old.access_key_id
        ),
        Some(actor_user_id),
        node_id,
    )?;
    let end = now + i64::from(overlap_secs) * 1000;
    let old_end = old.expires_at.map_or(end, |e| e.min(end));
    let mut updated = old.clone();
    updated.expires_at = Some(old_end);
    updated.updated_at = now;
    repo::s3_key_update(
        db,
        &updated,
        "s3.key.rotate_out",
        &format!(
            "rotated_to={} expires_at_ms={old_end}",
            new_row.access_key_id
        ),
        Some(actor_user_id),
        node_id,
    )?;
    Ok((new_row, secret, old_end))
}
