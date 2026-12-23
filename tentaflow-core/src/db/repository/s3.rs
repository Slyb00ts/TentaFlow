// =============================================================================
// File: db/repository/s3.rs - "Magazyn danych" S3 storage (migration v222)
// =============================================================================
// SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md section 6.2. `s3_buckets` and
// `s3_access_keys` replicate through the ledger (`core.s3_bucket`,
// `core.s3_access_key`, the whole row as JSON, kept only where the instance is
// installed). Neither row holds a secret: `s3_access_key_secrets` is local and
// travels sealed per recipient over `SharedSecretsSync`, to the nodes that host
// the instance. `last_used_at` stays local, like `api_keys.last_used_at`.
//
// What nodes write about one key is merged, never replaced by the last writer
// (`merge_key`), and `s3_deleted_keys` keeps the id of every deleted one: a key
// that was switched off, shortened or deleted does not come back with a row
// another node still had (review S3-8-1 B1, B4).
//
// A service key acts through a dedicated general API key without a token
// (`bus_bridges::NO_TOKEN_VERIFIER_PREFIX`, the bridge pattern): bucket ACL rows
// name that key (`subject_type = 'api_key'`), so a rotated S3 key keeps its
// grants. The API key goes with the last S3 key that uses it.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use rusqlite::OptionalExtension;

use super::*;

/// Package id of the app; instance ids are `s3-<8 hex>`.
pub const S3_PACKAGE_ID: &str = "s3";

/// `resource_permissions.resource_type` of bucket ACL rows.
pub const S3_BUCKET_ACL_TYPE: &str = "s3_bucket";

/// `addon_config` key prefix of an instance's per-node settings; a node that
/// has one hosts the instance.
pub const S3_NODE_SETTINGS_PREFIX: &str = "__s3_node/";

/// Field of those settings: when the node became a host (ms).
const S3_HOST_SINCE: &str = "host_since";

/// `addon_config` key holding the organization the instance belongs to:
/// the one it was installed in (owner decision P16), recorded once.
pub const S3_ORG_KEY: &str = "__s3_org";

/// `key_prefix` shown for a service key's API key in the key list.
const S3_API_KEY_PREFIX: &str = "s3";

/// Moves on every change of a key, a bucket or an ACL row seen by this node,
/// local or replicated; the key cache of a running instance drops entries of
/// an older generation (plan section 7.1).
static S3_GENERATION: AtomicU64 = AtomicU64::new(1);

pub fn s3_generation() -> u64 {
    S3_GENERATION.load(Ordering::Acquire)
}

pub fn bump_s3_generation() {
    S3_GENERATION.fetch_add(1, Ordering::AcqRel);
}

static S3_ACCESS: std::sync::LazyLock<tokio::sync::watch::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(()).0);

/// Wakes after a committed change of who may reach the files of a bucket: its
/// access list, its policy or the members of a group, here or on another node.
/// It does not say what changed, since whoever listens may just have lost the
/// right to know. A key, a quota or another setting moves only
/// [`s3_generation`].
pub(crate) fn s3_access_changes() -> tokio::sync::watch::Receiver<()> {
    S3_ACCESS.subscribe()
}

/// Called once the change is committed, and after the permission checker has
/// it when it answers from memory about it.
pub(crate) fn s3_access_changed() {
    S3_ACCESS.send_replace(());
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// One row of `s3_buckets`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DbS3Bucket {
    pub instance_id: String,
    pub bucket: String,
    pub bucket_id: String,
    pub org_id: String,
    /// `user` | `key`.
    pub owner_kind: String,
    /// User id, or the API key uid of a service key.
    pub owner_id: String,
    pub project_id: Option<String>,
    pub created_at: i64,
    pub versioning: String,
    pub object_lock_enabled: bool,
    pub default_retention_json: Option<String>,
    pub lifecycle_json: Option<String>,
    pub policy_json: Option<String>,
    pub cors_json: Option<String>,
    pub sse_default: String,
    pub quota_bytes: Option<i64>,
    pub quota_objects: Option<i64>,
    pub tags_json: Option<String>,
    pub home_node: String,
    pub replica_node: Option<String>,
    pub generation: i64,
    pub updated_at: i64,
    /// Plan decision P4: may hold COMPLIANCE retention (an archive without
    /// personal data). Absent in rows from nodes before v224.
    #[serde(default)]
    pub compliance_archive: bool,
    /// When this registration of the name was made, never before the newest
    /// operation its node had seen from the mesh: of two registrations of
    /// one name made apart, the earlier one keeps it (S3-8).
    #[serde(default)]
    pub registered_at: i64,
}

impl DbS3Bucket {
    /// The identity the engine compares with `Principal::owner_id`.
    pub fn owner_subject(&self) -> String {
        format!("{}:{}", self.owner_kind, self.owner_id)
    }
}

const BUCKET_COLUMNS: &str = "instance_id, bucket, bucket_id, org_id, owner_kind, owner_id, \
     project_id, created_at, versioning, object_lock_enabled, default_retention_json, \
     lifecycle_json, policy_json, cors_json, sse_default, quota_bytes, quota_objects, tags_json, \
     home_node, replica_node, generation, updated_at, compliance_archive, registered_at";

fn map_bucket_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DbS3Bucket> {
    Ok(DbS3Bucket {
        instance_id: r.get(0)?,
        bucket: r.get(1)?,
        bucket_id: r.get(2)?,
        org_id: r.get(3)?,
        owner_kind: r.get(4)?,
        owner_id: r.get(5)?,
        project_id: r.get(6)?,
        created_at: r.get(7)?,
        versioning: r.get(8)?,
        object_lock_enabled: r.get::<_, i64>(9)? != 0,
        default_retention_json: r.get(10)?,
        lifecycle_json: r.get(11)?,
        policy_json: r.get(12)?,
        cors_json: r.get(13)?,
        sse_default: r.get(14)?,
        quota_bytes: r.get(15)?,
        quota_objects: r.get(16)?,
        tags_json: r.get(17)?,
        home_node: r.get(18)?,
        replica_node: r.get(19)?,
        generation: r.get(20)?,
        updated_at: r.get(21)?,
        compliance_archive: r.get::<_, i64>(22)? != 0,
        registered_at: r.get(23)?,
    })
}

/// Upsert of the row of the registration that holds its name. A row for the
/// same name but another `bucket_id` changes nothing here; the ledger apply
/// settles such a conflict ([`s3_bucket_apply_tx`]).
fn s3_bucket_upsert_tx(tx: &rusqlite::Transaction<'_>, b: &DbS3Bucket) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO s3_buckets ({BUCKET_COLUMNS}) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24) \
             ON CONFLICT(instance_id, bucket) DO UPDATE SET \
             versioning = excluded.versioning, object_lock_enabled = excluded.object_lock_enabled, \
             default_retention_json = excluded.default_retention_json, \
             lifecycle_json = excluded.lifecycle_json, policy_json = excluded.policy_json, \
             cors_json = excluded.cors_json, sse_default = excluded.sse_default, \
             quota_bytes = excluded.quota_bytes, quota_objects = excluded.quota_objects, \
             tags_json = excluded.tags_json, home_node = excluded.home_node, \
             replica_node = excluded.replica_node, generation = excluded.generation, \
             updated_at = excluded.updated_at, compliance_archive = excluded.compliance_archive \
             WHERE s3_buckets.bucket_id = excluded.bucket_id"
        ),
        rusqlite::params![
            b.instance_id,
            b.bucket,
            b.bucket_id,
            b.org_id,
            b.owner_kind,
            b.owner_id,
            b.project_id,
            b.created_at,
            b.versioning,
            b.object_lock_enabled as i64,
            b.default_retention_json,
            b.lifecycle_json,
            b.policy_json,
            b.cors_json,
            b.sse_default,
            b.quota_bytes,
            b.quota_objects,
            b.tags_json,
            b.home_node,
            b.replica_node,
            b.generation,
            b.updated_at,
            b.compliance_archive as i64,
            b.registered_at,
        ],
    )?;
    Ok(())
}

/// The stamp of a registration made now: at least the newest clock seen in
/// the mesh, so a node whose clock runs late does not take the name of an
/// older bucket it has not heard of yet.
pub fn s3_registration_stamp() -> i64 {
    now_ms().max(crate::sync::runtime::core_hlc_now().wall_time_ms)
}

/// Where a registration is kept on this node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// It holds the name (`s3_buckets`).
    Name,
    /// Another registration holds the name (`s3_bucket_contenders`).
    Contender,
}

fn registration_tx(
    tx: &rusqlite::Connection,
    bucket_id: &str,
) -> Result<Option<(Held, DbS3Bucket)>> {
    let held = tx
        .query_row(
            &format!("SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE bucket_id = ?1"),
            rusqlite::params![bucket_id],
            map_bucket_row,
        )
        .optional()?;
    if let Some(row) = held {
        return Ok(Some((Held::Name, row)));
    }
    let json: Option<String> = tx
        .query_row(
            "SELECT row_json FROM s3_bucket_contenders WHERE bucket_id = ?1",
            rusqlite::params![bucket_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match json {
        Some(j) => Some((Held::Contender, serde_json::from_str(&j)?)),
        None => None,
    })
}

fn contender_put_tx(tx: &rusqlite::Transaction<'_>, row: &DbS3Bucket) -> Result<()> {
    tx.execute(
        "INSERT INTO s3_bucket_contenders (bucket_id, instance_id, bucket, row_json) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(bucket_id) DO UPDATE SET instance_id = excluded.instance_id, \
            bucket = excluded.bucket, row_json = excluded.row_json",
        rusqlite::params![
            row.bucket_id,
            row.instance_id,
            row.bucket,
            serde_json::to_string(row)?
        ],
    )?;
    Ok(())
}

fn registration_remove_tx(tx: &rusqlite::Transaction<'_>, bucket_id: &str) -> Result<()> {
    for table in ["s3_buckets", "s3_bucket_contenders"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE bucket_id = ?1"),
            rusqlite::params![bucket_id],
        )?;
    }
    Ok(())
}

/// The registrations waiting for a name another one holds, by instance
/// (`None` = of every instance).
fn contenders_tx(
    tx: &rusqlite::Connection,
    instance_id: Option<&str>,
    bucket: Option<&str>,
) -> Result<Vec<DbS3Bucket>> {
    let mut stmt = tx.prepare(
        "SELECT row_json FROM s3_bucket_contenders \
         WHERE (?1 IS NULL OR instance_id = ?1) AND (?2 IS NULL OR bucket = ?2) \
         ORDER BY instance_id, bucket, bucket_id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id, bucket], |r| {
            r.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.iter()
        .map(|j| serde_json::from_str(j).map_err(Into::into))
        .collect()
}

/// Gives the name to the registration that wins it and keeps the others as
/// contenders. The rule gives the same answer on every node: the earliest
/// registration, then the smaller id. `true` = the holder changed.
fn settle_name_tx(tx: &rusqlite::Transaction<'_>, instance_id: &str, bucket: &str) -> Result<bool> {
    let contenders = contenders_tx(tx, Some(instance_id), Some(bucket))?;
    if contenders.is_empty() {
        return Ok(false);
    }
    let holder = tx
        .query_row(
            &format!(
                "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
            ),
            rusqlite::params![instance_id, bucket],
            map_bucket_row,
        )
        .optional()?;
    let holder_id = holder.as_ref().map(|h| h.bucket_id.clone());
    let winner = holder
        .iter()
        .chain(&contenders)
        .min_by_key(|r| (r.registered_at, r.bucket_id.clone()))
        .cloned()
        .expect("at least one contender");
    if holder_id.as_deref() == Some(winner.bucket_id.as_str()) {
        return Ok(false);
    }
    registration_remove_tx(tx, &winner.bucket_id)?;
    if let Some(old) = &holder {
        registration_remove_tx(tx, &old.bucket_id)?;
        contender_put_tx(tx, old)?;
    }
    s3_bucket_upsert_tx(tx, &winner)?;
    audit_name_tx(tx, &winner, holder.as_ref())?;
    Ok(true)
}

/// Audit of a bucket name more than one registration asked for: which one
/// holds it now and which one does not.
fn audit_name_tx(
    tx: &rusqlite::Transaction<'_>,
    holder: &DbS3Bucket,
    displaced: Option<&DbS3Bucket>,
) -> Result<()> {
    let of = |r: &DbS3Bucket| {
        serde_json::json!({
            "bucket_id": r.bucket_id,
            "home_node": r.home_node,
            "owner": r.owner_subject(),
            "registered_at": r.registered_at,
        })
    };
    log_audit_tx(
        tx,
        None,
        Some(&holder.instance_id),
        if displaced.is_some() {
            "s3.bucket.name_conflict"
        } else {
            "s3.bucket.name_restored"
        },
        Some(&format!("s3_bucket:{}", holder.bucket)),
        Some(
            &serde_json::json!({ "holder": of(holder), "displaced": displaced.map(of) })
                .to_string(),
        ),
        None,
        crate::sync::runtime::local_node_id().as_deref(),
    )?;
    Ok(())
}

/// Applies a registration a peer (or this node) wrote to the ledger. Two
/// buckets created under one name on two nodes that did not see each other
/// are both kept: one holds the name ([`settle_name_tx`]), the other waits,
/// its data untouched on its node. Returns the rows changed.
pub(crate) fn s3_bucket_apply_tx(
    tx: &rusqlite::Transaction<'_>,
    incoming: &DbS3Bucket,
) -> Result<usize> {
    if let Some((held, row)) = registration_tx(tx, &incoming.bucket_id)? {
        if row.instance_id != incoming.instance_id {
            tracing::warn!(bucket_id = %incoming.bucket_id, "s3: bucket id of another instance, refused");
            return Ok(0);
        }
        if row.bucket != incoming.bucket {
            // Registered again under another name (an adoption): the later
            // registration of the same bucket counts.
            if incoming.registered_at <= row.registered_at {
                return Ok(0);
            }
            registration_remove_tx(tx, &row.bucket_id)?;
            settle_name_tx(tx, &row.instance_id, &row.bucket)?;
        } else {
            if held == Held::Name {
                s3_bucket_upsert_tx(tx, incoming)?;
            } else {
                contender_put_tx(
                    tx,
                    &DbS3Bucket {
                        org_id: row.org_id,
                        owner_kind: row.owner_kind,
                        owner_id: row.owner_id,
                        created_at: row.created_at,
                        registered_at: row.registered_at,
                        ..incoming.clone()
                    },
                )?;
            }
            settle_name_tx(tx, &incoming.instance_id, &incoming.bucket)?;
            return Ok(1);
        }
    }
    let holder = tx
        .query_row(
            &format!(
                "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
            ),
            rusqlite::params![incoming.instance_id, incoming.bucket],
            map_bucket_row,
        )
        .optional()?;
    match holder {
        None => s3_bucket_upsert_tx(tx, incoming)?,
        Some(holder) => {
            contender_put_tx(tx, incoming)?;
            if !settle_name_tx(tx, &incoming.instance_id, &incoming.bucket)? {
                audit_name_tx(tx, &holder, Some(incoming))?;
            }
        }
    }
    Ok(1)
}

/// Drops what this node keeps about the buckets and keys of an instance
/// another node uninstalled. Nothing is written to the ledger: every node
/// does this for itself.
pub(crate) fn s3_instance_forget_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
) -> Result<()> {
    for table in [
        "s3_buckets",
        "s3_bucket_contenders",
        "s3_outbox_audits",
        "s3_access_key_secrets",
        "s3_access_keys",
        "s3_deleted_keys",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE instance_id = ?1"),
            [instance_id],
        )?;
    }
    Ok(())
}

