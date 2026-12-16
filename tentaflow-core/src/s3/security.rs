// =============================================================================
// File: s3/security.rs - keys and security settings of an S3 instance
//       (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md sections 7.4-7.6, S3-6).
//
//       Instance keys (`s3_instance_keys`, migration v225): KEKs that wrap
//       the data keys of SSE-S3 objects and the STS key of session
//       credentials. Each is 32 random bytes sealed with this node's settings
//       cipher; it travels to the other nodes that host the instance over
//       SharedSecretsSync (`mesh/shared_secrets.rs`). The first key of a kind
//       is made on first use. A KEK rotation makes a new KEK current and
//       retires the others; the instance's re-wrap task then re-seals the
//       data keys of every bucket on this node under the current KEK without
//       reading any object data. Retired KEKs are kept.
//
//       Settings (`addon_config` `__s3_security`, replicated with the
//       instance): "Blokuj dostęp publiczny", STS on/off and the longest STS
//       session. An unreadable value fails closed: public access blocked,
//       STS off.
//
//       STS sessions end (audit finding W5): on an STS key rotation (the
//       verifier accepts only the current key), when STS is switched on or
//       off (`sts_not_before_ms`, so a re-enabled STS never revives an old
//       token), on "revoke all sessions", per parent key
//       (`__s3_sts_revoked/<access key>`, also set when a key is disabled)
//       and when the longest session is lowered.
//
//       Two nodes that make the first key of a kind at the same time (both
//       found none) each keep both once SharedSecretsSync delivered them;
//       `current` picks the same one everywhere (newest `created_at`, then
//       id), and the other stays readable, so data keys wrapped meanwhile
//       by either still open.
// =============================================================================

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tentaflow_s3::store::Engine;
use tentaflow_s3::SecuritySettings;

use crate::db::repository::{self, s3 as repo};
use crate::db::DbPool;

/// `addon_config` key of the instance's security settings.
pub const SETTINGS_KEY: &str = "__s3_security";

/// `addon_config` key prefix of per-parent STS session revocations:
/// `__s3_sts_revoked/<access key>` = milliseconds (sessions issued at or
/// before are refused).
pub const STS_REVOKED_PREFIX: &str = "__s3_sts_revoked/";

/// A KEK rotation is refused while the current KEK is younger than this:
/// every rotation keeps one more retired KEK for good (audit finding D2).
pub const KEK_ROTATE_MIN_INTERVAL_MS: i64 = 600_000;
/// The same for the STS key (rotation is cheap, this only stops loops).
pub const STS_ROTATE_MIN_INTERVAL_MS: i64 = 60_000;

pub const KIND_KEK: &str = "kek";
pub const KIND_STS: &str = "sts";

/// How often the re-wrap task looks for data keys under a retired KEK when
/// nothing wakes it (a rotation on another node arrives this way).
const REWRAP_INTERVAL: Duration = Duration::from_secs(3600);

/// The instance's settings; the defaults when none were stored.
pub fn settings(db: &DbPool, instance_id: &str) -> Result<SecuritySettings> {
    let rows = repository::list_addon_config_prefixed(db, instance_id, SETTINGS_KEY)?;
    match rows.into_iter().find(|(rest, _, _)| rest.is_empty()) {
        None => Ok(SecuritySettings::default()),
        Some((_, value, _)) => {
            let s: SecuritySettings =
                serde_json::from_str(&value).context("stored S3 security settings")?;
            s.validate().map_err(|e| anyhow!("{e}"))?;
            Ok(s)
        }
    }
}

/// What a running instance applies when the stored settings cannot be read.
pub fn fail_closed() -> SecuritySettings {
    SecuritySettings {
        block_public_access: true,
        sts_enabled: false,
        ..SecuritySettings::default()
    }
}

/// Stores the settings (replicated with the instance), audit
/// `s3.security.set`. `sts_not_before_ms` is not taken from `s`: it is kept,
/// and set to now when STS is switched on or off, so sessions issued before
/// never work again. Returns the settings as stored.
pub fn set_settings(
    db: &DbPool,
    instance_id: &str,
    s: &SecuritySettings,
    actor_user_id: &str,
    node_id: &str,
) -> Result<SecuritySettings> {
    s.validate().map_err(|e| anyhow!("{e}"))?;
    // An unreadable stored value counts as STS off: switching it on then
    // revokes everything older.
    let before = settings(db, instance_id).unwrap_or_else(|_| fail_closed());
    let mut s = *s;
    s.sts_not_before_ms = if s.sts_enabled != before.sts_enabled {
        chrono::Utc::now().timestamp_millis()
    } else {
        before.sts_not_before_ms
    };
    store_settings(
        db,
        instance_id,
        &s,
        actor_user_id,
        node_id,
        "s3.security.set",
    )?;
    Ok(s)
}

