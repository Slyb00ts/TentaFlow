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
// A service key acts through a dedicated general API key without a token
// (`bus_bridges::NO_TOKEN_VERIFIER_PREFIX`, the bridge pattern): bucket ACL rows
// name that key (`subject_type = 'api_key'`), so a rotated S3 key keeps its
// grants. The API key goes with the last S3 key that uses it.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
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
     home_node, replica_node, generation, updated_at, compliance_archive";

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
    })
}

/// Upsert of a whole bucket row; shared by the local write and the ledger apply.
/// A row for the same name but another `bucket_id` (two hosting nodes created
/// the name at once) changes nothing here: each node keeps serving its own
/// bucket until the cluster mode (S3-8) settles the name.
pub(crate) fn s3_bucket_upsert_tx(tx: &rusqlite::Transaction<'_>, b: &DbS3Bucket) -> Result<()> {
    tx.execute(
        &format!(
            "INSERT INTO s3_buckets ({BUCKET_COLUMNS}) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23) \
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
        ],
    )?;
    Ok(())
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
     updated_at";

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
    })
}

/// Upsert of a whole key row; `last_used_at` is never overwritten (local).
pub(crate) fn s3_key_upsert_tx(tx: &rusqlite::Transaction<'_>, k: &DbS3AccessKey) -> Result<()> {
    tx.execute(
        "INSERT INTO s3_access_keys (access_key_id, instance_id, org_id, kind, user_id, \
         project_id, api_key_uid, name, scope_json, status, created_at, created_by, expires_at, \
         updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14) \
         ON CONFLICT(access_key_id) DO UPDATE SET name = excluded.name, \
         scope_json = excluded.scope_json, status = excluded.status, \
         expires_at = excluded.expires_at, updated_at = excluded.updated_at",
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
        ],
    )?;
    Ok(())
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

pub fn bucket_resource_id(instance_id: &str, bucket: &str) -> String {
    crate::sync::resource_id::composite_resource_id(&[instance_id, bucket])
}

pub fn key_resource_id(instance_id: &str, access_key_id: &str) -> String {
    crate::sync::resource_id::composite_resource_id(&[instance_id, access_key_id])
}

/// `resource_permissions.resource_id` of one bucket's ACL rows.
pub fn acl_resource_id(instance_id: &str, bucket: &str) -> String {
    format!("{instance_id}|{bucket}")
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
        bucket_resource_id(&row.instance_id, &row.bucket),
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

/// Every bucket and key row, re-emitted by `reseed_core_state_from_current_rows`.
pub(crate) fn s3_reseed_tx(
    tx: &rusqlite::Transaction<'_>,
    kind: crate::sync::core_registry::CoreSyncResourceKind,
) -> Result<usize> {
    use crate::sync::core_registry::CoreSyncResourceKind as K;
    use crate::sync::runtime::SqlWriteAction::Insert;
    let mut emitted = 0;
    match kind {
        K::S3Bucket => {
            let rows = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT {BUCKET_COLUMNS} FROM s3_buckets ORDER BY instance_id, bucket"
                ))?;
                let rows = stmt
                    .query_map([], map_bucket_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };
            for row in rows {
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

/// The nodes that host the instance: those with per-node settings.
pub fn s3_instance_nodes(pool: &DbPool, instance_id: &str) -> Result<BTreeSet<String>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT key FROM addon_config WHERE addon_id = ?1 AND key LIKE ?2 || '%'",
    )?;
    let rows = stmt
        .query_map(
            rusqlite::params![instance_id, S3_NODE_SETTINGS_PREFIX],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|k| k.strip_prefix(S3_NODE_SETTINGS_PREFIX).map(str::to_string))
        .collect())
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
    /// Not registered: a new row.
    Insert,
}