/// Removes one registration (a bucket deleted on its node); the name goes to
/// the next registration waiting for it, if any.
pub(crate) fn s3_bucket_unregister_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbS3Bucket,
) -> Result<usize> {
    let held = registration_tx(tx, &row.bucket_id)?
        .is_some_and(|(_, r)| r.instance_id == row.instance_id && r.bucket == row.bucket);
    if !held {
        return Ok(0);
    }
    registration_remove_tx(tx, &row.bucket_id)?;
    settle_name_tx(tx, &row.instance_id, &row.bucket)?;
    Ok(1)
}

/// One row of `s3_access_keys`. There is deliberately no secret field.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DbS3AccessKey {
    pub access_key_id: String,
    pub instance_id: String,
    pub org_id: String,
    /// `user` | `project` | `service` | `console`.
    pub kind: String,
    pub user_id: Option<String>,
    pub project_id: Option<String>,
    pub api_key_uid: Option<String>,
    pub name: String,
    pub scope_json: String,
    /// `active` | `inactive`.
    pub status: String,
    pub created_at: i64,
    pub created_by: String,
    pub expires_at: Option<i64>,
    /// Local to the node that served the request; never replicated.
    #[serde(skip)]
    pub last_used_at: Option<i64>,
    pub updated_at: i64,
    /// When the status was last set, in an order all nodes share
    /// ([`status_stamp`]); empty = the status the key was made with.
    #[serde(default)]
    pub status_version: String,
}

impl std::fmt::Debug for DbS3AccessKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbS3AccessKey")
            .field("access_key_id", &self.access_key_id)
            .field("instance_id", &self.instance_id)
            .field("kind", &self.kind)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl DbS3AccessKey {
    /// The identity the key acts as: `user:<id>` or `key:<api key uid>`.
    pub fn subject(&self) -> String {
        match (&self.api_key_uid, &self.user_id) {
            (Some(uid), _) if self.kind == "service" => format!("key:{uid}"),
            (_, Some(user)) => format!("user:{user}"),
            _ => format!("key:{}", self.access_key_id),
        }
    }
}

const KEY_COLUMNS: &str = "access_key_id, instance_id, org_id, kind, user_id, project_id, \
     api_key_uid, name, scope_json, status, created_at, created_by, expires_at, last_used_at, \
     updated_at, status_version";

fn map_key_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DbS3AccessKey> {
    Ok(DbS3AccessKey {
        access_key_id: r.get(0)?,
        instance_id: r.get(1)?,
        org_id: r.get(2)?,
        kind: r.get(3)?,
        user_id: r.get(4)?,
        project_id: r.get(5)?,
        api_key_uid: r.get(6)?,
        name: r.get(7)?,
        scope_json: r.get(8)?,
        status: r.get(9)?,
        created_at: r.get(10)?,
        created_by: r.get(11)?,
        expires_at: r.get(12)?,
        last_used_at: r.get(13)?,
        updated_at: r.get(14)?,
        status_version: r.get(15)?,
    })
}

fn key_tx(tx: &rusqlite::Connection, access_key_id: &str) -> Result<Option<DbS3AccessKey>> {
    Ok(tx
        .query_row(
            &format!("SELECT {KEY_COLUMNS} FROM s3_access_keys WHERE access_key_id = ?1"),
            rusqlite::params![access_key_id],
            map_key_row,
        )
        .optional()?)
}

/// Writes a key row. Of a key that is here only its status and its end
/// change: its identity, name and scope are those it was made with, and
/// `last_used_at` is local.
fn s3_key_upsert_tx(tx: &rusqlite::Transaction<'_>, k: &DbS3AccessKey) -> Result<()> {
    tx.execute(
        "INSERT INTO s3_access_keys (access_key_id, instance_id, org_id, kind, user_id, \
         project_id, api_key_uid, name, scope_json, status, created_at, created_by, expires_at, \
         updated_at, status_version) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15) \
         ON CONFLICT(access_key_id) DO UPDATE SET status = excluded.status, \
         status_version = excluded.status_version, expires_at = excluded.expires_at, \
         updated_at = excluded.updated_at",
        rusqlite::params![
            k.access_key_id,
            k.instance_id,
            k.org_id,
            k.kind,
            k.user_id,
            k.project_id,
            k.api_key_uid,
            k.name,
            k.scope_json,
            k.status,
            k.created_at,
            k.created_by,
            k.expires_at,
            k.updated_at,
            k.status_version,
        ],
    )?;
    Ok(())
}

/// The place of a status set now in the order of all nodes: later than the one
/// it replaces, also when that came from a node whose clock runs ahead.
fn status_stamp(held: &str) -> String {
    let now = crate::sync::runtime::core_hlc_now();
    let stamp = format!(
        "{:020}.{:010}.{}",
        now.wall_time_ms, now.logical, now.node_id
    );
    if stamp.as_str() > held {
        stamp
    } else {
        format!("{held}+")
    }
}

/// What is known of a key from two rows about it. Neither the order they came
/// in nor the time either was written decides anything: the status is the one
/// set last (off, when that cannot be told), the end is the earlier one, as
/// nothing moves the end of a key back.
fn merge_key(held: &DbS3AccessKey, other: &DbS3AccessKey) -> DbS3AccessKey {
    let rank = |k: &DbS3AccessKey| (k.status_version.clone(), k.status != "active");
    let status = if rank(other) > rank(held) {
        other
    } else {
        held
    };
    DbS3AccessKey {
        status: status.status.clone(),
        status_version: status.status_version.clone(),
        expires_at: match (held.expires_at, other.expires_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
        updated_at: held.updated_at.max(other.updated_at),
        ..held.clone()
    }
}

/// Whether a key of this id was deleted. An id is never used twice, so nothing
/// said about the key later counts.
fn key_deleted_tx(tx: &rusqlite::Connection, access_key_id: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM s3_deleted_keys WHERE access_key_id = ?1)",
        [access_key_id],
        |r| r.get(0),
    )?)
}

/// Removes a key with its secret and keeps the mark that it was deleted.
/// Returns the rows changed.
fn s3_key_remove_tx(tx: &rusqlite::Transaction<'_>, row: &DbS3AccessKey) -> Result<usize> {
    let mut n = 0;
    for table in ["s3_access_keys", "s3_access_key_secrets"] {
        n += tx.execute(
            &format!("DELETE FROM {table} WHERE access_key_id = ?1"),
            [&row.access_key_id],
        )?;
    }
    n += tx.execute(
        "INSERT INTO s3_deleted_keys (access_key_id, instance_id, org_id, deleted_at) \
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT(access_key_id) DO NOTHING",
        rusqlite::params![row.access_key_id, row.instance_id, row.org_id, now_ms()],
    )?;
    Ok(n)
}

/// Applies what a peer (or this node) wrote to the ledger about a key, in any
/// order of arrival. `later` = nothing the ledger said about the key here
/// before is newer; it counts only for a key that is neither here nor marked:
/// one deleted before there were marks stays away. Returns the rows changed.
pub(crate) fn s3_key_apply_tx(
    tx: &rusqlite::Transaction<'_>,
    incoming: &DbS3AccessKey,
    delete: bool,
    later: bool,
) -> Result<usize> {
    if delete {
        return s3_key_remove_tx(tx, incoming);
    }
    if key_deleted_tx(tx, &incoming.access_key_id)? {
        return Ok(0);
    }
    let row = match key_tx(tx, &incoming.access_key_id)? {
        Some(held) => merge_key(&held, incoming),
        None if later => incoming.clone(),
        None => return Ok(0),
    };
    s3_key_upsert_tx(tx, &row)?;
    Ok(1)
}

/// One row of `s3_access_key_secrets`: the secret sealed with this node's
/// settings cipher, bound to [`secret_context`].
#[derive(Clone)]
pub struct DbS3KeySecret {
    pub access_key_id: String,
    pub instance_id: String,
    pub org_id: String,
    pub encrypted_secret: String,
    pub set_at_ms: i64,
}

impl std::fmt::Debug for DbS3KeySecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbS3KeySecret")
            .field("access_key_id", &self.access_key_id)
            .field("instance_id", &self.instance_id)
            .finish_non_exhaustive()
    }
}

/// `encrypt_bound` context of a key's secret (plan section 7.1): a sealed
/// value cannot be replanted under another key, instance or organization.
pub fn secret_context(instance_id: &str, org_id: &str, access_key_id: &str) -> Vec<u8> {
    format!("s3-key|{instance_id}|{org_id}|{access_key_id}").into_bytes()
}

// ---------------------------------------------------------------------------
// Ledger capture
// ---------------------------------------------------------------------------

/// One registration of a bucket: its own place in the last-writer order, so
/// a late delete of an old bucket never touches a new one with its name.
pub fn bucket_resource_id(instance_id: &str, bucket: &str, bucket_id: &str) -> String {
    crate::sync::resource_id::composite_resource_id(&[instance_id, bucket, bucket_id])
}

pub fn key_resource_id(instance_id: &str, access_key_id: &str) -> String {
    crate::sync::resource_id::composite_resource_id(&[instance_id, access_key_id])
}

/// Marks the bucket id in [`acl_resource_id`]; `:` is in no bucket name.
pub const S3_ACL_BUCKET_ID_PREFIX: &str = "id:";

/// `resource_permissions.resource_id` of one bucket's ACL rows. Bound to the
/// bucket's id, not its name: a name can pass to another bucket (deleted and
/// made again, or a conflict between two nodes), its grants must not.
pub fn acl_resource_id(instance_id: &str, bucket_id: &str) -> String {
    format!("{instance_id}|{S3_ACL_BUCKET_ID_PREFIX}{bucket_id}")
}

/// Whether an ACL resource id names a bucket by its id ([`acl_resource_id`]).
pub fn is_acl_resource_id(resource_id: &str) -> bool {
    resource_id
        .split_once('|')
        .and_then(|(instance, rest)| Some((instance, rest.strip_prefix(S3_ACL_BUCKET_ID_PREFIX)?)))
        .is_some_and(|(instance, id)| !instance.is_empty() && !id.is_empty())
}

fn row_fields<T: serde::Serialize>(
    row: &T,
) -> Result<BTreeMap<String, crate::sync::ledger::FieldValue>> {
    let mut changed_fields = BTreeMap::new();
    changed_fields.insert(
        "row_json".to_string(),
        field_string(&serde_json::to_string(row)?),
    );
    Ok(changed_fields)
}

fn capture_bucket_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbS3Bucket,
    action: crate::sync::runtime::SqlWriteAction,
) -> Result<()> {
    record_core_capture_for_org_tx(
        tx,
        crate::sync::core_registry::CoreSyncResourceKind::S3Bucket,
        &row.org_id,
        bucket_resource_id(&row.instance_id, &row.bucket, &row.bucket_id),
        action,
        row_fields(row)?,
        None,
    )?;
    Ok(())
}

fn capture_key_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbS3AccessKey,
    action: crate::sync::runtime::SqlWriteAction,
) -> Result<()> {
    record_core_capture_for_org_tx(
        tx,
        crate::sync::core_registry::CoreSyncResourceKind::S3AccessKey,
        &row.org_id,
        key_resource_id(&row.instance_id, &row.access_key_id),
        action,
        row_fields(row)?,
        None,
    )?;
    Ok(())
}

