// =============================================================================
// File: s3/security.rs - keys and security settings of an S3 instance
//       (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md sections 7.4-7.6, S3-6).
//
//       Instance keys (`s3_instance_keys`, migration v225): KEKs that wrap
//       the data keys of SSE-S3 objects and the STS key of session
//       credentials. Each is 32 random bytes sealed with this node's settings
//       cipher; it travels to the other nodes that host the instance over
//       SharedSecretsSync (`mesh/shared_secrets.rs`). The host that was
//       approved first makes the first key of a kind: on first use, or when
//       another host is approved. A KEK rotation makes a new KEK current and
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
//       off and on "revoke all sessions" (`__s3_sts_not_before`, so a
//       re-enabled STS never revives an old token), per parent key
//       (`__s3_sts_revoked/<access key>`, also set when a key is disabled)
//       and when the longest session is lowered. The thresholds are their
//       own keys, written a few seconds ahead of the clock and merged by
//       maximum, also in mesh sync, so neither a settings change from an
//       older copy nor a late operation of another node lowers them (audit
//       S3-6-2 N10, N11, W8). Every write here commits together with its
//       audit row.
//
//       When two current keys of a kind meet (two nodes rotated at the same
//       time), every node keeps both once SharedSecretsSync delivered them;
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
/// Seals the continuation tokens of listings; shared by the hosts of the
/// instance, so a listing that started through one node continues through
/// another.
pub const KIND_TOKEN: &str = "token";
pub const KINDS: [&str; 3] = [KIND_KEK, KIND_STS, KIND_TOKEN];

/// How often the re-wrap task looks for data keys under a retired KEK when
/// nothing wakes it (a rotation on another node arrives this way).
const REWRAP_INTERVAL: Duration = Duration::from_secs(3600);

/// `addon_config` key of the instance-wide session threshold (ms): STS
/// sessions issued at or before it are refused. Kept apart from
/// `__s3_security` and merged by maximum, here and in mesh sync
/// (`sync/core_materializer.rs`), so a settings change made from an older
/// copy of that row never lowers it (audit S3-6-2 N10, W8).
pub const STS_NOT_BEFORE_KEY: &str = "__s3_sts_not_before";

/// A revocation is written this far ahead of the clock: it then also covers
/// sessions that a node whose clock runs slightly ahead stamped before the
/// revocation (audit S3-6-2 N11). The issuer stamps a session issued
/// meanwhile just after the threshold, so a new session still works.
pub const REVOKE_MARGIN_MS: i64 = 5_000;

/// Keys whose value is an instant that only moves forward: the session
/// thresholds, instance-wide and per parent key.
pub fn is_monotone_key(key: &str) -> bool {
    key == STS_NOT_BEFORE_KEY || key.starts_with(STS_REVOKED_PREFIX)
}

/// How far ahead of this node's clock a session threshold may be stored:
/// as far as a session stamp may be (`tentaflow_s3::access::
/// MAX_ISSUED_AHEAD_MS`). A threshold further ahead would refuse every new
/// session until the clock reaches it (audit S3-6-3 N26).
pub const MAX_THRESHOLD_LEAD_MS: i64 = tentaflow_s3::access::MAX_ISSUED_AHEAD_MS;

/// A session threshold as this node stores it: `None` when `value` is no
/// number (refused), else at most [`MAX_THRESHOLD_LEAD_MS`] ahead of
/// `now_ms` (audit S3-6-3 N26). Clamped rather than refused: a revocation a
/// node with a fast clock sent still ends every session issued until now.
pub fn clamp_threshold(value: &str, now_ms: i64) -> Option<i64> {
    let v: i64 = value.trim().parse().ok()?;
    Some(v.clamp(0, now_ms + MAX_THRESHOLD_LEAD_MS))
}

/// A rotation refused because the current key of the kind is too young.
#[derive(Debug)]
pub struct RotationTooSoon(pub String);

impl std::fmt::Display for RotationTooSoon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RotationTooSoon {}

fn config_value(c: &rusqlite::Connection, instance_id: &str, key: &str) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(c.query_row(
        "SELECT value FROM addon_config WHERE addon_id = ?1 AND key = ?2 AND is_secret = 0",
        rusqlite::params![instance_id, key],
        |r| r.get(0),
    )
    .optional()?)
}