fn store_settings(
    db: &DbPool,
    instance_id: &str,
    s: &SecuritySettings,
    actor_user_id: &str,
    node_id: &str,
    action: &str,
) -> Result<()> {
    let value = serde_json::to_string(s)?;
    repository::upsert_addon_config_value(
        db,
        instance_id,
        SETTINGS_KEY,
        &value,
        false,
        Some(actor_user_id),
    )?;
    repository::log_audit(
        db,
        Some(actor_user_id),
        Some(instance_id),
        action,
        Some(&format!("s3_instance:{instance_id}")),
        Some(&value),
        None,
        Some(node_id),
    )?;
    repo::bump_s3_generation();
    Ok(())
}

/// Per-parent session revocations: access key -> sessions issued at or
/// before this instant are refused.
pub fn session_revocations(
    db: &DbPool,
    instance_id: &str,
) -> Result<std::collections::HashMap<String, i64>> {
    repository::list_addon_config_prefixed(db, instance_id, STS_REVOKED_PREFIX)?
        .into_iter()
        .map(|(akid, value, _)| {
            let ms: i64 = value
                .trim()
                .parse()
                .with_context(|| format!("STS revocation of {akid}"))?;
            Ok((akid, ms))
        })
        .collect()
}

/// Revokes the STS sessions issued until now: of one parent key, or every
/// session of the instance (`None`). Audit `s3.sts.revoke`. Returns the
/// instant (ms) sessions must be newer than.
pub fn revoke_sessions(
    db: &DbPool,
    instance_id: &str,
    parent: Option<&str>,
    actor_user_id: &str,
    node_id: &str,
) -> Result<i64> {
    let now = chrono::Utc::now().timestamp_millis();
    match parent {
        Some(akid) => {
            repository::upsert_addon_config_value(
                db,
                instance_id,
                &format!("{STS_REVOKED_PREFIX}{akid}"),
                &now.to_string(),
                false,
                Some(actor_user_id),
            )?;
            repository::log_audit(
                db,
                Some(actor_user_id),
                Some(instance_id),
                "s3.sts.revoke",
                Some(&format!("s3_key:{akid}")),
                Some(&serde_json::json!({ "parent": akid, "before_ms": now }).to_string()),
                None,
                Some(node_id),
            )?;
            repo::bump_s3_generation();
        }
        None => {
            let mut s = settings(db, instance_id)?;
            s.sts_not_before_ms = now;
            store_settings(db, instance_id, &s, actor_user_id, node_id, "s3.sts.revoke")?;
        }
    }
    Ok(now)
}

/// A key opened with this node's cipher.
#[derive(Clone)]
pub struct OpenedKey {
    pub kind: String,
    pub id: String,
    pub created_at: i64,
    pub retired_at: Option<i64>,
    /// `None` when the sealed key does not open here (refused on use).
    pub key: Option<tentaflow_s3::store::sse::KeyBytes>,
}

impl std::fmt::Debug for OpenedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenedKey")
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("retired_at", &self.retired_at)
            .field("opens", &self.key.is_some())
            .finish()
    }
}

pub(crate) fn open_key(
    cipher: &crate::crypto::SettingsCipher,
    row: &repo::DbS3InstanceKey,
) -> Option<tentaflow_s3::store::sse::KeyBytes> {
    let opened = cipher
        .decrypt_bound(
            &row.encrypted_key,
            &repo::instance_key_context(&row.instance_id, &row.kind, &row.key_id),
        )
        .ok()?;
    // The key in hex is wiped from memory when dropped (D6).
    let value = zeroize::Zeroizing::new(opened.value);
    if !opened.bound {
        return None;
    }
    let bytes = zeroize::Zeroizing::new(hex::decode(value.as_bytes()).ok()?);
    let arr: [u8; 32] = bytes.as_slice().try_into().ok()?;
    Some(tentaflow_s3::store::sse::KeyBytes::new(arr))
}