/// The marks of deleted keys of the installed instances, as rows a delete
/// entry carries: only the ids in them say anything.
fn deleted_keys_tx(tx: &rusqlite::Connection) -> Result<Vec<DbS3AccessKey>> {
    let mut stmt = tx.prepare(
        "SELECT d.access_key_id, d.instance_id, d.org_id, d.deleted_at FROM s3_deleted_keys d \
         JOIN addons a ON a.addon_id = d.instance_id \
         JOIN organizations o ON o.org_id = d.org_id ORDER BY d.instance_id, d.access_key_id",
    )?;
    let rows = stmt
        .query_map([], |r| {
            let deleted_at: i64 = r.get(3)?;
            Ok(DbS3AccessKey {
                access_key_id: r.get(0)?,
                instance_id: r.get(1)?,
                org_id: r.get(2)?,
                kind: "user".into(),
                user_id: None,
                project_id: None,
                api_key_uid: None,
                name: "deleted".into(),
                scope_json: "{}".into(),
                status: "inactive".into(),
                created_at: deleted_at,
                created_by: String::new(),
                expires_at: Some(deleted_at),
                last_used_at: None,
                updated_at: deleted_at,
                status_version: String::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The rows `reseed_core_state_from_current_rows` writes again: every key and
/// every mark of a deleted one, and the buckets `node` keeps. A bucket of
/// another node is that node's to write: what this one holds about it may be
/// out of date.
pub(crate) fn s3_reseed_tx(
    tx: &rusqlite::Transaction<'_>,
    kind: crate::sync::core_registry::CoreSyncResourceKind,
    node: &str,
) -> Result<usize> {
    use crate::sync::core_registry::CoreSyncResourceKind as K;
    use crate::sync::runtime::SqlWriteAction::{Delete, Insert};
    let mut emitted = 0;
    match kind {
        K::S3Bucket => {
            for row in registrations_of_tx(tx, None, node)? {
                capture_bucket_tx(tx, &row, Insert)?;
                emitted += 1;
            }
        }
        K::S3AccessKey => {
            let rows = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT {KEY_COLUMNS} FROM s3_access_keys ORDER BY instance_id, access_key_id"
                ))?;
                let rows = stmt
                    .query_map([], map_key_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };
            for row in rows {
                capture_key_tx(tx, &row, Insert)?;
                emitted += 1;
            }
            for row in deleted_keys_tx(tx)? {
                capture_key_tx(tx, &row, Delete)?;
                emitted += 1;
            }
        }
        _ => {}
    }
    Ok(emitted)
}

// ---------------------------------------------------------------------------
// Instance
// ---------------------------------------------------------------------------

/// The organization an installed instance belongs to (owner decision
/// P16): the one recorded when it was installed, else the default
/// organization, the only one the platform installs native applications
/// in. `None` = no such instance.
pub fn s3_instance_org(pool: &DbPool, instance_id: &str) -> Result<Option<String>> {
    let conn = acquire_read(pool)?;
    Ok(conn
        .query_row(
            "SELECT COALESCE((SELECT value FROM addon_config WHERE addon_id = ?2 AND key = ?3), ?4) \
             FROM addons WHERE package_id = ?1 AND addon_id = ?2",
            rusqlite::params![
                S3_PACKAGE_ID,
                instance_id,
                S3_ORG_KEY,
                crate::services::org::DEFAULT_ORG_ID
            ],
            |r| r.get(0),
        )
        .optional()?)
}

/// Keys and buckets of an instance recorded for another organization than
/// the instance's (owner decision P20), as (access key id or bucket name,
/// organization). The system buckets (the access log archive) belong to no
/// organization of a person and are left out. Empty when the instance is
/// not installed here.
#[allow(clippy::type_complexity)]
pub fn s3_foreign_org_entries(
    pool: &DbPool,
    instance_id: &str,
) -> Result<(Vec<(String, String)>, Vec<(String, String)>)> {
    let Some(org) = s3_instance_org(pool, instance_id)? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let conn = acquire_read(pool)?;
    let pairs = |sql: &str| -> Result<Vec<(String, String)>> {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt
            .query_map(rusqlite::params![instance_id, org], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    };
    Ok((
        pairs(
            "SELECT access_key_id, org_id FROM s3_access_keys \
             WHERE instance_id = ?1 AND org_id != ?2 ORDER BY access_key_id",
        )?,
        pairs(
            "SELECT bucket, org_id FROM s3_buckets \
             WHERE instance_id = ?1 AND org_id != ?2 \
               AND NOT (owner_kind = 'key' AND owner_id = 'tentaflow-system') \
             ORDER BY bucket",
        )?,
    ))
}

/// Records the organization the instance was installed in, unless one is
/// recorded already: it never changes (owner decision P16). Replicated
/// with the instance's settings.
pub fn s3_instance_org_record(pool: &DbPool, instance_id: &str, org_id: &str) -> Result<()> {
    let held: Option<String> = {
        let conn = acquire_read(pool)?;
        conn.query_row(
            "SELECT value FROM addon_config WHERE addon_id = ?1 AND key = ?2",
            rusqlite::params![instance_id, S3_ORG_KEY],
            |r| r.get(0),
        )
        .optional()?
    };
    if held.is_none() {
        crate::db::repository::upsert_addon_config_value(
            pool,
            instance_id,
            S3_ORG_KEY,
            org_id,
            false,
            None,
        )?;
    }
    Ok(())
}

/// Whether keys of a removed instance with this id are kept here, or its
/// removal or purge is recorded: the id is not given to a new instance
/// (review S3-6-3 W17).
pub fn s3_instance_id_retained(pool: &DbPool, instance_id: &str) -> Result<bool> {
    let conn = acquire_read(pool)?;
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM s3_instance_keys WHERE instance_id = ?1) \
             OR EXISTS(SELECT 1 FROM s3_removed_instances WHERE instance_id = ?1) \
             OR EXISTS(SELECT 1 FROM s3_removed_instance_purges WHERE instance_id = ?1)",
        rusqlite::params![instance_id],
        |r| r.get(0),
    )?)
}

/// Whether the instance is installed on this node.
pub fn s3_instance_installed(pool: &DbPool, instance_id: &str) -> Result<bool> {
    let conn = acquire_read(pool)?;
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2)",
        rusqlite::params![S3_PACKAGE_ID, instance_id],
        |r| r.get(0),
    )?)
}

/// Every installed S3 instance.
pub fn s3_installed_instances(pool: &DbPool) -> Result<Vec<String>> {
    let conn = acquire_read(pool)?;
    let mut stmt =
        conn.prepare_cached("SELECT addon_id FROM addons WHERE package_id = ?1 ORDER BY addon_id")?;
    let rows = stmt
        .query_map(rusqlite::params![S3_PACKAGE_ID], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn hosts_of(conn: &rusqlite::Connection, instance_id: &str) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT substr(key, length(?2) + 1) AS node, \
                COALESCE(json_extract(value, '$.' || ?3), 0) AS since \
         FROM addon_config \
         WHERE addon_id = ?1 AND substr(key, 1, length(?2)) = ?2 \
           AND NOT EXISTS (SELECT 1 FROM revoked_nodes r \
                           WHERE r.node_id = substr(key, length(?2) + 1)) \
         ORDER BY since, node",
    )?;
    let rows = stmt
        .query_map(
            rusqlite::params![instance_id, S3_NODE_SETTINGS_PREFIX, S3_HOST_SINCE],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The hosts of the instance, each with the time it became one: the nodes
/// that have settings for it and were not removed from the mesh (owner
/// decision P21: a paired node is trusted, and nothing is approved here).
/// The order is the same on every node and starts with the earliest; a host
/// from before the times were kept counts as 0.
pub fn s3_hosts(pool: &DbPool, instance_id: &str) -> Result<Vec<(String, i64)>> {
    hosts_of(&*acquire_read(pool)?, instance_id)
}

/// The nodes of [`s3_hosts`]. Only these get the instance's keys, keep its
/// buckets and forward requests to one another.
pub fn s3_instance_nodes(pool: &DbPool, instance_id: &str) -> Result<BTreeSet<String>> {
    Ok(s3_hosts(pool, instance_id)?
        .into_iter()
        .map(|(node, _)| node)
        .collect())
}

/// The host that makes the first keys of the instance, the earliest one; the
/// others wait for them. Two hosts would otherwise each write data under a
/// key of their own.
pub fn s3_first_host(pool: &DbPool, instance_id: &str) -> Result<Option<String>> {
    Ok(s3_hosts(pool, instance_id)?
        .into_iter()
        .next()
        .map(|(node, _)| node))
}

/// Stores the settings that make `node` a host of the instance, with an audit
/// entry named `action`. The time it became one stays from the first time.
pub fn s3_node_settings_set(
    pool: &DbPool,
    instance_id: &str,
    node: &str,
    mut settings: serde_json::Value,
    action: &str,
    actor_user_id: &str,
) -> Result<()> {
    with_writer_tx(pool, |tx| {
        let key = format!("{S3_NODE_SETTINGS_PREFIX}{node}");
        let since: Option<i64> = tx
            .query_row(
                "SELECT COALESCE(json_extract(value, '$.' || ?3), 0) FROM addon_config \
                 WHERE addon_id = ?1 AND key = ?2",
                rusqlite::params![instance_id, key, S3_HOST_SINCE],
                |r| r.get(0),
            )
            .optional()?;
        settings[S3_HOST_SINCE] = since.unwrap_or_else(now_ms).into();
        let value = settings.to_string();
        upsert_addon_config_value_tx(tx, instance_id, &key, &value, false, Some(actor_user_id))?;
        log_audit_tx(
            tx,
            Some(actor_user_id),
            Some(instance_id),
            action,
            Some(&format!("s3_instance:{instance_id}")),
            Some(&format!("node={node} settings={value}")),
            None,
            Some(node),
        )
    })?;
    bump_s3_generation();
    Ok(())
}

/// Removes a host that is gone for good: its settings go on every node, so
/// nothing waits for it any more. Its buckets stay registered until an
/// administrator brings their volume to another node. `false` = the node has
/// no settings for the instance.
pub fn s3_host_remove(
    pool: &DbPool,
    instance_id: &str,
    node: &str,
    actor_user_id: &str,
    local_node: &str,
) -> Result<bool> {
    let removed = with_writer_tx(pool, |tx| {
        let key = format!("{S3_NODE_SETTINGS_PREFIX}{node}");
        let known: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM addon_config WHERE addon_id = ?1 AND key = ?2)",
            rusqlite::params![instance_id, key],
            |r| r.get(0),
        )?;
        if known {
            delete_addon_config_value_tx(tx, instance_id, &key)?;
            log_audit_tx(
                tx,
                Some(actor_user_id),
                Some(instance_id),
                "s3.instance.host_remove",
                Some(&format!("s3_instance:{instance_id}")),
                Some(&serde_json::json!({ "node": node }).to_string()),
                None,
                Some(local_node),
            )?;
        }
        Ok(known)
    })?;
    bump_s3_generation();
    Ok(removed)
}

/// Writes what only this node may say about the instance to the ledger again
/// when the ledger does not have it from this node: its buckets with their
/// grants, and its host settings. That is so after an upgrade (before S3-8
/// buckets were named otherwise) and when another node rewrote the ledger
/// from its own rows. Returns the entries written.
pub fn s3_publish_home_rows(pool: &DbPool, instance_id: &str, node: &str) -> Result<usize> {
    use crate::sync::core_registry::CoreSyncResourceKind::AddonConfig;
    use crate::sync::runtime::SqlWriteAction::Insert;
    let author = crate::sync::runtime::core_hlc_now().node_id;
    with_writer_tx(pool, |tx| {
        let mine = |resource_type: &str, resource_id: &str| -> Result<bool> {
            Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM core_resource_versions \
                 WHERE resource_type = ?1 AND resource_id = ?2 AND hlc_node = ?3)",
                rusqlite::params![resource_type, resource_id, author],
                |r| r.get(0),
            )?)
        };
        let mut written = 0;
        let key = format!("{S3_NODE_SETTINGS_PREFIX}{node}");
        let settings: Option<String> = tx
            .query_row(
                "SELECT value FROM addon_config \
                 WHERE addon_id = ?1 AND key = ?2 AND is_secret = 0",
                rusqlite::params![instance_id, key],
                |r| r.get(0),
            )
            .optional()?;
        let key_id = addon_config_resource_id(instance_id, &key);
        if let Some(value) = settings {
            if addon_is_syncable_tx(tx, instance_id)? && !mine("core.addon_config", &key_id)? {
                record_core_capture_tx(
                    tx,
                    AddonConfig,
                    key_id,
                    Insert,
                    addon_config_changed_fields(instance_id, &key, &value),
                    None,
                )?;
                written += 1;
            }
        }
        for row in registrations_of_tx(tx, Some(instance_id), node)? {
            let id = bucket_resource_id(&row.instance_id, &row.bucket, &row.bucket_id);
            if mine("core.s3_bucket", &id)? {
                continue;
            }
            capture_bucket_tx(tx, &row, Insert)?;
            written += 1 + resource_permissions::publish_resource_tx(
                tx,
                S3_BUCKET_ACL_TYPE,
                &acl_resource_id(instance_id, &row.bucket_id),
            )?;
        }
        Ok(written)
    })
}