/// A stored threshold; 0 when none was written.
fn threshold(c: &rusqlite::Connection, instance_id: &str, key: &str) -> Result<i64> {
    match config_value(c, instance_id, key)? {
        None => Ok(0),
        Some(v) => v
            .trim()
            .parse()
            .with_context(|| format!("S3 session threshold {key}")),
    }
}

/// Moves a threshold forward to `at` (never back) in the caller's
/// transaction, at most [`MAX_THRESHOLD_LEAD_MS`] ahead of `now_ms`.
/// Returns the threshold now stored.
fn raise_threshold(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    key: &str,
    at: i64,
    actor_user_id: &str,
    now_ms: i64,
) -> Result<i64> {
    // Never further ahead of the clock than a session can be stamped
    // (audit S3-6-3 N26). A stored value is never lowered, also one that
    // is further ahead: a session stamped before it would come back once
    // the clock reached its stamp.
    let at = at.min(now_ms + MAX_THRESHOLD_LEAD_MS);
    // An unreadable stored value is replaced: the new instant is the only
    // one known, and refusing would keep the old sessions alive.
    if let Some(held) = threshold(tx, instance_id, key).ok().filter(|h| *h >= at) {
        return Ok(held);
    }
    repository::upsert_addon_config_value_tx(
        tx,
        instance_id,
        key,
        &at.to_string(),
        false,
        Some(actor_user_id),
    )?;
    Ok(at)
}

/// Where a revocation of `key` (the instance-wide threshold or one parent
/// key's) has to be placed: past the clock plus [`REVOKE_MARGIN_MS`], and
/// past every session stamp known here (review S3-6-3 W11). A session
/// issued after an earlier revocation is stamped one past the highest
/// threshold that applies to it, instance-wide or its parent's, so a second
/// revocation in the same millisecond, or after the clock moved back, still
/// has to cover it; and past the latest stamp this node issued.
fn revocation_at(
    c: &rusqlite::Connection,
    instance_id: &str,
    key: &str,
    now_ms: i64,
) -> Result<i64> {
    let mut at = (now_ms + REVOKE_MARGIN_MS).max(tentaflow_s3::sts::last_issued_ms() + 1);
    let mut consider = |v: Option<i64>| {
        if let Some(v) = v {
            at = at.max(v.saturating_add(1));
        }
    };
    consider(threshold(c, instance_id, STS_NOT_BEFORE_KEY).ok());
    if key == STS_NOT_BEFORE_KEY {
        for (_, value, _) in
            repository::list_addon_config_prefixed_conn(c, instance_id, STS_REVOKED_PREFIX)?
        {
            consider(value.trim().parse().ok());
        }
    } else {
        consider(threshold(c, instance_id, key).ok());
    }
    Ok(at)
}

fn settings_on(c: &rusqlite::Connection, instance_id: &str) -> Result<SecuritySettings> {
    // Settings stored before the threshold had a key of its own (S3-6
    // before audit S3-6-2 N10) carry it in the JSON: it still counts
    // (review S3-6-3 W11), so an upgrade never revives those sessions.
    let mut legacy = 0;
    let mut s = match config_value(c, instance_id, SETTINGS_KEY)? {
        None => SecuritySettings::default(),
        Some(value) => {
            let s: SecuritySettings =
                serde_json::from_str(&value).context("stored S3 security settings")?;
            s.validate().map_err(|e| anyhow!("{e}"))?;
            legacy = serde_json::from_str::<serde_json::Value>(&value)
                .ok()
                .and_then(|v| v.get("sts_not_before_ms").and_then(|t| t.as_i64()))
                .unwrap_or(0);
            s
        }
    };
    s.sts_not_before_ms = threshold(c, instance_id, STS_NOT_BEFORE_KEY)?.max(legacy);
    Ok(s)
}