/// Every key of the instance, opened.
pub fn load_keys(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
) -> Result<Vec<OpenedKey>> {
    Ok(repo::s3_instance_key_list(db, Some(instance_id))?
        .iter()
        .map(|row| {
            let key = open_key(cipher, row);
            if key.is_none() {
                tracing::warn!(
                    instance = %instance_id,
                    kind = %row.kind,
                    key = %row.key_id,
                    "s3 instance key does not open on this node, refused"
                );
            }
            OpenedKey {
                kind: row.kind.clone(),
                id: row.key_id.clone(),
                created_at: row.created_at,
                retired_at: row.retired_at,
                key,
            }
        })
        .collect())
}

/// The current key of a kind: the newest one not retired.
pub fn current<'a>(keys: &'a [OpenedKey], kind: &str) -> Option<&'a OpenedKey> {
    keys.iter()
        .filter(|k| k.kind == kind && k.retired_at.is_none())
        .max_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)))
}

pub(crate) fn new_row(
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    kind: &str,
) -> Result<repo::DbS3InstanceKey> {
    let mut k = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut k[..]).map_err(|e| anyhow!("random: {e}"))?;
    let key_id = match kind {
        KIND_KEK => {
            let mut id = [0u8; 8];
            getrandom::fill(&mut id).map_err(|e| anyhow!("random: {e}"))?;
            format!("kek-{}", hex::encode(id))
        }
        KIND_STS => tentaflow_s3::sts::new_key_id().map_err(|e| anyhow!("{e}"))?,
        _ => bail!("unknown instance key kind {kind}"),
    };
    let value = zeroize::Zeroizing::new(hex::encode(&k[..]));
    let encrypted_key = cipher.encrypt_bound(
        &value,
        &repo::instance_key_context(instance_id, kind, &key_id),
    )?;
    Ok(repo::DbS3InstanceKey {
        instance_id: instance_id.to_string(),
        kind: kind.to_string(),
        key_id,
        encrypted_key,
        created_at: chrono::Utc::now().timestamp_millis(),
        retired_at: None,
    })
}

/// Makes the first key of a kind (no current one yet).
pub fn create_first(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    kind: &str,
) -> Result<()> {
    let row = new_row(cipher, instance_id, kind)?;
    if !repo::s3_instance_key_adopt(db, &row)? {
        return Ok(());
    }
    tracing::info!(instance = %instance_id, kind, key = %row.key_id, "s3 instance key created");
    let node = super::local_node_id();
    repository::log_audit(
        db,
        None,
        Some(instance_id),
        "s3.instance_key.create",
        Some(&format!("s3_instance:{instance_id}")),
        Some(&serde_json::json!({ "kind": kind, "key_id": row.key_id, "node": node }).to_string()),
        None,
        Some(&node),
    )?;
    Ok(())
}

/// Refuses a rotation of `kind` while its current key is younger than the
/// kind's minimum interval.
pub fn check_rotation_interval(db: &DbPool, instance_id: &str, kind: &str) -> Result<()> {
    let min = match kind {
        KIND_KEK => KEK_ROTATE_MIN_INTERVAL_MS,
        _ => STS_ROTATE_MIN_INTERVAL_MS,
    };
    let newest = repo::s3_instance_key_list(db, Some(instance_id))?
        .into_iter()
        .filter(|k| k.kind == kind && k.retired_at.is_none())
        .map(|k| k.created_at)
        .max();
    let now = chrono::Utc::now().timestamp_millis();
    if let Some(at) = newest {
        if now - at < min {
            bail!(
                "the current {kind} key is only {} s old; rotate again after {} s",
                (now - at) / 1000,
                min / 1000
            );
        }
    }
    Ok(())
}