/// The registrations of the buckets `node` keeps, those waiting for their
/// name included, of one instance or of all.
fn registrations_of_tx(
    tx: &rusqlite::Connection,
    instance_id: Option<&str>,
    node: &str,
) -> Result<Vec<DbS3Bucket>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {BUCKET_COLUMNS} FROM s3_buckets \
         WHERE home_node = ?1 AND (?2 IS NULL OR instance_id = ?2) ORDER BY instance_id, bucket"
    ))?;
    let mut rows = stmt
        .query_map(rusqlite::params![node, instance_id], map_bucket_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.extend(
        contenders_tx(tx, instance_id, None)?
            .into_iter()
            .filter(|r| r.home_node == node),
    );
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Buckets
// ---------------------------------------------------------------------------

pub fn s3_bucket_list(pool: &DbPool, instance_id: &str) -> Result<Vec<DbS3Bucket>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 ORDER BY bucket"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], map_bucket_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Home node and id of every bucket of the instance that `node` does not
/// keep, by name.
pub fn s3_buckets_elsewhere(
    pool: &DbPool,
    instance_id: &str,
    node: &str,
) -> Result<HashMap<String, (String, String)>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT bucket, home_node, bucket_id FROM s3_buckets \
         WHERE instance_id = ?1 AND home_node <> ?2",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id, node], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn s3_bucket_get(pool: &DbPool, instance_id: &str, bucket: &str) -> Result<Option<DbS3Bucket>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
    ))?;
    Ok(stmt
        .query_row(rusqlite::params![instance_id, bucket], map_bucket_row)
        .optional()?)
}

/// Outcome of registering a bucket name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketInsert {
    Created,
    /// The name is taken by a bucket with the same owner.
    OwnedByYou,
    Taken,
}

/// Registers a new bucket (its database already exists on the home node).
pub fn s3_bucket_insert(
    pool: &DbPool,
    row: &DbS3Bucket,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<BucketInsert> {
    let out = with_writer_tx(pool, |tx| {
        let held: Option<(String, String)> = tx
            .query_row(
                "SELECT owner_kind, owner_id FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2",
                rusqlite::params![row.instance_id, row.bucket],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((kind, id)) = held {
            return Ok(if kind == row.owner_kind && id == row.owner_id {
                BucketInsert::OwnedByYou
            } else {
                BucketInsert::Taken
            });
        }
        s3_bucket_upsert_tx(tx, row)?;
        capture_bucket_tx(tx, row, crate::sync::runtime::SqlWriteAction::Insert)?;
        outbox_memory_put_tx(tx, &row.instance_id, &row.bucket_id, 0, "")?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(&row.instance_id),
            "s3.bucket.create",
            Some(&format!("s3_bucket:{}", row.bucket)),
            Some(&format!(
                "owner={} bucket_id={} home_node={}",
                row.owner_subject(),
                row.bucket_id,
                row.home_node
            )),
            None,
            node_id,
        )?;
        Ok(BucketInsert::Created)
    })?;
    if out == BucketInsert::Created {
        bump_s3_generation();
    }
    Ok(out)
}

/// Outcome of [`s3_bucket_adopt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BucketAdopt {
    /// Registered on the adopting node: the row as stored, and the node it
    /// was registered on before when it moved.
    Adopted {
        row: DbS3Bucket,
        previous_home: Option<String>,
    },
    /// The name belongs to another bucket of the instance.
    NameTaken,
    /// The bucket id is registered under another name, in another instance
    /// or for another organization: never taken over (audit S3-6-3 N24).
    RegisteredElsewhere(&'static str),
    /// Registered on another node of the instance: the caller has to
    /// confirm that node by name before the registration moves.
    MoveNotConfirmed(String),
    /// Registered on another node that still hosts the instance: the
    /// bucket may be live there, so it does not move.
    HomeStillHosts(String),
}

/// What [`s3_bucket_adopt`] decides for a row before it writes anything.
enum AdoptPlan {
    Refused(BucketAdopt),
    /// Registered on the adopting node already.
    Keep(DbS3Bucket),
    /// Registered on a node that left the instance, confirmed: moves here.
    Move(DbS3Bucket),
    /// Registered here under a name another bucket holds: takes a new name.
    Rename(DbS3Bucket),
    /// Not registered: a new row.
    Insert,
}

/// The checks of [`s3_bucket_adopt`], on a connection that writes nothing.
fn adopt_plan(
    conn: &rusqlite::Connection,
    row: &DbS3Bucket,
    moved_from: Option<&str>,
) -> Result<AdoptPlan> {
    let by_id = registration_tx(conn, &row.bucket_id)?;
    if by_id
        .as_ref()
        .is_some_and(|(_, held)| held.instance_id != row.instance_id)
    {
        return Ok(AdoptPlan::Refused(BucketAdopt::RegisteredElsewhere(
            "the bucket id is registered in another instance",
        )));
    }
    let taken: Option<String> = conn
        .query_row(
            "SELECT bucket_id FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2",
            rusqlite::params![row.instance_id, row.bucket],
            |r| r.get(0),
        )
        .optional()?;
    if taken.is_some_and(|id| id != row.bucket_id) {
        return Ok(AdoptPlan::Refused(BucketAdopt::NameTaken));
    }
    Ok(match by_id {
        Some((_, held)) if held.org_id != row.org_id => AdoptPlan::Refused(
            BucketAdopt::RegisteredElsewhere("the bucket is registered for another organization"),
        ),
        // Lost its name to a bucket another node made meanwhile: takes a
        // free one, on its own node only.
        Some((Held::Contender, held)) if held.home_node == row.home_node => AdoptPlan::Rename(held),
        Some((_, held)) if held.bucket != row.bucket => AdoptPlan::Refused(
            BucketAdopt::RegisteredElsewhere("the bucket id is registered under another name"),
        ),
        Some((_, held)) if held.home_node == row.home_node => AdoptPlan::Keep(held),
        Some((_, held)) => {
            if moved_from != Some(held.home_node.as_str()) {
                return Ok(AdoptPlan::Refused(BucketAdopt::MoveNotConfirmed(
                    held.home_node,
                )));
            }
            let hosts = hosts_of(conn, &row.instance_id)?;
            if hosts.iter().any(|(node, _)| *node == held.home_node) {
                AdoptPlan::Refused(BucketAdopt::HomeStillHosts(held.home_node))
            } else {
                AdoptPlan::Move(held)
            }
        }
        None => AdoptPlan::Insert,
    })
}

/// The refusal [`s3_bucket_adopt`] would give `row` now, without writing:
/// the engine asks before it opens the bucket's database as a writer
/// (audit S3-6-4 N35). `None` = it would be adopted; the transaction that
/// writes checks again.
pub fn s3_bucket_adopt_refusal(
    pool: &DbPool,
    row: &DbS3Bucket,
    moved_from: Option<&str>,
) -> Result<Option<BucketAdopt>> {
    let conn = acquire_read(pool)?;
    Ok(match adopt_plan(&conn, row, moved_from)? {
        AdoptPlan::Refused(why) => Some(why),
        _ => None,
    })
}

/// Registers again a bucket found on this node's volume (owner decision
/// P12), with audit `s3.bucket.adopt` in the same transaction. A row with
/// the same bucket id on another node of the instance moves to
/// `row.home_node` and keeps its owner and settings, only when that node no
/// longer hosts the instance and the caller confirmed it (`moved_from`;
/// audit S3-6-3 N24). Refused when the name belongs to another bucket, or
/// the bucket id is registered under another name, in another instance or
/// for another organization. Every check runs in the transaction that
/// writes the row.
pub fn s3_bucket_adopt(
    pool: &DbPool,
    row: &DbS3Bucket,
    moved_from: Option<&str>,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<BucketAdopt> {
    let out = with_writer_tx(pool, |tx| {
        let plan = adopt_plan(tx, row, moved_from)?;
        // Where the owner comes from (audit S3-6-4 N34): a registration
        // keeps its own; a new one takes the request's, never the owner the
        // bucket's database recorded.
        let owner_source = match plan {
            AdoptPlan::Insert => "request",
            _ => "registration",
        };
        let (stored, previous_home) = match plan {
            AdoptPlan::Refused(why) => return Ok(why),
            AdoptPlan::Keep(held) => (held, None),
            AdoptPlan::Move(mut held) => {
                let previous = std::mem::replace(&mut held.home_node, row.home_node.clone());
                held.generation += 1;
                held.updated_at = row.updated_at;
                s3_bucket_upsert_tx(tx, &held)?;
                capture_bucket_tx(tx, &held, crate::sync::runtime::SqlWriteAction::Update)?;
                (held, Some(previous))
            }
            AdoptPlan::Rename(held) => {
                registration_remove_tx(tx, &held.bucket_id)?;
                capture_bucket_tx(tx, &held, crate::sync::runtime::SqlWriteAction::Delete)?;
                let renamed = DbS3Bucket {
                    bucket: row.bucket.clone(),
                    generation: held.generation + 1,
                    updated_at: row.updated_at,
                    registered_at: row.registered_at,
                    ..held
                };
                s3_bucket_upsert_tx(tx, &renamed)?;
                capture_bucket_tx(tx, &renamed, crate::sync::runtime::SqlWriteAction::Insert)?;
                (renamed, None)
            }
            AdoptPlan::Insert => {
                s3_bucket_upsert_tx(tx, row)?;
                capture_bucket_tx(tx, row, crate::sync::runtime::SqlWriteAction::Insert)?;
                (row.clone(), None)
            }
        };
        // The copy on this volume may be another one than the node's last
        // entry came from (a snapshot, a volume from elsewhere).
        outbox_memory_forget_tx(tx, &stored.instance_id, &stored.bucket_id)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(&row.instance_id),
            "s3.bucket.adopt",
            Some(&format!("s3_bucket:{}", stored.bucket)),
            Some(
                &serde_json::json!({
                    "bucket_id": stored.bucket_id,
                    "owner": stored.owner_subject(),
                    "owner_source": owner_source,
                    "home_node": stored.home_node,
                    "previous_home_node": previous_home,
                })
                .to_string(),
            ),
            None,
            node_id,
        )?;
        Ok(BucketAdopt::Adopted {
            row: stored,
            previous_home,
        })
    })?;
    if matches!(out, BucketAdopt::Adopted { .. }) {
        bump_s3_generation();
    }
    Ok(out)
}

/// The registration of a bucket id in an instance, on whichever node, also
/// one whose name another bucket holds.
pub fn s3_bucket_by_id(
    pool: &DbPool,
    instance_id: &str,
    bucket_id: &str,
) -> Result<Option<DbS3Bucket>> {
    let conn = acquire_read(pool)?;
    Ok(registration_tx(&conn, bucket_id)?
        .map(|(_, row)| row)
        .filter(|row| row.instance_id == instance_id))
}

/// Whether any instance has this bucket registered, on whichever node.
pub fn s3_bucket_registered(pool: &DbPool, bucket_id: &str) -> Result<bool> {
    let conn = acquire_read(pool)?;
    Ok(registration_tx(&conn, bucket_id)?.is_some())
}

/// Removes a bucket row with its ACL rows. `None` when there is no such bucket.
pub fn s3_bucket_delete(
    pool: &DbPool,
    instance_id: &str,
    bucket: &str,
    bucket_id: &str,
    actor_user_id: Option<&str>,
    node: &str,
) -> Result<BucketRemoval> {
    let out = with_writer_tx(pool, |tx| {
        let row = tx
            .query_row(
                &format!(
                    "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
                ),
                rusqlite::params![instance_id, bucket],
                map_bucket_row,
            )
            .optional()?;
        let Some(row) = row else {
            return Ok(BucketRemoval::Unknown);
        };
        if row.bucket_id != bucket_id || row.home_node != node {
            return Ok(BucketRemoval::Another);
        }
        s3_bucket_unregister_tx(tx, &row)?;
        capture_bucket_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Delete)?;
        outbox_memory_forget_tx(tx, instance_id, &row.bucket_id)?;
        let acl = resource_permissions::delete_resource_tx(
            tx,
            S3_BUCKET_ACL_TYPE,
            &acl_resource_id(instance_id, &row.bucket_id),
        )?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.delete",
            Some(&format!("s3_bucket:{bucket}")),
            Some(&format!(
                "bucket_id={} acl_rows_removed={acl}",
                row.bucket_id
            )),
            None,
            Some(node),
        )?;
        Ok(BucketRemoval::Removed)
    })?;
    if out == BucketRemoval::Removed {
        bump_s3_generation();
    }
    Ok(out)
}

/// What [`s3_bucket_delete`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketRemoval {
    Removed,
    /// Nothing is registered under the name.
    Unknown,
    /// The name belongs to another bucket now, or the bucket to another
    /// node: that registration stays.
    Another,
}

/// What became of the registration of a bucket found on this node's volume
/// whose files an administrator removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanRegistration {
    /// It waited for a name another bucket holds, and is gone now.
    Withdrawn,
    Unknown,
    /// The bucket has its name, or another node keeps it: it stays.
    Live,
}

/// Withdraws the registration of a bucket of `node` that waits for its name,
/// with its grants, so the bucket's files may go. One that got the name
/// meanwhile stays, and so must the files (review S3-8-1 B2).
pub fn s3_bucket_withdraw(
    pool: &DbPool,
    instance_id: &str,
    bucket_id: &str,
    node: &str,
) -> Result<OrphanRegistration> {
    let out = with_writer_tx(pool, |tx| {
        let row = match registration_tx(tx, bucket_id)? {
            None => return Ok(OrphanRegistration::Unknown),
            Some((Held::Contender, row))
                if row.instance_id == instance_id && row.home_node == node =>
            {
                row
            }
            Some(_) => return Ok(OrphanRegistration::Live),
        };
        registration_remove_tx(tx, bucket_id)?;
        capture_bucket_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Delete)?;
        resource_permissions::delete_resource_tx(
            tx,
            S3_BUCKET_ACL_TYPE,
            &acl_resource_id(instance_id, bucket_id),
        )?;
        outbox_memory_forget_tx(tx, instance_id, bucket_id)?;
        Ok(OrphanRegistration::Withdrawn)
    })?;
    if out == OrphanRegistration::Withdrawn {
        bump_s3_generation();
    }
    Ok(out)
}