/// The checks of [`s3_bucket_adopt`], on a connection that writes nothing.
fn adopt_plan(
    conn: &rusqlite::Connection,
    row: &DbS3Bucket,
    moved_from: Option<&str>,
) -> Result<AdoptPlan> {
    let elsewhere: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM s3_buckets WHERE bucket_id = ?1 AND instance_id != ?2)",
        rusqlite::params![row.bucket_id, row.instance_id],
        |r| r.get(0),
    )?;
    if elsewhere {
        return Ok(AdoptPlan::Refused(BucketAdopt::RegisteredElsewhere(
            "the bucket id is registered in another instance",
        )));
    }
    let by_id = conn
        .query_row(
            &format!(
                "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket_id = ?2"
            ),
            rusqlite::params![row.instance_id, row.bucket_id],
            map_bucket_row,
        )
        .optional()?;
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
        Some(held) if held.bucket != row.bucket => AdoptPlan::Refused(
            BucketAdopt::RegisteredElsewhere("the bucket id is registered under another name"),
        ),
        Some(held) if held.org_id != row.org_id => AdoptPlan::Refused(
            BucketAdopt::RegisteredElsewhere("the bucket is registered for another organization"),
        ),
        Some(held) if held.home_node == row.home_node => AdoptPlan::Keep(held),
        Some(held) => {
            if moved_from != Some(held.home_node.as_str()) {
                return Ok(AdoptPlan::Refused(BucketAdopt::MoveNotConfirmed(
                    held.home_node,
                )));
            }
            let hosts: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM addon_config WHERE addon_id = ?1 AND key = ?2)",
                rusqlite::params![
                    row.instance_id,
                    format!("{S3_NODE_SETTINGS_PREFIX}{}", held.home_node)
                ],
                |r| r.get(0),
            )?;
            if hosts {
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
            AdoptPlan::Insert => {
                s3_bucket_upsert_tx(tx, row)?;
                capture_bucket_tx(tx, row, crate::sync::runtime::SqlWriteAction::Insert)?;
                (row.clone(), None)
            }
        };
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

/// The registration of a bucket id in an instance, on whichever node.
pub fn s3_bucket_by_id(
    pool: &DbPool,
    instance_id: &str,
    bucket_id: &str,
) -> Result<Option<DbS3Bucket>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket_id = ?2"
    ))?;
    Ok(stmt
        .query_row(rusqlite::params![instance_id, bucket_id], map_bucket_row)
        .optional()?)
}

/// Removes a bucket row with its ACL rows. `None` when there is no such bucket.
pub fn s3_bucket_delete(
    pool: &DbPool,
    instance_id: &str,
    bucket: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Option<DbS3Bucket>> {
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
            return Ok(None);
        };
        tx.execute(
            "DELETE FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2",
            rusqlite::params![instance_id, bucket],
        )?;
        capture_bucket_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Delete)?;
        let acl = resource_permissions::delete_resource_tx(
            tx,
            S3_BUCKET_ACL_TYPE,
            &acl_resource_id(instance_id, bucket),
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
            node_id,
        )?;
        Ok(Some(row))
    })?;
    if out.is_some() {
        bump_s3_generation();
    }
    Ok(out)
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