/// KEK rotation: a new current KEK, every other one retired, audit
/// `s3.kek.rotate`; the re-wrap task of the instance on this node is woken.
/// Returns (new id, retired ids).
pub fn rotate_kek(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<(String, Vec<String>)> {
    let row = new_row(cipher, instance_id, KIND_KEK)?;
    let retired = repo::s3_instance_key_rotate(db, &row)?;
    repository::log_audit(
        db,
        Some(actor_user_id),
        Some(instance_id),
        "s3.kek.rotate",
        Some(&format!("s3_instance:{instance_id}")),
        Some(&serde_json::json!({ "kek_id": row.key_id, "retired": retired }).to_string()),
        None,
        Some(node_id),
    )?;
    if let Some(run) = super::running(instance_id) {
        run.rewrap.notify_one();
    }
    Ok((row.key_id, retired))
}

/// STS key rotation: a new current STS key, the others retired; sessions
/// made with a retired key are refused at once (W5). Audit `s3.sts.rotate`.
/// Returns (new id, retired ids).
pub fn rotate_sts(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<(String, Vec<String>)> {
    let row = new_row(cipher, instance_id, KIND_STS)?;
    let retired = repo::s3_instance_key_rotate(db, &row)?;
    repository::log_audit(
        db,
        Some(actor_user_id),
        Some(instance_id),
        "s3.sts.rotate",
        Some(&format!("s3_instance:{instance_id}")),
        Some(&serde_json::json!({ "sts_key_id": row.key_id, "retired": retired }).to_string()),
        None,
        Some(node_id),
    )?;
    repo::bump_s3_generation();
    Ok((row.key_id, retired))
}

/// Data keys on this node per KEK id (every bucket of the instance here).
pub async fn kek_usage(engine: &Engine) -> Result<std::collections::HashMap<String, u64>> {
    let mut out = std::collections::HashMap::new();
    for b in engine.list_buckets().await.map_err(|e| anyhow!("{e}"))? {
        match engine.kek_usage(&b.name).await {
            Ok(m) => {
                for (k, n) in m {
                    *out.entry(k).or_insert(0) += n;
                }
            }
            Err(tentaflow_s3::Error::NoSuchBucket) => {}
            Err(e) => return Err(anyhow!("bucket {}: {e}", b.name)),
        }
    }
    Ok(out)
}

/// Re-wraps, bucket by bucket, the data keys still under a retired KEK.
/// Returns the number of data keys re-wrapped.
pub async fn rewrap_retired(engine: &Engine, db: &DbPool, instance_id: &str) -> Result<u64> {
    let retired: Vec<String> = repo::s3_instance_key_list(db, Some(instance_id))?
        .into_iter()
        .filter(|k| k.kind == KIND_KEK && k.retired_at.is_some())
        .map(|k| k.key_id)
        .collect();
    if retired.is_empty() {
        return Ok(0);
    }
    let mut total = 0u64;
    let mut skipped = 0u64;
    for b in engine.list_buckets().await.map_err(|e| anyhow!("{e}"))? {
        for kek in &retired {
            match engine.uses_kek(&b.name, kek).await {
                Ok(true) => {}
                Ok(false) | Err(tentaflow_s3::Error::NoSuchBucket) => continue,
                Err(e) => {
                    tracing::warn!(instance = %instance_id, bucket = %b.name, "s3 re-wrap: {e}");
                    continue;
                }
            }
            match engine.rewrap_bucket(&b.name, kek).await {
                Ok(r) => {
                    total += r.rewrapped;
                    skipped += r.skipped;
                }
                Err(e) => {
                    tracing::warn!(instance = %instance_id, bucket = %b.name, kek = %kek, "s3 re-wrap: {e}")
                }
            }
        }
    }
    if skipped > 0 {
        tracing::error!(
            instance = %instance_id,
            data_keys = skipped,
            "s3 re-wrap: data keys that do not open with their retired KEK were left in place"
        );
    }
    if total > 0 || skipped > 0 {
        tracing::info!(instance = %instance_id, data_keys = total, "s3 data keys re-wrapped");
        if let Err(e) = repository::log_audit(
            db,
            None,
            Some(instance_id),
            "s3.kek.rewrap",
            Some(&format!("s3_instance:{instance_id}")),
            Some(
                &serde_json::json!({ "data_keys": total, "skipped": skipped, "retired": retired })
                    .to_string(),
            ),
            None,
            Some(&super::local_node_id()),
        ) {
            tracing::warn!(instance = %instance_id, "s3 re-wrap audit: {e:#}");
        }
    }
    Ok(total)
}

/// The background re-wrap of an instance: at start, when a rotation wakes
/// it, and every [`REWRAP_INTERVAL`].
pub fn spawn_rewrap(
    engine: Arc<Engine>,
    db: DbPool,
    instance_id: String,
    wake: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = rewrap_retired(&engine, &db, &instance_id).await {
                tracing::warn!(instance = %instance_id, "s3 re-wrap: {e:#}");
            }
            tokio::select! {
                _ = wake.notified() => {}
                _ = tokio::time::sleep(REWRAP_INTERVAL) => {}
            }
        }
    })
}