/// An audit entry a bucket queued in its own database and the engine now
/// hands over.
#[derive(Debug, Clone)]
pub struct OutboxAudit<'a> {
    pub instance_id: &'a str,
    pub bucket_id: &'a str,
    /// The entry's number in the bucket's database.
    pub seq: i64,
    /// Its seal; `None` = it did not check, and the details say so.
    pub seal: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub action: &'a str,
    pub resource: &'a str,
    pub details: serde_json::Value,
    pub node_id: &'a str,
}

/// Writes a queued audit entry and remembers it as the bucket's last one
/// (audit S3-6-4 N39). The seal shows that an entry was not changed; only
/// this memory, kept apart from the volume, shows that one is missing
/// (`s3.audit.outbox_gap`) or came back (`s3.audit.outbox_repeat`: an old
/// copy of the bucket's database; the entry is written again, marked). An
/// entry written here whose removal from the queue did not happen (a crash
/// in between) is not written twice.
pub fn s3_outbox_audit(pool: &DbPool, e: &OutboxAudit<'_>) -> Result<()> {
    with_writer_tx(pool, |tx| {
        let write = |action: &str, details: &serde_json::Value| {
            log_audit_tx(
                tx,
                e.user_id,
                Some(e.instance_id),
                action,
                Some(e.resource),
                Some(&details.to_string()),
                None,
                Some(e.node_id),
            )
        };
        let note = |action: &str, last: i64| {
            log_audit_tx(
                tx,
                None,
                Some(e.instance_id),
                action,
                Some(e.resource),
                Some(
                    &serde_json::json!({
                        "bucket_id": e.bucket_id,
                        "last_written": last,
                        "received": e.seq,
                    })
                    .to_string(),
                ),
                None,
                Some(e.node_id),
            )
        };
        let seal = e.seal.unwrap_or_default();
        let held: Option<(i64, String)> = tx
            .query_row(
                "SELECT last_seq, last_seal FROM s3_outbox_audits \
                 WHERE instance_id = ?1 AND bucket_id = ?2",
                rusqlite::params![e.instance_id, e.bucket_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match held {
            Some((last, held)) if last == e.seq && held == seal => return Ok(()),
            // The number of an entry without a valid seal says nothing,
            // unless it is the next one.
            Some((last, _)) if e.seal.is_none() && e.seq != last + 1 => {
                write(e.action, &e.details)?;
                return Ok(());
            }
            Some((last, _)) if e.seq <= last => {
                note("s3.audit.outbox_repeat", last)?;
                let mut details = e.details.clone();
                details["repeated"] = true.into();
                write(e.action, &details)?;
                // The counter never goes back (review S3-8-1 R-7), or the
                // next entry would look like a gap and the one after a
                // returned copy of it like news.
                return Ok(());
            }
            Some((last, _)) => {
                if e.seq > last + 1 {
                    note("s3.audit.outbox_gap", last)?;
                }
                write(e.action, &e.details)?;
            }
            None => {
                write(e.action, &e.details)?;
                if e.seal.is_none() {
                    return Ok(());
                }
            }
        }
        outbox_memory_put_tx(tx, e.instance_id, e.bucket_id, e.seq, seal)
    })
}

fn outbox_memory_put_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    bucket_id: &str,
    seq: i64,
    seal: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO s3_outbox_audits (instance_id, bucket_id, last_seq, last_seal) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(instance_id, bucket_id) DO UPDATE SET \
            last_seq = excluded.last_seq, last_seal = excluded.last_seal",
        rusqlite::params![instance_id, bucket_id, seq, seal],
    )?;
    Ok(())
}

fn outbox_memory_forget_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    bucket_id: &str,
) -> Result<()> {
    tx.execute(
        "DELETE FROM s3_outbox_audits WHERE instance_id = ?1 AND bucket_id = ?2",
        rusqlite::params![instance_id, bucket_id],
    )?;
    Ok(())
}

/// Bucket settings the engine keeps in the bucket database, mirrored here
/// for the console and the other nodes of the instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BucketSettings {
    /// `off` | `enabled` | `suspended`.
    pub versioning: String,
    pub object_lock_enabled: bool,
    pub default_retention_json: Option<String>,
    pub tags_json: Option<String>,
    pub lifecycle_json: Option<String>,
    pub cors_json: Option<String>,
    /// The bucket policy as stored (S3-6).
    pub policy_json: Option<String>,
    /// `sse-s3` (the default, also without PutBucketEncryption) | `none`
    /// (the administrator's opt-out).
    pub sse_default: String,
}

/// The registration of the bucket `node` keeps under this id, for a change of
/// it; `None` when there is none, or another node keeps the bucket. Never
/// looked up by name: while a change runs the name can go to another bucket
/// (review S3-8-1-2 B2), and an entry written here under that bucket's id
/// would be newer than the delete its own node sends.
fn kept_here_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    bucket_id: &str,
    node: &str,
) -> Result<Option<(Held, DbS3Bucket)>> {
    Ok(registration_tx(tx, bucket_id)?
        .filter(|(_, row)| row.instance_id == instance_id && row.home_node == node))
}

/// Stores a changed registration where it is kept, with the name or among
/// those waiting for it, and tells the other nodes.
fn change_put_tx(tx: &rusqlite::Transaction<'_>, held: Held, row: &DbS3Bucket) -> Result<()> {
    match held {
        Held::Name => s3_bucket_upsert_tx(tx, row)?,
        Held::Contender => contender_put_tx(tx, row)?,
    }
    capture_bucket_tx(tx, row, crate::sync::runtime::SqlWriteAction::Update)
}

/// Mirrors changed settings of a bucket `node` keeps, with audit
/// `s3.bucket.update`. `None` when it keeps no such bucket (any more).
pub fn s3_bucket_update_settings(
    pool: &DbPool,
    instance_id: &str,
    bucket_id: &str,
    settings: &BucketSettings,
    actor_user_id: Option<&str>,
    node: &str,
) -> Result<Option<DbS3Bucket>> {
    let mut policy_changed = false;
    let out = with_writer_tx(pool, |tx| {
        let Some((held, mut row)) = kept_here_tx(tx, instance_id, bucket_id, node)? else {
            return Ok(None);
        };
        policy_changed = row.policy_json != settings.policy_json;
        let mirrored = |r: &DbS3Bucket| BucketSettings {
            versioning: r.versioning.clone(),
            object_lock_enabled: r.object_lock_enabled,
            default_retention_json: r.default_retention_json.clone(),
            tags_json: r.tags_json.clone(),
            lifecycle_json: r.lifecycle_json.clone(),
            cors_json: r.cors_json.clone(),
            policy_json: r.policy_json.clone(),
            sse_default: r.sse_default.clone(),
        };
        if mirrored(&row) == *settings {
            return Ok(Some(row));
        }
        row.versioning = settings.versioning.clone();
        row.object_lock_enabled = settings.object_lock_enabled;
        row.default_retention_json = settings.default_retention_json.clone();
        row.tags_json = settings.tags_json.clone();
        row.lifecycle_json = settings.lifecycle_json.clone();
        row.cors_json = settings.cors_json.clone();
        row.policy_json = settings.policy_json.clone();
        row.sse_default = settings.sse_default.clone();
        row.generation += 1;
        row.updated_at = now_ms();
        change_put_tx(tx, held, &row)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.update",
            Some(&format!("s3_bucket:{}", row.bucket)),
            Some(
                &serde_json::json!({
                    "bucket_id": row.bucket_id,
                    "versioning": row.versioning,
                    "object_lock": row.object_lock_enabled,
                    "default_retention": row.default_retention_json,
                    "tags": row.tags_json,
                    "lifecycle": row.lifecycle_json,
                    "cors": row.cors_json,
                    "policy": row.policy_json,
                    "sse_default": row.sse_default,
                })
                .to_string(),
            ),
            None,
            Some(node),
        )?;
        Ok(Some(row))
    })?;
    if out.is_some() {
        bump_s3_generation();
    }
    if policy_changed {
        s3_access_changed();
    }
    Ok(out)
}

/// Sets the own quota of a bucket `node` keeps and the project it counts
/// toward (S3-5), with audit `s3.bucket.quota`. `None` when it keeps no such
/// bucket (any more).
#[allow(clippy::too_many_arguments)]
pub fn s3_bucket_set_quota(
    pool: &DbPool,
    instance_id: &str,
    bucket_id: &str,
    // Bytes and objects; `None` keeps both limits.
    limits: Option<(Option<u64>, Option<u64>)>,
    // `None` keeps the bucket's project, `Some(None)` clears it.
    project_id: Option<Option<&str>>,
    actor_user_id: Option<&str>,
    node: &str,
) -> Result<Option<DbS3Bucket>> {
    let to_i64 = |v: Option<u64>| v.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
    let out = with_writer_tx(pool, |tx| {
        let Some((held, mut row)) = kept_here_tx(tx, instance_id, bucket_id, node)? else {
            return Ok(None);
        };
        let (bytes, objects) = match limits {
            None => (row.quota_bytes, row.quota_objects),
            Some((bytes, objects)) => (to_i64(bytes), to_i64(objects)),
        };
        let new = (
            bytes,
            objects,
            match project_id {
                None => row.project_id.clone(),
                Some(p) => p.map(str::to_string),
            },
        );
        if (row.quota_bytes, row.quota_objects, row.project_id.clone()) == new {
            return Ok(Some(row));
        }
        (row.quota_bytes, row.quota_objects, row.project_id) = new;
        row.generation += 1;
        row.updated_at = now_ms();
        change_put_tx(tx, held, &row)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.quota",
            Some(&format!("s3_bucket:{}", row.bucket)),
            Some(
                &serde_json::json!({
                    "bucket_id": row.bucket_id,
                    "quota_bytes": row.quota_bytes,
                    "quota_objects": row.quota_objects,
                    "project_id": row.project_id,
                })
                .to_string(),
            ),
            None,
            Some(node),
        )?;
        Ok(Some(row))
    })?;
    if out.is_some() {
        bump_s3_generation();
    }
    Ok(out)
}

/// Outcome of marking a bucket as a COMPLIANCE archive (plan decision P4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveSet {
    Done(DbS3Bucket),
    NoSuchBucket,
    /// Clearing the mark while the default retention is COMPLIANCE.
    DefaultIsCompliance,
}

/// Sets or clears `compliance_archive` of a bucket `node` keeps, with audit
/// `s3.bucket.archive`. Versions already under COMPLIANCE keep it; only new
/// ones are refused.
pub fn s3_bucket_set_archive(
    pool: &DbPool,
    instance_id: &str,
    bucket_id: &str,
    archive: bool,
    actor_user_id: Option<&str>,
    node: &str,
) -> Result<ArchiveSet> {
    let out = with_writer_tx(pool, |tx| {
        let Some((held, mut row)) = kept_here_tx(tx, instance_id, bucket_id, node)? else {
            return Ok(ArchiveSet::NoSuchBucket);
        };
        if row.compliance_archive == archive {
            return Ok(ArchiveSet::Done(row));
        }
        let default_compliance = row
            .default_retention_json
            .as_deref()
            .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
            .is_some_and(|v| v.get("mode").and_then(|m| m.as_str()) == Some("COMPLIANCE"));
        if !archive && default_compliance {
            return Ok(ArchiveSet::DefaultIsCompliance);
        }
        row.compliance_archive = archive;
        row.generation += 1;
        row.updated_at = now_ms();
        change_put_tx(tx, held, &row)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.archive",
            Some(&format!("s3_bucket:{}", row.bucket)),
            Some(&format!(
                "compliance_archive={archive} bucket_id={}",
                row.bucket_id
            )),
            None,
            Some(node),
        )?;
        Ok(ArchiveSet::Done(row))
    })?;
    if matches!(out, ArchiveSet::Done(_)) {
        bump_s3_generation();
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Access keys
// ---------------------------------------------------------------------------

/// One entry of a bucket's access list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AclRow {
    /// `user` | `group` | `api_key`.
    pub subject_type: String,
    pub subject_id: String,
    /// `read` | `write` | `admin`.
    pub action: String,
    /// `allow` | `deny`.
    pub effect: String,
}