/// Mirrors changed bucket settings with audit `s3.bucket.update`. `None`
/// when there is no such bucket.
pub fn s3_bucket_update_settings(
    pool: &DbPool,
    instance_id: &str,
    bucket: &str,
    settings: &BucketSettings,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Option<DbS3Bucket>> {
    let out = with_writer_tx(pool, |tx| {
        let Some(mut row) = tx
            .query_row(
                &format!(
                    "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
                ),
                rusqlite::params![instance_id, bucket],
                map_bucket_row,
            )
            .optional()?
        else {
            return Ok(None);
        };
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
        s3_bucket_upsert_tx(tx, &row)?;
        capture_bucket_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Update)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.update",
            Some(&format!("s3_bucket:{bucket}")),
            Some(
                &serde_json::json!({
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
            node_id,
        )?;
        Ok(Some(row))
    })?;
    if out.is_some() {
        bump_s3_generation();
    }
    Ok(out)
}

/// Sets a bucket's own quota and the project it counts toward (S3-5), with
/// audit `s3.bucket.quota`. `None` when there is no such bucket.
#[allow(clippy::too_many_arguments)]
pub fn s3_bucket_set_quota(
    pool: &DbPool,
    instance_id: &str,
    bucket: &str,
    quota_bytes: Option<u64>,
    quota_objects: Option<u64>,
    // `None` keeps the bucket's project, `Some(None)` clears it.
    project_id: Option<Option<&str>>,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<Option<DbS3Bucket>> {
    let to_i64 = |v: Option<u64>| v.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
    let out = with_writer_tx(pool, |tx| {
        let Some(mut row) = tx
            .query_row(
                &format!(
                    "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
                ),
                rusqlite::params![instance_id, bucket],
                map_bucket_row,
            )
            .optional()?
        else {
            return Ok(None);
        };
        let new = (
            to_i64(quota_bytes),
            to_i64(quota_objects),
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
        s3_bucket_upsert_tx(tx, &row)?;
        capture_bucket_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Update)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.quota",
            Some(&format!("s3_bucket:{bucket}")),
            Some(
                &serde_json::json!({
                    "quota_bytes": row.quota_bytes,
                    "quota_objects": row.quota_objects,
                    "project_id": row.project_id,
                })
                .to_string(),
            ),
            None,
            node_id,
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

/// Sets or clears `compliance_archive`, with audit `s3.bucket.archive`.
/// Versions already under COMPLIANCE keep it; only new ones are refused.
pub fn s3_bucket_set_archive(
    pool: &DbPool,
    instance_id: &str,
    bucket: &str,
    archive: bool,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<ArchiveSet> {
    let out = with_writer_tx(pool, |tx| {
        let Some(mut row) = tx
            .query_row(
                &format!(
                    "SELECT {BUCKET_COLUMNS} FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2"
                ),
                rusqlite::params![instance_id, bucket],
                map_bucket_row,
            )
            .optional()?
        else {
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
        s3_bucket_upsert_tx(tx, &row)?;
        capture_bucket_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Update)?;
        log_audit_tx(
            tx,
            actor_user_id,
            Some(instance_id),
            "s3.bucket.archive",
            Some(&format!("s3_bucket:{bucket}")),
            Some(&format!("compliance_archive={archive}")),
            None,
            node_id,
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
        s3_key_upsert_tx(tx, &row)?;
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
        capture_key_tx(tx, &row, crate::sync::runtime::SqlWriteAction::Insert)?;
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
        Ok(row)
    })?;
    bump_s3_generation();
    Ok(row)
}

/// Writes a changed key row (status, expiry, scope, name).
pub fn s3_key_update(
    pool: &DbPool,
    row: &DbS3AccessKey,
    audit_action: &str,
    audit_details: &str,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
) -> Result<()> {
    with_writer_tx(pool, |tx| {
        s3_key_upsert_tx(tx, row)?;
        capture_key_tx(tx, row, crate::sync::runtime::SqlWriteAction::Update)?;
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
        Ok(())
    })?;
    bump_s3_generation();
    Ok(())
}

fn delete_key_tx(
    tx: &rusqlite::Transaction<'_>,
    row: &DbS3AccessKey,
    actor_user_id: Option<&str>,
    node_id: Option<&str>,
    policies_out: &mut Vec<DbBusFieldPolicy>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM s3_access_keys WHERE access_key_id = ?1",
        rusqlite::params![row.access_key_id],
    )?;
    tx.execute(
        "DELETE FROM s3_access_key_secrets WHERE access_key_id = ?1",
        rusqlite::params![row.access_key_id],
    )?;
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
        let row = tx
            .query_row(
                &format!("SELECT {KEY_COLUMNS} FROM s3_access_keys WHERE access_key_id = ?1"),
                rusqlite::params![access_key_id],
                map_key_row,
            )
            .optional()?;
        let Some(row) = row else {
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
/// the same instance and organization and no secret for it yet (a key's
/// secret never changes; rotation makes a new key). `false` = not adopted.
pub fn s3_secret_adopt(pool: &DbPool, secret: &DbS3KeySecret) -> Result<bool> {
    let adopted = with_writer_tx(pool, |tx| {
        let key_here: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM s3_access_keys \
             WHERE access_key_id = ?1 AND instance_id = ?2 AND org_id = ?3)",
            rusqlite::params![secret.access_key_id, secret.instance_id, secret.org_id],
            |r| r.get(0),
        )?;
        if !key_here {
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
    /// `kek` | `sts`.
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
        for b in &buckets {
            tx.execute(
                "DELETE FROM s3_buckets WHERE instance_id = ?1 AND bucket = ?2",
                rusqlite::params![instance_id, b.bucket],
            )?;
            capture_bucket_tx(tx, b, crate::sync::runtime::SqlWriteAction::Delete)?;
            resource_permissions::delete_resource_tx(
                tx,
                S3_BUCKET_ACL_TYPE,
                &acl_resource_id(instance_id, &b.bucket),
            )?;
        }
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

/// Applies a purge a peer sent: deletes this node's copies of the keys of
/// a removed instance, with an audit entry naming the peer, and records the
/// purge. Nothing happens while the instance is installed, nor for an
/// instance whose keys this node does not hold. Returns the number of keys
/// deleted.
pub fn s3_removed_instance_purge_from_peer(
    pool: &DbPool,
    instance_id: &str,
    sender_node_id: &str,
    node_id: Option<&str>,
) -> Result<usize> {
    let n = with_writer_tx(pool, |tx| {
        let installed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2)",
            rusqlite::params![S3_PACKAGE_ID, instance_id],
            |r| r.get(0),
        )?;
        if installed {
            return Ok(0);
        }
        let ids = removed_key_ids_tx(tx, instance_id)?;
        let recorded: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM s3_removed_instances WHERE instance_id = ?1)",
            rusqlite::params![instance_id],
            |r| r.get(0),
        )?;
        if ids.is_empty() && !recorded {
            return Ok(0);
        }
        delete_removed_instance_tx(tx, instance_id, &format!("peer:{sender_node_id}"))?;
        log_audit_tx(
            tx,
            None,
            Some(instance_id),
            "s3.removed_instance.keys_purge",
            Some(&format!("s3_instance:{instance_id}")),
            Some(&serde_json::json!({ "keys": ids, "from_node": sender_node_id }).to_string()),
            None,
            node_id,
        )?;
        Ok(ids.len())
    })?;
    if n > 0 {
        bump_s3_generation();
    }
    Ok(n)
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
    tx.execute(
        "DELETE FROM s3_removed_instances WHERE instance_id = ?1",
        rusqlite::params![instance_id],
    )?;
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
        let installed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM addons WHERE package_id = ?1 AND addon_id = ?2)",
            rusqlite::params![S3_PACKAGE_ID, instance_id],
            |r| r.get(0),
        )?;
        if installed {
            anyhow::bail!(
                "instance {instance_id} is installed: its keys are not those of a removed instance"
            );
        }
        let ids = removed_key_ids_tx(tx, instance_id)?;
        if ids.is_empty() {
            return Ok(None);
        }
        let (org_id, org_trusted): (Option<String>, bool) = tx
            .query_row(
                "SELECT org_id, org_trusted FROM s3_removed_instances WHERE instance_id = ?1",
                rusqlite::params![instance_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, false));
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

/// The host announcements of an instance seen since `since_ms`: (node, seen at).
pub fn s3_host_announcements(
    pool: &DbPool,
    instance_id: &str,
    since_ms: i64,
) -> Result<Vec<(String, i64)>> {
    let conn = acquire_read(pool)?;
    let mut stmt = conn.prepare_cached(
        "SELECT node_id, seen_at FROM s3_host_announcements \
         WHERE instance_id = ?1 AND seen_at >= ?2 ORDER BY seen_at, node_id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id, since_ms], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