/// The instance's settings; the defaults when none were stored. The session
/// threshold comes from its own key ([`STS_NOT_BEFORE_KEY`]).
pub fn settings(db: &DbPool, instance_id: &str) -> Result<SecuritySettings> {
    let conn = db.read().map_err(|e| anyhow!("database: {e}"))?;
    settings_on(&conn, instance_id)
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
/// `s3.security.set` in the same transaction. `sts_not_before_ms` is not
/// taken from `s`: switching STS on or off moves the session threshold
/// forward, so sessions issued before never work again. Returns the
/// settings as stored.
pub fn set_settings(
    db: &DbPool,
    instance_id: &str,
    s: &SecuritySettings,
    actor_user_id: &str,
    node_id: &str,
) -> Result<SecuritySettings> {
    s.validate().map_err(|e| anyhow!("{e}"))?;
    let mut s = *s;
    repository::with_writer_tx(db, |tx| {
        // Read inside the write transaction, so a change made in between
        // cannot be lost. An unreadable stored value counts as STS off:
        // switching it on then revokes everything older.
        let before = settings_on(tx, instance_id).unwrap_or_else(|_| fail_closed());
        let now = chrono::Utc::now().timestamp_millis();
        // A threshold the settings JSON still carried moves to its own key
        // now: the JSON written below no longer has it.
        let held = raise_threshold(
            tx,
            instance_id,
            STS_NOT_BEFORE_KEY,
            before.sts_not_before_ms,
            actor_user_id,
            now,
        )?;
        s.sts_not_before_ms = if s.sts_enabled != before.sts_enabled {
            raise_threshold(
                tx,
                instance_id,
                STS_NOT_BEFORE_KEY,
                revocation_at(tx, instance_id, STS_NOT_BEFORE_KEY, now)?,
                actor_user_id,
                now,
            )?
        } else {
            held
        };
        let value = serde_json::to_string(&s)?;
        repository::upsert_addon_config_value_tx(
            tx,
            instance_id,
            SETTINGS_KEY,
            &value,
            false,
            Some(actor_user_id),
        )?;
        let mut details = serde_json::to_value(s)?;
        details["sts_not_before_ms"] = s.sts_not_before_ms.into();
        repository::log_audit_tx(
            tx,
            Some(actor_user_id),
            Some(instance_id),
            "s3.security.set",
            Some(&format!("s3_instance:{instance_id}")),
            Some(&details.to_string()),
            None,
            Some(node_id),
        )
    })?;
    repo::bump_s3_generation();
    Ok(s)
}

/// Per-parent session revocations: access key -> sessions issued at or
/// before this instant are refused.
pub fn session_revocations(
    db: &DbPool,
    instance_id: &str,
) -> Result<std::collections::HashMap<String, i64>> {
    // An unreadable value revokes every session of that key so far, and
    // only of that key: the others keep working (audit S3-6-3 N26).
    let now = chrono::Utc::now().timestamp_millis();
    Ok(
        repository::list_addon_config_prefixed(db, instance_id, STS_REVOKED_PREFIX)?
            .into_iter()
            .map(|(akid, value, _)| {
                let ms = value.trim().parse().unwrap_or_else(|_| {
                    tracing::warn!(instance = %instance_id, key = %akid, "s3: unreadable session revocation, treated as revoking until now");
                    now
                });
                (akid, ms)
            })
            .collect(),
    )
}

/// Revokes the STS sessions issued until now (plus [`REVOKE_MARGIN_MS`]):
/// of one parent key, or every session of the instance (`None`). The
/// threshold only moves forward; audit `s3.sts.revoke` in the same
/// transaction. Returns the instant (ms) sessions must be newer than.
pub fn revoke_sessions(
    db: &DbPool,
    instance_id: &str,
    parent: Option<&str>,
    actor_user_id: &str,
    node_id: &str,
) -> Result<i64> {
    revoke_sessions_at(
        db,
        instance_id,
        parent,
        actor_user_id,
        node_id,
        chrono::Utc::now().timestamp_millis(),
    )
}

/// [`revoke_sessions`] with the clock given (tests).
pub(crate) fn revoke_sessions_at(
    db: &DbPool,
    instance_id: &str,
    parent: Option<&str>,
    actor_user_id: &str,
    node_id: &str,
    now_ms: i64,
) -> Result<i64> {
    let (key, resource) = match parent {
        Some(akid) => (
            format!("{STS_REVOKED_PREFIX}{akid}"),
            format!("s3_key:{akid}"),
        ),
        None => (
            STS_NOT_BEFORE_KEY.to_string(),
            format!("s3_instance:{instance_id}"),
        ),
    };
    let until = repository::with_writer_tx(db, |tx| {
        let at = revocation_at(tx, instance_id, &key, now_ms)?;
        let until = raise_threshold(tx, instance_id, &key, at, actor_user_id, now_ms)?;
        repository::log_audit_tx(
            tx,
            Some(actor_user_id),
            Some(instance_id),
            "s3.sts.revoke",
            Some(&resource),
            Some(&serde_json::json!({ "parent": parent, "before_ms": until }).to_string()),
            None,
            Some(node_id),
        )?;
        Ok(until)
    })?;
    repo::bump_s3_generation();
    Ok(until)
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
        KIND_TOKEN => {
            let mut id = [0u8; 8];
            getrandom::fill(&mut id).map_err(|e| anyhow!("random: {e}"))?;
            format!("token-{}", hex::encode(id))
        }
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

/// Makes the first key of a kind (no current one yet), with audit
/// `s3.instance_key.create` in the same transaction (audit S3-6-2 N13).
pub fn create_first(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    kind: &str,
) -> Result<()> {
    let row = new_row(cipher, instance_id, kind)?;
    let node = super::local_node_id();
    let created = repository::with_writer_tx(db, |tx| {
        if !repo::s3_instance_key_adopt_tx(tx, &row)? {
            return Ok(false);
        }
        repository::log_audit_tx(
            tx,
            None,
            Some(instance_id),
            "s3.instance_key.create",
            Some(&format!("s3_instance:{instance_id}")),
            Some(
                &serde_json::json!({ "kind": kind, "key_id": row.key_id, "node": node })
                    .to_string(),
            ),
            None,
            Some(&node),
        )?;
        Ok(true)
    })?;
    if created {
        repo::bump_s3_generation();
        tracing::info!(instance = %instance_id, kind, key = %row.key_id, "s3 instance key created");
    }
    Ok(())
}

/// Makes the first key of every kind that has none yet, when another approved
/// host waits for them and this node is the one that makes them
/// (`repo::s3_makes_first_keys`). A host on its own makes each key on first
/// use.
pub fn ensure_first_keys(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
) -> Result<()> {
    let local = super::local_node_id();
    let others = repo::s3_hosts(db, instance_id)?
        .iter()
        .any(|h| h.state == repo::HostState::Approved && h.node_id != local);
    if !others || !repo::s3_makes_first_keys(db, instance_id, &local)? {
        return Ok(());
    }
    let held = repo::s3_instance_key_list(db, Some(instance_id))?;
    for kind in KINDS {
        if !held
            .iter()
            .any(|k| k.kind == kind && k.retired_at.is_none())
        {
            create_first(db, cipher, instance_id, kind)?;
        }
    }
    Ok(())
}

/// Refuses a rotation of `kind` while its current key is younger than the
/// kind's minimum interval. Runs inside the rotation's transaction, so two
/// rotations at once cannot both pass it (audit S3-6-2 W8).
fn check_rotation_interval(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    kind: &str,
    now: i64,
) -> Result<()> {
    let min = match kind {
        KIND_KEK => KEK_ROTATE_MIN_INTERVAL_MS,
        _ => STS_ROTATE_MIN_INTERVAL_MS,
    };
    let newest: Option<i64> = tx.query_row(
        "SELECT MAX(created_at) FROM s3_instance_keys \
         WHERE instance_id = ?1 AND kind = ?2 AND retired_at IS NULL",
        rusqlite::params![instance_id, kind],
        |r| r.get(0),
    )?;
    if let Some(at) = newest {
        if now - at < min {
            return Err(RotationTooSoon(format!(
                "the current {kind} key is only {} s old; rotate again after {} s",
                (now - at) / 1000,
                min / 1000
            ))
            .into());
        }
    }
    Ok(())
}

/// Makes a new key of `kind` current and retires the others, with its audit
/// row, in one transaction. `checked`: refuse while the current key is
/// younger than the kind's minimum interval ([`RotationTooSoon`]).
pub(crate) fn rotate_in(
    tx: &rusqlite::Transaction<'_>,
    row: &repo::DbS3InstanceKey,
    checked: bool,
    action: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<Vec<String>> {
    if checked {
        check_rotation_interval(tx, &row.instance_id, &row.kind, row.created_at)?;
    }
    let retired = repo::s3_instance_key_rotate_tx(tx, row)?;
    let id_field = if row.kind == KIND_KEK {
        "kek_id"
    } else {
        "sts_key_id"
    };
    repository::log_audit_tx(
        tx,
        Some(actor_user_id),
        Some(&row.instance_id),
        action,
        Some(&format!("s3_instance:{}", row.instance_id)),
        Some(&serde_json::json!({ id_field: row.key_id, "retired": retired }).to_string()),
        None,
        Some(node_id),
    )?;
    Ok(retired)
}

/// KEK rotation: a new current KEK, every other one retired, audit
/// `s3.kek.rotate`; the re-wrap task of the instance on this node is woken.
/// Refused ([`RotationTooSoon`]) while the current KEK is younger than
/// [`KEK_ROTATE_MIN_INTERVAL_MS`]. Returns (new id, retired ids).
pub fn rotate_kek(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<(String, Vec<String>)> {
    let row = new_row(cipher, instance_id, KIND_KEK)?;
    let retired = repository::with_writer_tx(db, |tx| {
        rotate_in(tx, &row, true, "s3.kek.rotate", actor_user_id, node_id)
    })?;
    repo::bump_s3_generation();
    if let Some(run) = super::running(instance_id) {
        run.rewrap.notify_one();
    }
    Ok((row.key_id, retired))
}

/// STS key rotation: a new current STS key, the others retired; sessions
/// made with a retired key are refused at once (W5). Audit `s3.sts.rotate`.
/// Refused ([`RotationTooSoon`]) while the current key is younger than
/// [`STS_ROTATE_MIN_INTERVAL_MS`]. Returns (new id, retired ids).
pub fn rotate_sts(
    db: &DbPool,
    cipher: &crate::crypto::SettingsCipher,
    instance_id: &str,
    actor_user_id: &str,
    node_id: &str,
) -> Result<(String, Vec<String>)> {
    let row = new_row(cipher, instance_id, KIND_STS)?;
    let retired = repository::with_writer_tx(db, |tx| {
        rotate_in(tx, &row, true, "s3.sts.rotate", actor_user_id, node_id)
    })?;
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

#[cfg(test)]
mod tests {
    use super::*;

    const INSTANCE: &str = "s3-x";

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    fn sql(db: &DbPool, batch: &str) {
        repository::with_writer_tx(db, |tx| Ok(tx.execute_batch(batch)?)).unwrap();
    }

    fn audited(db: &DbPool, action: &str) -> usize {
        db.read()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE action = ?1",
                [action],
                |r| r.get::<_, i64>(0),
            )
            .unwrap() as usize
    }

    fn now() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    fn fail_audit(db: &DbPool, action: &str) {
        sql(
            db,
            &format!(
                "CREATE TRIGGER fail BEFORE INSERT ON audit_log WHEN NEW.action = '{action}' \
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;"
            ),
        );
    }

    /// Review S3-6-3 W11, fixed clock: a session issued after a revocation
    /// is stamped one past the highest threshold that applies to it. A
    /// second revocation in the same millisecond, of the key or of the
    /// whole instance, still covers it; so does one after the clock moved
    /// back; and every threshold stays within the lead a session stamp may
    /// have (N26).
    #[test]
    fn a_revocation_covers_every_session_stamped_before_it_at_a_fixed_clock() {
        let db = db();
        // One instant for every call; the real clock, so the latest stamp
        // this process issued (other tests) is not ahead of it by more than
        // a session stamp may be.
        let t = now();
        // The stamp `tentaflow_s3::auth` gives a session of `parent` now.
        let stamp = |parent: &str, now: i64| {
            let nb = settings(&db, INSTANCE).unwrap().sts_not_before_ms;
            let r = session_revocations(&db, INSTANCE)
                .unwrap()
                .get(parent)
                .copied()
                .unwrap_or(0);
            now.max(nb + 1).max(r + 1)
        };
        let covered = |parent: &str, issued: i64| {
            let nb = settings(&db, INSTANCE).unwrap().sts_not_before_ms;
            let r = session_revocations(&db, INSTANCE)
                .unwrap()
                .get(parent)
                .copied()
                .unwrap_or(0);
            issued <= nb || issued <= r
        };
        let r1 = revoke_sessions_at(&db, INSTANCE, Some("AK1"), "root", "n1", t).unwrap();
        let s1 = stamp("AK1", t);
        assert_eq!(s1, r1 + 1);
        assert!(!covered("AK1", s1));
        revoke_sessions_at(&db, INSTANCE, Some("AK1"), "root", "n1", t).unwrap();
        assert!(covered("AK1", s1), "a second revocation in the same ms");

        // The instance-wide threshold, then a key's in the same ms.
        let nb = revoke_sessions_at(&db, INSTANCE, None, "root", "n1", t).unwrap();
        let s2 = stamp("AK2", t);
        assert_eq!(s2, nb + 1);
        revoke_sessions_at(&db, INSTANCE, Some("AK2"), "root", "n1", t).unwrap();
        assert!(
            covered("AK2", s2),
            "a key's revocation after the instance's"
        );

        // A key's threshold, then the instance's in the same ms.
        let s3 = stamp("AK2", t);
        revoke_sessions_at(&db, INSTANCE, None, "root", "n1", t).unwrap();
        assert!(
            covered("AK2", s3),
            "the instance's revocation after a key's"
        );

        // The clock moved back a minute: still covered, never lowered.
        let s4 = stamp("AK1", t);
        let back = t - 60_000;
        let r4 = revoke_sessions_at(&db, INSTANCE, Some("AK1"), "root", "n1", back).unwrap();
        assert!(covered("AK1", s4), "after the clock moved back");
        assert!(r4 <= back + MAX_THRESHOLD_LEAD_MS);
        assert!(r4 >= r1);
    }

    /// Review S3-6-3 W11: a session this process stamped before the clock
    /// moved back is still covered by a revocation made afterwards, with
    /// no threshold stored before.
    #[test]
    fn a_revocation_covers_a_session_issued_before_the_clock_moved_back() {
        let db = db();
        let t = now();
        let key = tentaflow_s3::platform::InstanceKey {
            id: "AB23".into(),
            key: tentaflow_s3::store::sse::KeyBytes::new([7; 32]),
        };
        tentaflow_s3::sts::issue(&key, "AK3", 3600, None, None, None, t).unwrap();
        let r = revoke_sessions_at(&db, INSTANCE, Some("AK3"), "root", "n1", t - 60_000).unwrap();
        assert!(r > t, "a session stamped {t} survives a revocation at {r}");
    }

    /// Audit S3-6-3 N26: a revocation value that is no number (written
    /// before peers' values were checked) revokes every session of its own
    /// key so far; the other keys' revocations still read.
    #[test]
    fn an_unreadable_revocation_stops_only_its_own_key() {
        let db = db();
        for (akid, value) in [("AKX", "soon"), ("AKY", "5")] {
            repository::upsert_addon_config_value(
                &db,
                INSTANCE,
                &format!("{STS_REVOKED_PREFIX}{akid}"),
                value,
                false,
                None,
            )
            .unwrap();
        }
        let before = now();
        let r = session_revocations(&db, INSTANCE).unwrap();
        assert_eq!(r["AKY"], 5);
        assert!(r["AKX"] >= before, "{r:?}");
    }

    /// Audit S3-6-3 N26: a threshold stored far ahead of the clock (a node
    /// whose clock had jumped) is kept, never lowered, but a new one written
    /// from it is no further ahead than a session can be stamped, so the
    /// jump does not spread to every key revoked later.
    #[test]
    fn a_new_threshold_is_never_further_ahead_than_a_session_stamp() {
        let db = db();
        let t = now();
        let far = t + 86_400_000;
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            STS_NOT_BEFORE_KEY,
            &far.to_string(),
            false,
            None,
        )
        .unwrap();
        let r = revoke_sessions_at(&db, INSTANCE, Some("AK1"), "root", "n1", t).unwrap();
        assert!(r <= t + MAX_THRESHOLD_LEAD_MS, "{r} {t}");
        assert!(r > t, "{r} {t}");
        let nb = revoke_sessions_at(&db, INSTANCE, None, "root", "n1", t).unwrap();
        assert_eq!(nb, far, "a stored threshold is never lowered");
        assert_eq!(settings(&db, INSTANCE).unwrap().sts_not_before_ms, far);
    }

    /// Review S3-6-3 W11: settings stored before the threshold had a key of
    /// its own carried it in the JSON; it still counts after an upgrade,
    /// and moves to its key on the next settings change.
    #[test]
    fn a_threshold_in_settings_stored_before_its_own_key_still_counts() {
        let db = db();
        let legacy = 1_700_000_000_000i64;
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            SETTINGS_KEY,
            &format!(
                "{{\"block_public_access\":true,\"sts_enabled\":true,\
                  \"sts_max_session_secs\":3600,\"sts_not_before_ms\":{legacy}}}"
            ),
            false,
            None,
        )
        .unwrap();
        assert_eq!(settings(&db, INSTANCE).unwrap().sts_not_before_ms, legacy);
        let s = settings(&db, INSTANCE).unwrap();
        set_settings(&db, INSTANCE, &s, "root", "n1").unwrap();
        let stored = db
            .read()
            .unwrap()
            .query_row(
                "SELECT value FROM addon_config WHERE addon_id = ?1 AND key = ?2",
                [INSTANCE, STS_NOT_BEFORE_KEY],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert_eq!(stored, legacy.to_string());
        assert_eq!(settings(&db, INSTANCE).unwrap().sts_not_before_ms, legacy);
    }

    /// The session thresholds are written a few seconds ahead of this
    /// node's clock (N11), live in their own keys and only move forward: a
    /// settings value that still carries a threshold (written by an older
    /// node) does not lower it, a stored later threshold is kept, and a
    /// per-key revocation is its own threshold (audit S3-6-2 N10, W8).
    #[test]
    fn session_thresholds_run_ahead_of_the_clock_and_never_move_back() {
        let db = db();
        let from = now();
        let until = revoke_sessions(&db, INSTANCE, None, "root", "n1").unwrap();
        assert!(until >= from + REVOKE_MARGIN_MS, "{until} {from}");
        assert!(until <= now() + REVOKE_MARGIN_MS);
        assert_eq!(settings(&db, INSTANCE).unwrap().sts_not_before_ms, until);

        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            SETTINGS_KEY,
            r#"{"block_public_access":true,"sts_enabled":true,"sts_max_session_secs":3600,"sts_not_before_ms":1}"#,
            false,
            None,
        )
        .unwrap();
        let s = settings(&db, INSTANCE).unwrap();
        assert_eq!(s.sts_max_session_secs, 3600);
        assert_eq!(s.sts_not_before_ms, until);

        let later = until + 3_600_000;
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            STS_NOT_BEFORE_KEY,
            &later.to_string(),
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            revoke_sessions(&db, INSTANCE, None, "root", "n1").unwrap(),
            later
        );
        // Switching STS off keeps the later threshold too.
        let off = set_settings(
            &db,
            INSTANCE,
            &SecuritySettings {
                sts_enabled: false,
                ..s
            },
            "root",
            "n1",
        )
        .unwrap();
        assert_eq!(off.sts_not_before_ms, later);

        let akid = "TFKEYAAAAAAAAAAAAAAA";
        let mine = revoke_sessions(&db, INSTANCE, Some(akid), "root", "n1").unwrap();
        assert!(mine >= from + REVOKE_MARGIN_MS && mine < later);
        assert_eq!(session_revocations(&db, INSTANCE).unwrap()[akid], mine);
        assert_eq!(settings(&db, INSTANCE).unwrap().sts_not_before_ms, later);
        assert_eq!(audited(&db, "s3.sts.revoke"), 3);
    }

    /// A settings change, a revocation and the first key of a kind commit
    /// together with their audit row: when the row cannot be written,
    /// nothing changed (audit S3-6-2 D12, N13).
    #[test]
    fn security_changes_without_their_audit_row_change_nothing() {
        let cipher = crate::crypto::SettingsCipher::new(&[1u8; 32]);
        let db = db();
        let off = SecuritySettings {
            sts_enabled: false,
            ..SecuritySettings::default()
        };

        fail_audit(&db, "s3.security.set");
        assert!(set_settings(&db, INSTANCE, &off, "root", "n1").is_err());
        assert_eq!(
            settings(&db, INSTANCE).unwrap(),
            SecuritySettings::default()
        );
        sql(&db, "DROP TRIGGER fail;");
        let stored = set_settings(&db, INSTANCE, &off, "root", "n1").unwrap();
        assert!(!stored.sts_enabled && stored.sts_not_before_ms > 0);
        assert_eq!(audited(&db, "s3.security.set"), 1);

        fail_audit(&db, "s3.sts.revoke");
        assert!(
            revoke_sessions(&db, INSTANCE, Some("TFKEYBBBBBBBBBBBBBBB"), "root", "n1").is_err()
        );
        assert!(session_revocations(&db, INSTANCE).unwrap().is_empty());
        sql(&db, "DROP TRIGGER fail;");

        fail_audit(&db, "s3.instance_key.create");
        assert!(create_first(&db, &cipher, INSTANCE, KIND_KEK).is_err());
        assert!(repo::s3_instance_key_list(&db, Some(INSTANCE))
            .unwrap()
            .is_empty());
        sql(&db, "DROP TRIGGER fail;");
        create_first(&db, &cipher, INSTANCE, KIND_KEK).unwrap();
        assert_eq!(
            repo::s3_instance_key_list(&db, Some(INSTANCE))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(audited(&db, "s3.instance_key.create"), 1);
    }
}