fn acl_rows(
    conn: &rusqlite::Connection,
    instance_id: &str,
    bucket_id: &str,
) -> Result<BTreeSet<AclRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT subject_type, subject_id, action, access_level FROM resource_permissions \
         WHERE resource_type = ?1 AND resource_id = ?2",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![S3_BUCKET_ACL_TYPE, acl_resource_id(instance_id, bucket_id)],
        |r| {
            Ok(AclRow {
                subject_type: r.get(0)?,
                subject_id: r.get(1)?,
                action: r.get(2)?,
                effect: r.get(3)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The access list of a bucket.
pub fn s3_acl_rows(pool: &DbPool, instance_id: &str, bucket_id: &str) -> Result<BTreeSet<AclRow>> {
    acl_rows(&*acquire_read(pool)?, instance_id, bucket_id)
}

/// Puts one entry into a bucket's access list, with its audit entry.
fn acl_put_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    bucket: &str,
    bucket_id: &str,
    row: &AclRow,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<()> {
    resource_permissions::set_with_action_tx(
        tx,
        S3_BUCKET_ACL_TYPE,
        &acl_resource_id(instance_id, bucket_id),
        &row.subject_type,
        &row.subject_id,
        &row.action,
        &row.effect,
    )?;
    log_audit_tx(
        tx,
        actor_user_id,
        Some(instance_id),
        "s3.acl.set",
        Some(&format!("s3_bucket:{bucket}")),
        Some(&format!(
            "{}:{} {} {}",
            row.subject_type, row.subject_id, row.action, row.effect
        )),
        None,
        node_id,
    )?;
    Ok(())
}

/// Turns the access list somebody read (`before`) into `after`. `false`, and
/// nothing written, when it is not `before` any more or the bucket is gone.
pub fn s3_acl_replace(
    pool: &DbPool,
    instance_id: &str,
    bucket: &DbS3Bucket,
    before: &BTreeSet<AclRow>,
    after: &BTreeSet<AclRow>,
    actor_user_id: &str,
    node_id: &str,
) -> Result<bool> {
    let written = with_writer_tx(pool, |tx| {
        if !bucket_registered_tx(tx, instance_id, &bucket.bucket, &bucket.bucket_id)?
            || acl_rows(tx, instance_id, &bucket.bucket_id)? != *before
        {
            return Ok(false);
        }
        let entry = |r: &AclRow| {
            (
                r.subject_type.clone(),
                r.subject_id.clone(),
                r.action.clone(),
            )
        };
        let stays: BTreeSet<_> = after.iter().map(entry).collect();
        for r in before.iter().filter(|r| !stays.contains(&entry(r))) {
            resource_permissions::clear_with_action_tx(
                tx,
                S3_BUCKET_ACL_TYPE,
                &acl_resource_id(instance_id, &bucket.bucket_id),
                &r.subject_type,
                &r.subject_id,
                &r.action,
            )?;
            log_audit_tx(
                tx,
                Some(actor_user_id),
                Some(instance_id),
                "s3.acl.clear",
                Some(&format!("s3_bucket:{}", bucket.bucket)),
                Some(&format!("{}:{} {}", r.subject_type, r.subject_id, r.action)),
                None,
                Some(node_id),
            )?;
        }
        for r in after.difference(before) {
            acl_put_tx(
                tx,
                instance_id,
                &bucket.bucket,
                &bucket.bucket_id,
                r,
                Some(actor_user_id),
                Some(node_id),
            )?;
        }
        Ok(true)
    })?;
    if written {
        bump_s3_generation();
        s3_access_changed();
    }
    Ok(written)
}

/// The name still stands for the bucket with this id.
fn bucket_registered_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    bucket: &str,
    bucket_id: &str,
) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM s3_buckets \
         WHERE instance_id = ?1 AND bucket = ?2 AND bucket_id = ?3)",
        rusqlite::params![instance_id, bucket, bucket_id],
        |r| r.get(0),
    )?)
}

pub fn s3_key_list(pool: &DbPool, instance_id: &str) -> Result<Vec<DbS3AccessKey>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {KEY_COLUMNS} FROM s3_access_keys WHERE instance_id = ?1 ORDER BY created_at, access_key_id"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], map_key_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The keys of one kind a person has in the instance, oldest first.
pub fn s3_keys_of_user(
    pool: &DbPool,
    instance_id: &str,
    kind: &str,
    user_id: &str,
) -> Result<Vec<DbS3AccessKey>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {KEY_COLUMNS} FROM s3_access_keys \
         WHERE instance_id = ?1 AND kind = ?2 AND user_id = ?3 \
         ORDER BY created_at, access_key_id"
    ))?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id, kind, user_id], map_key_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn s3_key_get(pool: &DbPool, access_key_id: &str) -> Result<Option<DbS3AccessKey>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {KEY_COLUMNS} FROM s3_access_keys WHERE access_key_id = ?1"
    ))?;
    Ok(stmt
        .query_row(rusqlite::params![access_key_id], map_key_row)
        .optional()?)
}

/// Stores a new key with its sealed secret. For a new service identity
/// (`row.kind == "service"` and `new_api_key` given) the dedicated no-token
/// API key is created in the same transaction and `row.api_key_uid` set.
#[allow(clippy::too_many_arguments)]
pub fn s3_key_insert(
    pool: &DbPool,
    mut row: DbS3AccessKey,
    encrypted_secret: &str,
    new_api_key: Option<&str>,
    audit_action: &str,
    audit_details: &str,
    rights: &[KeyRight],
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<DbS3AccessKey> {
    let row = with_writer_tx(pool, |tx| {
        if let Some(key_name) = new_api_key {
            let key_uid = uuid::Uuid::new_v4().to_string();
            let placeholder = format!(
                "{}{}",
                bus_bridges::NO_TOKEN_VERIFIER_PREFIX,
                uuid::Uuid::new_v4().simple()
            );
            tx.execute(
                "INSERT INTO api_keys (uid, key_verifier, key_prefix, name, key_type, subject_id, rate_limit_rps) \
                 VALUES (?1, ?2, ?3, ?4, 'general', NULL, 60)",
                rusqlite::params![key_uid, placeholder, S3_API_KEY_PREFIX, key_name],
            )?;
            record_core_capture_tx(
                tx,
                crate::sync::core_registry::CoreSyncResourceKind::ApiKey,
                key_uid.clone(),
                crate::sync::runtime::SqlWriteAction::Insert,
                api_key_changed_fields(
                    &placeholder,
                    S3_API_KEY_PREFIX,
                    key_name,
                    "general",
                    None,
                    60,
                    true,
                ),
                None,
            )?;
            log_audit_tx(
                tx,
                actor_user_id,
                None,
                "apikey.create",
                Some(&format!("apikey:{key_uid}")),
                Some(&format!("{key_name} (general, s3 service key, no token)")),
                None,
                node_id,
            )?;
            row.api_key_uid = Some(key_uid);
        }
        new_key_tx(tx, &row, encrypted_secret)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(&row.instance_id),
            audit_action,
            Some(&format!("s3_key:{}", row.access_key_id)),
            Some(audit_details),
            None,
            node_id,
        )?;
        for right in rights {
            let Some(uid) = &row.api_key_uid else {
                anyhow::bail!("only a service key has rights of its own");
            };
            if !bucket_registered_tx(tx, &row.instance_id, &right.bucket, &right.bucket_id)? {
                return Err(BucketGone(right.bucket.clone()).into());
            }
            for action in &right.actions {
                let entry = AclRow {
                    subject_type: "api_key".into(),
                    subject_id: uid.clone(),
                    action: action.clone(),
                    effect: "allow".into(),
                };
                acl_put_tx(
                    tx,
                    &row.instance_id,
                    &right.bucket,
                    &right.bucket_id,
                    &entry,
                    actor_user_id,
                    node_id,
                )?;
            }
        }
        Ok(row)
    })?;
    bump_s3_generation();
    Ok(row)
}

/// What a new service key may do in one bucket.
pub struct KeyRight {
    pub bucket: String,
    pub bucket_id: String,
    pub actions: Vec<String>,
}

/// A bucket somebody deleted while rights in it were being given.
#[derive(Debug, thiserror::Error)]
#[error("the bucket {0} is gone")]
pub struct BucketGone(pub String);

fn new_key_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbS3AccessKey,
    encrypted_secret: &str,
) -> Result<()> {
    s3_key_upsert_tx(tx, row)?;
    tx.execute(
        "INSERT INTO s3_access_key_secrets (access_key_id, instance_id, org_id, encrypted_secret, set_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![
            row.access_key_id,
            row.instance_id,
            row.org_id,
            encrypted_secret,
            now_ms()
        ],
    )?;
    capture_key_tx(tx, row, crate::sync::runtime::SqlWriteAction::Insert)
}

/// What became of a change of a key. The row is read in the transaction that
/// changes it: the one its caller looked at may be gone or different by then.
#[derive(Debug)]
pub enum KeyChange {
    Done(DbS3AccessKey),
    /// No such key (any more).
    Unknown,
    /// The key is switched off, or was while the caller thought it was on.
    Inactive,
    /// The key ends at another time than the caller read: somebody else is
    /// replacing it.
    Changed,
}

/// Switches a key on or off. `was_active` is the status the caller judged the
/// request by: a request that keeps a key on does not switch on one that was
/// switched off since.
pub fn s3_key_set_status(
    pool: &DbPool,
    access_key_id: &str,
    active: bool,
    was_active: bool,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<KeyChange> {
    let out = with_writer_tx(pool, |tx| {
        let Some(mut row) = key_tx(tx, access_key_id)? else {
            return Ok(KeyChange::Unknown);
        };
        if active && row.status == "active" {
            // Nothing to say: a new entry could outrank a disable on its way
            // here from another node.
            return Ok(KeyChange::Done(row));
        }
        if active && was_active {
            return Ok(KeyChange::Inactive);
        }
        row.status = if active { "active" } else { "inactive" }.to_string();
        row.status_version = status_stamp(&row.status_version);
        row.updated_at = now_ms();
        s3_key_upsert_tx(tx, &row)?;
        capture_key_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Update)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(&row.instance_id),
            if active {
                "s3.key.enable"
            } else {
                "s3.key.disable"
            },
            Some(&format!("s3_key:{access_key_id}")),
            Some(&format!("kind={} subject={}", row.kind, row.subject())),
            None,
            node_id,
        )?;
        Ok(KeyChange::Done(row))
    })?;
    bump_s3_generation();
    Ok(out)
}

/// Stores `new`, the successor of the key `old`, and ends the old key at `end`
/// unless it ends before: both or neither. `Done` carries the old key as it is
/// now. The end of the new key was decided by the end of the old one, so a key
/// that ends at another time by now is not replaced.
#[allow(clippy::too_many_arguments)]
pub fn s3_key_rotate(
    pool: &DbPool,
    old: &DbS3AccessKey,
    new: &DbS3AccessKey,
    encrypted_secret: &str,
    end: i64,
    overlap_secs: u32,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<KeyChange> {
    let seen_end = old.expires_at;
    let old_id = old.access_key_id.as_str();
    let out = with_writer_tx(pool, |tx| {
        let Some(mut old) = key_tx(tx, old_id)? else {
            return Ok(KeyChange::Unknown);
        };
        // A new key for an identity someone switched off would undo that.
        if old.status != "active" {
            return Ok(KeyChange::Inactive);
        }
        if old.expires_at != seen_end {
            return Ok(KeyChange::Changed);
        }
        let audit = |key: &str, action: &str, details: String| {
            log_audit_tx(
                tx,
                actor_user_id,
                Some(&new.instance_id),
                action,
                Some(&format!("s3_key:{key}")),
                Some(&details),
                None,
                node_id,
            )
        };
        new_key_tx(tx, new, encrypted_secret)?;
        audit(
            &new.access_key_id,
            "s3.key.rotate",
            format!(
                "rotated_from={old_id} overlap_secs={overlap_secs} expires_at_ms={}",
                new.expires_at.map_or("-".to_string(), |e| e.to_string())
            ),
        )?;
        let old_end = old.expires_at.map_or(end, |e| e.min(end));
        old.expires_at = Some(old_end);
        old.updated_at = now_ms();
        s3_key_upsert_tx(tx, &old)?;
        capture_key_tx(tx, &old, crate::sync::runtime::SqlWriteAction::Update)?;
        audit(
            old_id,
            "s3.key.rotate_out",
            format!("rotated_to={} expires_at_ms={old_end}", new.access_key_id),
        )?;
        Ok(KeyChange::Done(old))
    })?;
    bump_s3_generation();
    Ok(out)
}

fn delete_key_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbS3AccessKey,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
    policies_out: &mut Vec<DbBusFieldPolicy>,
) -> Result<()> {
    s3_key_remove_tx(tx, row)?;
    capture_key_tx(tx, row, crate::sync::runtime::SqlWriteAction::Delete)?;
    let mut api_key_removed = false;
    if let Some(uid) = row.api_key_uid.as_deref().filter(|_| row.kind == "service") {
        let still_used: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM s3_access_keys WHERE api_key_uid = ?1)",
            rusqlite::params![uid],
            |r| r.get(0),
        )?;
        // Only the dedicated no-token key goes, never a real one.
        if !still_used && bus_bridges::key_is_bridge_key_tx(tx, uid)? {
            let (_, rights, policies) = delete_api_key_in_tx(tx, uid)?;
            log_audit_tx(
                tx,
                actor_user_id,
                None,
                "apikey.delete",
                Some(&format!("apikey:{uid}")),
                Some(
                    &serde_json::json!({
                        "rights_removed": bus_bridges::describe_rights(&rights),
                        "policies_removed": policies.len(),
                    })
                    .to_string(),
                ),
                None,
                node_id,
            )?;
            policies_out.extend(policies);
            api_key_removed = true;
        }
    }
    log_audit_tx(
        tx,
        actor_user_id,
        Some(&row.instance_id),
        "s3.key.delete",
        Some(&format!("s3_key:{}", row.access_key_id)),
        Some(&format!(
            "kind={} subject={} api_key_removed={api_key_removed}",
            row.kind,
            row.subject()
        )),
        None,
        node_id,
    )?;
    Ok(())
}

/// Deletes a key and its secret; a service identity's API key (and its ACL
/// rows) goes with the last key that uses it. `None` when there is no such key.
pub fn s3_key_delete(
    pool: &DbPool,
    access_key_id: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Option<DbS3AccessKey>> {
    let mut policies = Vec::new();
    let out = with_writer_tx(pool, |tx| {
        let Some(row) = key_tx(tx, access_key_id)? else {
            return Ok(None);
        };
        delete_key_tx(tx, &row, actor_user_id, node_id, &mut policies)?;
        Ok(Some(row))
    })?;
    if out.is_some() {
        bump_s3_generation();
        crate::services::bus_authorizer::bump_acl_generation();
        publish_field_policy_tombstones(pool, &policies);
    }
    Ok(out)
}

/// Records a key's last use on this node only (no capture, no audit).
pub fn s3_key_touch(pool: &DbPool, access_key_id: &str, at_ms: i64) -> Result<()> {
    let conn = acquire(pool)?;
    conn.execute(
        "UPDATE s3_access_keys SET last_used_at = ?2 WHERE access_key_id = ?1 \
         AND (last_used_at IS NULL OR last_used_at < ?2)",
        rusqlite::params![access_key_id, at_ms],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Secrets (local; distributed over SharedSecretsSync)
// ---------------------------------------------------------------------------

fn map_secret_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DbS3KeySecret> {
    Ok(DbS3KeySecret {
        access_key_id: r.get(0)?,
        instance_id: r.get(1)?,
        org_id: r.get(2)?,
        encrypted_secret: r.get(3)?,
        set_at_ms: r.get(4)?,
    })
}

pub fn s3_secret_get(pool: &DbPool, access_key_id: &str) -> Result<Option<DbS3KeySecret>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT access_key_id, instance_id, org_id, encrypted_secret, set_at_ms \
         FROM s3_access_key_secrets WHERE access_key_id = ?1",
    )?;
    Ok(stmt
        .query_row(rusqlite::params![access_key_id], map_secret_row)
        .optional()?)
}

pub fn s3_secret_list_all(pool: &DbPool) -> Result<Vec<DbS3KeySecret>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT access_key_id, instance_id, org_id, encrypted_secret, set_at_ms \
         FROM s3_access_key_secrets ORDER BY access_key_id",
    )?;
    let rows = stmt
        .query_map([], map_secret_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Stores a secret received from a peer when this node holds the key row of
/// the same instance and organization, or has not heard of the key yet, and
/// has no secret for it (a key's secret never changes; rotation makes a new
/// key). The secret of a deleted key stays away. `false` = not adopted.
pub fn s3_secret_adopt(pool: &DbPool, secret: &DbS3KeySecret) -> Result<bool> {
    let adopted = with_writer_tx(pool, |tx| {
        if key_deleted_tx(tx, &secret.access_key_id)? {
            return Ok(false);
        }
        let key_here: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM s3_access_keys \
             WHERE access_key_id = ?1 AND instance_id = ?2 AND org_id = ?3)",
            rusqlite::params![secret.access_key_id, secret.instance_id, secret.org_id],
            |r| r.get(0),
        )?;
        // A key's secret may overtake its row, which comes through the ledger:
        // it is kept for it. A key the ledger has spoken of and that is not
        // here was deleted before deleted keys left a mark.
        let spoken_of: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM core_resource_versions \
             WHERE resource_type = 'core.s3_access_key' AND resource_id = ?1)",
            rusqlite::params![key_resource_id(&secret.instance_id, &secret.access_key_id)],
            |r| r.get(0),
        )?;
        if !key_here && spoken_of {
            return Ok(false);
        }
        let n = tx.execute(
            "INSERT INTO s3_access_key_secrets (access_key_id, instance_id, org_id, encrypted_secret, set_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(access_key_id) DO NOTHING",
            rusqlite::params![
                secret.access_key_id,
                secret.instance_id,
                secret.org_id,
                secret.encrypted_secret,
                secret.set_at_ms
            ],
        )?;
        Ok(n > 0)
    })?;
    if adopted {
        bump_s3_generation();
    }
    Ok(adopted)
}

// ---------------------------------------------------------------------------
// Instance keys: KEKs and the STS key (local; distributed over
// SharedSecretsSync, migration v225)
// ---------------------------------------------------------------------------

/// One row of `s3_instance_keys`: the key sealed with this node's settings
/// cipher, bound to [`instance_key_context`].
#[derive(Clone)]
pub struct DbS3InstanceKey {
    pub instance_id: String,
    /// `kek` | `sts` | `token`.
    pub kind: String,
    pub key_id: String,
    pub encrypted_key: String,
    pub created_at: i64,
    pub retired_at: Option<i64>,
}

impl std::fmt::Debug for DbS3InstanceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbS3InstanceKey")
            .field("instance_id", &self.instance_id)
            .field("kind", &self.kind)
            .field("key_id", &self.key_id)
            .field("created_at", &self.created_at)
            .field("retired_at", &self.retired_at)
            .finish_non_exhaustive()
    }
}

/// `encrypt_bound` context of an instance key: a sealed key cannot be
/// replanted under another instance, kind or id.
pub fn instance_key_context(instance_id: &str, kind: &str, key_id: &str) -> Vec<u8> {
    format!("s3-instance-key|{instance_id}|{kind}|{key_id}").into_bytes()
}

fn map_instance_key_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DbS3InstanceKey> {
    Ok(DbS3InstanceKey {
        instance_id: r.get(0)?,
        kind: r.get(1)?,
        key_id: r.get(2)?,
        encrypted_key: r.get(3)?,
        created_at: r.get(4)?,
        retired_at: r.get(5)?,
    })
}

/// The keys of one instance (`Some`) or of all (`None`), oldest first.
pub fn s3_instance_key_list(
    pool: &DbPool,
    instance_id: Option<&str>,
) -> Result<Vec<DbS3InstanceKey>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT instance_id, kind, key_id, encrypted_key, created_at, retired_at \
         FROM s3_instance_keys WHERE ?1 IS NULL OR instance_id = ?1 \
         ORDER BY instance_id, kind, created_at, key_id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], map_instance_key_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The keys of one instance, read in the caller's transaction.
pub fn s3_instance_key_list_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
) -> Result<Vec<DbS3InstanceKey>> {
    let mut stmt = tx.prepare_cached(
        "SELECT instance_id, kind, key_id, encrypted_key, created_at, retired_at \
         FROM s3_instance_keys WHERE instance_id = ?1 ORDER BY kind, created_at, key_id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], map_instance_key_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Stores a new key, or for a key already held takes over its retirement
/// (a rotation on another node); a key is never un-retired nor replaced.
/// `false` = nothing changed.
pub fn s3_instance_key_adopt(pool: &DbPool, key: &DbS3InstanceKey) -> Result<bool> {
    let changed = with_writer_tx(pool, |tx| s3_instance_key_adopt_tx(tx, key))?;
    if changed {
        bump_s3_generation();
    }
    Ok(changed)
}

/// [`s3_instance_key_adopt`] in the caller's transaction (the caller bumps
/// the generation after the commit).
pub fn s3_instance_key_adopt_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &DbS3InstanceKey,
) -> Result<bool> {
    let n = tx.execute(
        "INSERT INTO s3_instance_keys (instance_id, kind, key_id, encrypted_key, created_at, retired_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(instance_id, kind, key_id) DO NOTHING",
        rusqlite::params![
            key.instance_id,
            key.kind,
            key.key_id,
            key.encrypted_key,
            key.created_at,
            key.retired_at
        ],
    )?;
    if n > 0 {
        return Ok(true);
    }
    let Some(at) = key.retired_at else {
        return Ok(false);
    };
    let n = tx.execute(
        "UPDATE s3_instance_keys SET retired_at = ?4 \
         WHERE instance_id = ?1 AND kind = ?2 AND key_id = ?3 AND retired_at IS NULL",
        rusqlite::params![key.instance_id, key.kind, key.key_id, at],
    )?;
    Ok(n > 0)
}

/// Replaces the sealed key of a row held here (a copy that does not open
/// on this node, replaced by the same key from a peer or a key bundle).
/// Created and retired times stay as held. Returns whether a row changed.
pub fn s3_instance_key_replace_sealed(pool: &DbPool, key: &DbS3InstanceKey) -> Result<bool> {
    let changed = with_writer_tx(pool, |tx| s3_instance_key_replace_sealed_tx(tx, key, None))?;
    if changed {
        bump_s3_generation();
    }
    Ok(changed)
}

/// [`s3_instance_key_replace_sealed`] only while the row still holds
/// `previous`: a copy repaired since it was read stays (review S3-6-3 W10).
pub fn s3_instance_key_replace_sealed_if(
    pool: &DbPool,
    key: &DbS3InstanceKey,
    previous: &str,
) -> Result<bool> {
    let changed = with_writer_tx(pool, |tx| {
        s3_instance_key_replace_sealed_tx(tx, key, Some(previous))
    })?;
    if changed {
        bump_s3_generation();
    }
    Ok(changed)
}

/// [`s3_instance_key_replace_sealed`] in the caller's transaction. With
/// `only_if_sealed_is`, the row changes only while it still holds that
/// sealed value, so a copy repaired in the meantime (by mesh sync or
/// another import) is never overwritten (audit S3-6-2 W6).
pub fn s3_instance_key_replace_sealed_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &DbS3InstanceKey,
    only_if_sealed_is: Option<&str>,
) -> Result<bool> {
    Ok(tx.execute(
        "UPDATE s3_instance_keys SET encrypted_key = ?4 \
         WHERE instance_id = ?1 AND kind = ?2 AND key_id = ?3 \
           AND (?5 IS NULL OR encrypted_key = ?5)",
        rusqlite::params![
            key.instance_id,
            key.kind,
            key.key_id,
            key.encrypted_key,
            only_if_sealed_is
        ],
    )? > 0)
}

/// Makes `new` the current key of its kind in the caller's transaction:
/// stores it and retires every other key of that kind still in use.
/// Returns the ids retired. The caller bumps the generation after the
/// commit.
pub fn s3_instance_key_rotate_tx(
    tx: &rusqlite::Transaction<'_>,
    new: &DbS3InstanceKey,
) -> Result<Vec<String>> {
    let ids = {
        let mut stmt = tx.prepare(
            "SELECT key_id FROM s3_instance_keys \
             WHERE instance_id = ?1 AND kind = ?2 AND retired_at IS NULL ORDER BY key_id",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![new.instance_id, new.kind], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    tx.execute(
        "UPDATE s3_instance_keys SET retired_at = ?3 \
         WHERE instance_id = ?1 AND kind = ?2 AND retired_at IS NULL",
        rusqlite::params![new.instance_id, new.kind, new.created_at],
    )?;
    tx.execute(
        "INSERT INTO s3_instance_keys (instance_id, kind, key_id, encrypted_key, created_at, retired_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
        rusqlite::params![
            new.instance_id,
            new.kind,
            new.key_id,
            new.encrypted_key,
            new.created_at
        ],
    )?;
    Ok(ids)
}

/// Removes the registrations of one instance: access keys (with their
/// service API keys and ACL rows), secrets, buckets and bucket ACL rows.
/// Returns (buckets, keys). The instance keys stay (owner decision P13):
/// the volume may still hold data only they decrypt, so they become keys of
/// a removed instance of `org_id` until an administrator exports and purges
/// them ([`s3_removed_instance_purge`]).
pub fn s3_instance_purge(
    pool: &DbPool,
    instance_id: &str,
    org_id: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<(usize, usize)> {
    let mut policies = Vec::new();
    let out = with_writer_tx(pool, |tx| {
        let keys = {
            let mut stmt = tx.prepare(&format!(
                "SELECT {KEY_COLUMNS} FROM s3_access_keys WHERE instance_id = ?1"
            ))?;
            let rows = stmt
                .query_map(rusqlite::params![instance_id], map_key_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        for key in &keys {
            delete_key_tx(tx, key, actor_user_id, node_id, &mut policies)?;
        }
        let buckets = {
            let mut stmt = tx.prepare(&format!(
                "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1"
            ))?;
            let rows = stmt
                .query_map(rusqlite::params![instance_id], map_bucket_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let buckets: Vec<DbS3Bucket> = buckets
            .into_iter()
            .chain(contenders_tx(tx, Some(instance_id), None)?)
            .collect();
        for b in &buckets {
            registration_remove_tx(tx, &b.bucket_id)?;
            // A bucket of another node is not this one's to delete from the
            // registry; the others drop it with the instance
            // ([`s3_instance_forget_tx`]).
            if node_id == Some(b.home_node.as_str()) {
                capture_bucket_tx(tx, b, crate::sync::runtime::SqlWriteAction::Delete)?;
            }
            resource_permissions::delete_resource_tx(
                tx,
                S3_BUCKET_ACL_TYPE,
                &acl_resource_id(instance_id, &b.bucket_id),
            )?;
        }
        tx.execute(
            "DELETE FROM s3_outbox_audits WHERE instance_id = ?1",
            rusqlite::params![instance_id],
        )?;
        // Secrets of keys whose rows were already gone.
        tx.execute(
            "DELETE FROM s3_access_key_secrets WHERE instance_id = ?1",
            rusqlite::params![instance_id],
        )?;
        // The organization the instance was installed in (owner decisions
        // P16, P17), read before its settings rows go; a removal the sync
        // ledger applied first recorded it already.
        tx.execute(
            "INSERT INTO s3_removed_instances (instance_id, org_id, removed_at, org_trusted) \
             SELECT ?1, COALESCE((SELECT value FROM addon_config \
                                  WHERE addon_id = ?1 AND key = ?4), ?2), ?3, 1 \
             WHERE EXISTS (SELECT 1 FROM s3_instance_keys WHERE instance_id = ?1) \
             ON CONFLICT(instance_id) DO NOTHING",
            rusqlite::params![instance_id, org_id, now_ms(), S3_ORG_KEY],
        )?;
        Ok((buckets.len(), keys.len()))
    })?;
    bump_s3_generation();
    crate::services::bus_authorizer::bump_acl_generation();
    publish_field_policy_tombstones(pool, &policies);
    Ok(out)
}

/// Keys of a removed instance (owner decision P13): instance keys held on
/// this node whose instance is no longer installed.
#[derive(Debug, Clone)]
pub struct DbS3RemovedInstance {
    pub instance_id: String,
    /// The organization the instance belonged to; `None` for keys whose
    /// removal this node never ran (they came from elsewhere).
    pub org_id: Option<String>,
    /// The organization is the one the instance was installed in (owner
    /// decision P17); `false` for removals recorded before it was, which
    /// took it from whoever sent the removal (audit S3-6-3 N27).
    pub org_trusted: bool,
    pub removed_at: Option<i64>,
    pub keys: Vec<DbS3InstanceKey>,
    /// A peer asked for these keys to be deleted.
    pub pending_purge: Option<DbS3PendingPurge>,
}

/// How long the keys of a removed instance stay after a peer reported that
/// an administrator purged them (audit S3-6-4 N36): time to notice and stop
/// a purge nobody here wanted.
pub const KEY_PURGE_GRACE_MS: i64 = 7 * 24 * 3600 * 1000;

/// A purge of the keys of a removed instance a peer asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbS3PendingPurge {
    pub from_node: String,
    pub requested_at: i64,
    pub delete_after: i64,
    /// An administrator stopped it; the same request does not start it
    /// again.
    pub stopped_at: Option<i64>,
    pub stopped_by: Option<String>,
}

fn pending_purge(
    conn: &rusqlite::Connection,
    instance_id: &str,
) -> Result<Option<DbS3PendingPurge>> {
    Ok(conn
        .query_row(
            "SELECT from_node, requested_at, delete_after, stopped_at, stopped_by \
             FROM s3_pending_key_purges WHERE instance_id = ?1",
            rusqlite::params![instance_id],
            |r| {
                Ok(DbS3PendingPurge {
                    from_node: r.get(0)?,
                    requested_at: r.get(1)?,
                    delete_after: r.get(2)?,
                    stopped_at: r.get(3)?,
                    stopped_by: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Who may see, export and purge the keys of a removed instance (owner
/// decision P17): an administrator of the organization the instance was
/// installed in, for removals recorded with it; a platform administrator
/// for the others, whose organization is not known reliably.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovedScope<'a> {
    /// The organization the caller administers, if any.
    pub org_admin_of: Option<&'a str>,
    /// The caller holds the platform's account role `admin`.
    pub platform_admin: bool,
}

impl RemovedScope<'_> {
    pub fn admits(&self, org_id: Option<&str>, org_trusted: bool) -> bool {
        if org_trusted {
            org_id.is_some() && self.org_admin_of == org_id
        } else {
            self.platform_admin
        }
    }
}

/// The removed instances whose keys this node still holds, by instance.
pub fn s3_removed_instance_list(pool: &DbPool) -> Result<Vec<DbS3RemovedInstance>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT k.instance_id, k.kind, k.key_id, k.encrypted_key, k.created_at, k.retired_at, \
                r.org_id, r.removed_at, COALESCE(r.org_trusted, 0) \
         FROM s3_instance_keys k LEFT JOIN s3_removed_instances r ON r.instance_id = k.instance_id \
         WHERE NOT EXISTS (SELECT 1 FROM addons a WHERE a.package_id = ?1 AND a.addon_id = k.instance_id) \
         ORDER BY k.instance_id, k.kind, k.created_at, k.key_id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![S3_PACKAGE_ID], |r| {
            Ok((
                map_instance_key_row(r)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, bool>(8)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out: Vec<DbS3RemovedInstance> = Vec::new();
    for (key, org_id, removed_at, org_trusted) in rows {
        match out.last_mut() {
            Some(last) if last.instance_id == key.instance_id => last.keys.push(key),
            _ => out.push(DbS3RemovedInstance {
                pending_purge: pending_purge(&conn, &key.instance_id)?,
                instance_id: key.instance_id.clone(),
                org_id,
                org_trusted,
                removed_at,
                keys: vec![key],
            }),
        }
    }
    Ok(out)
}

/// The removed instances whose keys were purged here or by a peer, in id
/// order after `after` (`""` = from the start), at most `limit`: sent to
/// every peer, which purges its copies too (audit S3-6-3 N29), a page per
/// frame (review S3-6-4).
pub fn s3_removed_instance_purges_page(
    pool: &DbPool,
    after: &str,
    limit: usize,
) -> Result<Vec<String>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT instance_id FROM s3_removed_instance_purges WHERE instance_id > ?1 \
         ORDER BY instance_id LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(
            rusqlite::params![after, i64::try_from(limit).unwrap_or(i64::MAX)],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn installed_tx(tx: &rusqlite::Connection, instance_id: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2)",
        rusqlite::params![S3_PACKAGE_ID, instance_id],
        |r| r.get(0),
    )?)
}

/// Takes a purge of a removed instance's keys a peer reported (audit S3-6-3
/// N29). It deletes nothing at once (audit S3-6-4 N36): an administrator's
/// mistake would otherwise make the data of every copy unreadable. The
/// request is audited with the node's name, and the keys go after the grace
/// period ([`s3_key_purges_due`]) unless an administrator stops it. `false` =
/// nothing to do: the instance is installed, or neither its keys nor its
/// removal are known here, or the request is known already.
pub fn s3_key_purge_from_peer(
    pool: &DbPool,
    instance_id: &str,
    sender_node_id: &str,
    node_id: &str,
    now_ms: i64,
) -> Result<bool> {
    with_writer_tx(pool, |tx| {
        if installed_tx(tx, instance_id)? {
            return Ok(false);
        }
        let ids = removed_key_ids_tx(tx, instance_id)?;
        let recorded: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM s3_removed_instances WHERE instance_id = ?1)",
            rusqlite::params![instance_id],
            |r| r.get(0),
        )?;
        if ids.is_empty() && !recorded || pending_purge(tx, instance_id)?.is_some() {
            return Ok(false);
        }
        let delete_after = now_ms + KEY_PURGE_GRACE_MS;
        tx.execute(
            "INSERT INTO s3_pending_key_purges (instance_id, from_node, requested_at, delete_after) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![instance_id, sender_node_id, now_ms, delete_after],
        )?;
        log_audit_tx(
            tx,
            None,
            Some(instance_id),
            "s3.removed_instance.purge_requested",
            Some(&format!("s3_instance:{instance_id}")),
            Some(
                &serde_json::json!({
                    "keys": ids,
                    "from_node": sender_node_id,
                    "delete_after": delete_after,
                })
                .to_string(),
            ),
            None,
            Some(node_id),
        )?;
        Ok(true)
    })
}

/// Carries out the peers' purges whose grace period is over. Returns the
/// instances whose keys were deleted.
pub fn s3_key_purges_due(pool: &DbPool, node_id: &str, now_ms: i64) -> Result<Vec<String>> {
    let due: Vec<String> = {
        let conn = acquire_read(pool)?;
        let mut stmt = conn.prepare_cached(
            "SELECT instance_id FROM s3_pending_key_purges \
             WHERE stopped_at IS NULL AND delete_after <= ?1 ORDER BY instance_id",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![now_ms], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let mut done = Vec::new();
    for instance_id in due {
        let deleted = with_writer_tx(pool, |tx| {
            let Some(p) = pending_purge(tx, &instance_id)?
                .filter(|p| p.stopped_at.is_none() && p.delete_after <= now_ms)
            else {
                return Ok(false);
            };
            if installed_tx(tx, &instance_id)? {
                // Installed again meanwhile: its keys are in use.
                tx.execute(
                    "DELETE FROM s3_pending_key_purges WHERE instance_id = ?1",
                    rusqlite::params![instance_id],
                )?;
                return Ok(false);
            }
            let ids = removed_key_ids_tx(tx, &instance_id)?;
            delete_removed_instance_tx(tx, &instance_id, &format!("peer:{}", p.from_node))?;
            log_audit_tx(
                tx,
                None,
                Some(&instance_id),
                "s3.removed_instance.keys_purge",
                Some(&format!("s3_instance:{instance_id}")),
                Some(
                    &serde_json::json!({
                        "keys": ids,
                        "from_node": p.from_node,
                        "requested_at": p.requested_at,
                    })
                    .to_string(),
                ),
                None,
                Some(node_id),
            )?;
            Ok(true)
        })?;
        if deleted {
            done.push(instance_id);
        }
    }
    if !done.is_empty() {
        bump_s3_generation();
    }
    Ok(done)
}

/// Stops a purge a peer asked for: the keys stay here until an
/// administrator purges them on this node. `false` when there is none to
/// stop, or `scope` may not act on the keys.
pub fn s3_key_purge_stop(
    pool: &DbPool,
    instance_id: &str,
    scope: RemovedScope<'_>,
    actor_user_id: &str,
    node_id: &str,
) -> Result<bool> {
    with_writer_tx(pool, |tx| {
        let (org_id, org_trusted) = removed_org_tx(tx, instance_id)?;
        if !scope.admits(org_id.as_deref(), org_trusted) {
            return Ok(false);
        }
        let stopped = tx.execute(
            "UPDATE s3_pending_key_purges SET stopped_at = ?2, stopped_by = ?3 \
             WHERE instance_id = ?1 AND stopped_at IS NULL",
            rusqlite::params![instance_id, now_ms(), actor_user_id],
        )? > 0;
        if stopped {
            log_audit_tx(
                tx,
                Some(actor_user_id),
                Some(instance_id),
                "s3.removed_instance.purge_stopped",
                Some(&format!("s3_instance:{instance_id}")),
                None,
                None,
                Some(node_id),
            )?;
        }
        Ok(stopped)
    })
}

/// The organization recorded for a removed instance, and whether the record
/// vouches for it.
fn removed_org_tx(tx: &rusqlite::Connection, instance_id: &str) -> Result<(Option<String>, bool)> {
    Ok(tx
        .query_row(
            "SELECT org_id, org_trusted FROM s3_removed_instances WHERE instance_id = ?1",
            rusqlite::params![instance_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, false)))
}

fn removed_key_ids_tx(tx: &rusqlite::Transaction<'_>, instance_id: &str) -> Result<Vec<String>> {
    let mut st = tx.prepare(
        "SELECT kind || ':' || key_id FROM s3_instance_keys WHERE instance_id = ?1 \
         ORDER BY kind, key_id",
    )?;
    let rows = st
        .query_map(rusqlite::params![instance_id], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

/// Deletes the keys and the record of a removed instance and records the
/// purge, so every peer learns of it.
fn delete_removed_instance_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    purged_by: &str,
) -> Result<()> {
    tx.execute(
        "DELETE FROM s3_instance_keys WHERE instance_id = ?1",
        rusqlite::params![instance_id],
    )?;
    for table in ["s3_removed_instances", "s3_pending_key_purges"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE instance_id = ?1"),
            rusqlite::params![instance_id],
        )?;
    }
    tx.execute(
        "INSERT INTO s3_removed_instance_purges (instance_id, purged_at, purged_by) \
         VALUES (?1, ?2, ?3) \
         ON CONFLICT(instance_id) DO UPDATE SET purged_at = excluded.purged_at, \
            purged_by = excluded.purged_by",
        rusqlite::params![instance_id, now_ms(), purged_by],
    )?;
    Ok(())
}

/// Deletes the keys of a removed instance and its record, with the audit
/// entry in the same transaction, and records the purge for the peers
/// (audit S3-6-3 N29). Refused while the instance is installed. `None` when
/// this node holds no keys of it that `scope` may act on: the check runs in
/// the transaction that deletes (review W17). Returns the number of keys
/// deleted.
pub fn s3_removed_instance_purge(
    pool: &DbPool,
    instance_id: &str,
    scope: RemovedScope<'_>,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Option<usize>> {
    let n = with_writer_tx(pool, |tx| {
        if installed_tx(tx, instance_id)? {
            anyhow::bail!(
                "instance {instance_id} is installed: its keys are not those of a removed instance"
            );
        }
        let ids = removed_key_ids_tx(tx, instance_id)?;
        if ids.is_empty() {
            return Ok(None);
        }
        let (org_id, org_trusted) = removed_org_tx(tx, instance_id)?;
        if !scope.admits(org_id.as_deref(), org_trusted) {
            return Ok(None);
        }
        delete_removed_instance_tx(tx, instance_id, node_id.unwrap_or("local"))?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.removed_instance.keys_purge",
            Some(&format!("s3_instance:{instance_id}")),
            Some(
                &serde_json::json!({
                    "keys": ids,
                    "org_id": org_id,
                    "org_trusted": org_trusted,
                })
                .to_string(),
            ),
            None,
            node_id,
        )?;
        Ok(Some(ids.len()))
    })?;
    bump_s3_generation();
    Ok(n)
}

/// Records that `node` was first seen announcing itself as a host of the
/// instance (audit S3-6-2 N4), with audit `s3.instance.host_added` in the
/// same transaction. `actor_node` is the node whose operation carried the
/// announcement. `true` = first time.
pub fn s3_host_announcement_record_tx(
    tx: &rusqlite::Transaction<'_>,
    instance_id: &str,
    node: &str,
    actor_node: &str,
    at_ms: i64,
) -> Result<bool> {
    let added = tx.execute(
        "INSERT INTO s3_host_announcements (instance_id, node_id, seen_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(instance_id, node_id) DO NOTHING",
        rusqlite::params![instance_id, node, at_ms],
    )? > 0;
    if added {
        log_audit_tx(
            tx,
            None,
            Some(instance_id),
            "s3.instance.host_added",
            Some(&format!("s3_instance:{instance_id}")),
            Some(&serde_json::json!({ "node": node, "announced_by": actor_node }).to_string()),
            None,
            Some(actor_node),
        )?;
    }
    Ok(added)
}
