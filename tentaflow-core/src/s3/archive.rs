// =============================================================================
// File: s3/archive.rs - WORM archive of the S3 access log (plan LH-01 §7.8,
//       wave S3-4).
//
//       Every complete UTC day of a node's access log goes, as NDJSON with
//       the batch hashes (`access_log::export_day`) compressed with zstd, to
//       `access-log/<node>/<YYYY-MM-DD>/batches-<first>-<last>.ndjson.zst`
//       in the instance's system bucket `tentaflow-audit-<instance>`. The
//       bucket has Object Lock and each file gets GOVERNANCE retention: the
//       log holds principals and client addresses, which are personal data,
//       and plan decision P4 keeps COMPLIANCE for archives without them
//       (owner, 15.12.2026). Before the retention ends a file goes only
//       through the audited GOVERNANCE bypass, and a legal hold, set through
//       the ordinary S3 call when an incident needs it, stops even that. In an
//       instance of several nodes each one archives into a bucket of its
//       own (`tentaflow-audit-<instance>-<node>` beside the first host's),
//       so a node that is down keeps no other one from archiving. The
//       bucket is not marked as a COMPLIANCE archive. It belongs to
//       `key:tentaflow-system`; people read it through a bucket ACL grant,
//       and the platform keeps the name reserved for it.
//
//       Until a day is archived the access log's retention keeps it, so a
//       failing archive makes the log grow instead of losing records.
//
//       Storage limitation (S3-5): the bucket carries managed lifecycle
//       rules. A file expires the day after its retention ended (a delete
//       marker), its version goes one day later, and the marker left alone
//       goes too. The lifecycle passes the same lock check as every delete,
//       so a legal hold keeps the file.
// =============================================================================

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tentaflow_s3::store::engine::{ChecksumRequest, GetParams, PutParams};
use tentaflow_s3::store::lifecycle::{
    Expiration, LifecycleConfig, LifecycleRule, NoncurrentExpiration,
};
use tentaflow_s3::store::lock::{LockMode, LockRequest, Retention, DAY_MS};
use tentaflow_s3::store::meta::{ObjectMeta, WriteCond};
use tentaflow_s3::store::Engine;
use tentaflow_s3::Principal;

use super::access_log;
use crate::db::repository::s3 as repo;
use crate::db::DbPool;

/// Owner of the system buckets: no access key acts as it.
pub const SYSTEM_OWNER: &str = "key:tentaflow-system";
/// Default GOVERNANCE retention of a day file.
pub const DEFAULT_ARCHIVE_DAYS: u32 = 365;
const ARCHIVE_EVERY: Duration = Duration::from_secs(3600);
/// A day is archived once it ended this long ago (the log closes a batch
/// within a second; the margin covers a writer that was busy).
const DAY_SETTLE_MS: i64 = 5 * 60_000;

/// The archive bucket of the instance's first host. Every name that starts
/// with it is kept for the archives.
pub fn archive_bucket(instance_id: &str) -> String {
    format!("tentaflow-audit-{instance_id}")
}

/// The archive bucket `node_id` writes to.
fn own_archive_bucket(db: &DbPool, instance_id: &str, node_id: &str) -> Result<String> {
    let first = archive_bucket(instance_id);
    let mine = match repo::s3_bucket_get(db, instance_id, &first)? {
        Some(row) => row.home_node == node_id,
        None => repo::s3_first_host(db, instance_id)?.is_none_or(|first| first == node_id),
    };
    Ok(if mine {
        first
    } else {
        // Node ids are hex keys; a bucket name has room for a part.
        let node: String = node_id.chars().take(16).collect();
        format!("{first}-{}", node.to_ascii_lowercase())
    })
}

/// The batch range is in the name, so a file found on a retry is exactly the
/// export at hand: batches stamped into an already archived day (the clock
/// stepped back) get a file of their own instead of being taken as archived.
pub fn object_key(node_id: &str, e: &access_log::DayExport) -> String {
    format!(
        "access-log/{node_id}/{}/batches-{}-{}.ndjson.zst",
        e.day, e.first_batch, e.last_batch
    )
}

fn system_principal() -> Principal {
    Principal {
        access_key: "tentaflow-system".into(),
        owner_id: SYSTEM_OWNER.into(),
        display_name: "tentaflow-system".into(),
        ..Default::default()
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The managed lifecycle of the archive bucket for `archive_days` of
/// retention.
pub fn archive_lifecycle(archive_days: u32) -> LifecycleConfig {
    let rule = |id: &str| LifecycleRule {
        id: id.to_string(),
        enabled: true,
        prefix: None,
        filter: Some(Default::default()),
        expiration: None,
        noncurrent: None,
        abort_mpu_days: None,
    };
    LifecycleConfig {
        rules: vec![
            LifecycleRule {
                expiration: Some(Expiration {
                    days: Some(archive_days.saturating_add(1)),
                    date_ms: None,
                    expired_object_delete_marker: None,
                }),
                ..rule("archive-expire-after-retention")
            },
            LifecycleRule {
                noncurrent: Some(NoncurrentExpiration {
                    days: 1,
                    newer_versions: None,
                }),
                ..rule("archive-remove-expired-versions")
            },
            LifecycleRule {
                expiration: Some(Expiration {
                    days: None,
                    date_ms: None,
                    expired_object_delete_marker: Some(true),
                }),
                ..rule("archive-remove-delete-markers")
            },
        ],
    }
}

/// Creates the system bucket on first use (Object Lock on) and checks it on
/// every run, with its managed lifecycle.
async fn ensure_bucket(
    engine: &Engine,
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
    archive_days: u32,
) -> Result<String> {
    let name = own_archive_bucket(db, instance_id, node_id)?;
    match engine.head_bucket(&name).await {
        Ok(_) => {}
        Err(tentaflow_s3::Error::NoSuchBucket) => {
            engine
                .create_bucket(&name, &system_principal(), true)
                .await
                .map_err(|e| anyhow!("create archive bucket {name}: {e}"))?;
        }
        Err(e) => return Err(anyhow!("archive bucket {name}: {e}")),
    }
    let row = repo::s3_bucket_get(db, instance_id, &name)?
        .ok_or_else(|| anyhow!("archive bucket {name} is not registered"))?;
    if row.owner_subject() != SYSTEM_OWNER {
        bail!("bucket {name} exists but is not the system archive bucket");
    }
    let want = archive_lifecycle(archive_days);
    let cfg = engine
        .bucket_config(&name)
        .await
        .map_err(|e| anyhow!("archive bucket {name}: {e}"))?;
    if cfg.lifecycle.as_ref() != Some(&want) {
        engine
            .put_bucket_lifecycle(&name, Some(want), Some(&system_principal()))
            .await
            .map_err(|e| anyhow!("archive bucket {name} lifecycle: {e}"))?;
    }
    Ok(name)
}

/// Archives every complete day not archived yet; returns how many.
pub async fn run_once(
    engine: &Engine,
    db: &DbPool,
    instance_id: &str,
    node_id: &str,
    log_path: &Path,
    archive_days: u32,
) -> Result<usize> {
    let bucket = ensure_bucket(engine, db, instance_id, node_id, archive_days).await?;
    let mut done = 0;
    loop {
        let before = now_ms() - DAY_SETTLE_MS;
        let (path, node, inst) = (
            log_path.to_path_buf(),
            node_id.to_string(),
            instance_id.to_string(),
        );
        let export = tokio::task::spawn_blocking(move || -> Result<_> {
            let conn = access_log::open_db(&path)?;
            access_log::export_day(&conn, &node, &inst, before)
        })
        .await??;
        let Some(export) = export else {
            return Ok(done);
        };
        let key = object_key(node_id, &export);
        let present = engine
            .head_object(&bucket, &key, GetParams::default())
            .await;
        let version_id = match present {
            // Written by a run that stopped before recording it: the day's
            // batches cannot have changed since, so the file stands.
            Ok(o) => Some(o.record.version_id),
            Err(tentaflow_s3::Error::NoSuchKey) => {
                let body = zstd::encode_all(export.ndjson.as_slice(), 9)
                    .context("compress access log day")?;
                put_day(engine, &bucket, &key, body, archive_days).await?
            }
            Err(e) => return Err(anyhow!("archive object {key}: {e}")),
        };
        let path = log_path.to_path_buf();
        let k = key.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let conn = access_log::open_db(&path)?;
            access_log::mark_archived(&conn, &export, &k, version_id.as_deref())
        })
        .await??;
        tracing::info!("s3 instance {instance_id}: access log day archived to {bucket}/{key}");
        done += 1;
    }
}

async fn put_day(
    engine: &Engine,
    bucket: &str,
    key: &str,
    body: Vec<u8>,
    archive_days: u32,
) -> Result<Option<String>> {
    let len = body.len() as u64;
    // Its bucket may take only files sent with one.
    let checksum = ChecksumRequest::of(&body);
    let stream: tentaflow_s3::store::io::BodyStream = Box::pin(futures::stream::once(async move {
        Ok::<_, tentaflow_s3::store::io::BoxError>(bytes::Bytes::from(body))
    }));
    let params = PutParams {
        content_length: Some(len),
        content_md5: None,
        checksum,
        meta: ObjectMeta {
            content_type: Some("application/x-ndjson".into()),
            content_encoding: Some("zstd".into()),
            ..Default::default()
        },
        cond: WriteCond::None,
        lock: LockRequest {
            retention: Some(Retention {
                mode: LockMode::Governance,
                until_ms: now_ms() + i64::from(archive_days) * DAY_MS,
            }),
            legal_hold: None,
        },
        tags: Vec::new(),
        actor: None,
        // The archive is encrypted at rest like any other object (SSE-S3).
        sse: Default::default(),
    };
    let out = engine
        .put_object(bucket, key, stream, params)
        .await
        .map_err(|e| anyhow!("write {bucket}/{key}: {e}"))?;
    Ok(out.version_id)
}

/// The hourly archiver of one running instance.
pub fn spawn(
    engine: Arc<Engine>,
    db: DbPool,
    instance_id: String,
    node_id: String,
    log_path: PathBuf,
    archive_days: u32,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match run_once(&engine, &db, &instance_id, &node_id, &log_path, archive_days).await {
                Ok(0) => {}
                Ok(n) => tracing::info!("s3 instance {instance_id}: {n} access log day(s) archived"),
                Err(e) => tracing::error!(
                    "s3 instance {instance_id}: access log archive failed (the log keeps the days): {e:#}"
                ),
            }
            tokio::time::sleep(ARCHIVE_EVERY).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::permissions::PermissionChecker;
    use crate::s3::platform::{CorePlatform, MembershipFn};
    use tentaflow_s3::store::engine::EngineConfig;

    const INSTANCE: &str = "s3-aaaaaaaa";

    /// A past day of the access log lands in the system bucket under
    /// GOVERNANCE (personal data, so no COMPLIANCE under P4): a delete
    /// without the bypass is refused, and a second run has nothing left to
    /// do.
    #[tokio::test]
    async fn past_day_is_archived_under_governance_once() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: DbPool = Arc::new(crate::db::Db::from_connection(conn));
        let membership: Arc<MembershipFn> = Arc::new(|_: &str, _: &str| Ok(None));
        let platform = Arc::new(CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "n1".into(),
            // The archive bucket is encrypted (SSE-S3 by default): the KEK
            // needs the settings cipher.
            Some(Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))),
            Arc::new(PermissionChecker::new(db.clone())),
            membership,
            [0u8; 32],
            None,
        ));
        let dir = tempfile::tempdir().unwrap();
        // As `start_locked` does: the engine refuses a database behind a link,
        // and the temporary directory of macOS is one.
        let vol = super::super::resolve(&dir.path().join("vol")).unwrap();
        let engine = Engine::open(EngineConfig::new(vol), platform).unwrap();

        let log_path = dir.path().join("access_log.db");
        let mut log = access_log::open_db(&log_path).unwrap();
        let record = tentaflow_s3::AccessRecord {
            time_ms: 1000,
            request_id: "R1".into(),
            access_key: Some("TFKEY".into()),
            owner_id: Some("user:u1".into()),
            operation: Some("GetObject".into()),
            bucket: Some("b".into()),
            key: Some("k".into()),
            status: 200,
            error_code: None,
            bytes_in: 0,
            bytes_out: 1,
            duration_us: 10,
            remote_ip: None,
            user_agent: None,
            session_parent: None,
            session_name: None,
            session_issued: None,
            forwarded_by: None,
            trace: None,
        };
        access_log::append_batch(
            &mut log,
            &[access_log::StoredRecord::from_access("n1", record)],
        )
        .unwrap();
        log.execute("UPDATE batches SET created_ms = 1000", [])
            .unwrap();

        let n = run_once(&engine, &db, INSTANCE, "n1", &log_path, 30)
            .await
            .unwrap();
        assert_eq!(n, 1);
        let bucket = archive_bucket(INSTANCE);
        let key = "access-log/n1/1970-01-01/batches-1-1.ndjson.zst";
        let row = repo::s3_bucket_get(&db, INSTANCE, &bucket)
            .unwrap()
            .unwrap();
        assert!(row.object_lock_enabled && !row.compliance_archive);
        let ret = engine
            .get_object_retention(&bucket, &key, None)
            .await
            .unwrap();
        assert_eq!(ret.mode, LockMode::Governance);
        assert!(ret.until_ms > now_ms() + 29 * DAY_MS);

        let removed = engine
            .delete_object(
                &bucket,
                &key,
                Some(head_version(&engine, &bucket, &key).await),
                false,
                None,
            )
            .await;
        assert!(
            matches!(removed, Err(tentaflow_s3::Error::AccessDenied(_))),
            "{removed:?}"
        );
        assert_eq!(
            run_once(&engine, &db, INSTANCE, "n1", &log_path, 30)
                .await
                .unwrap(),
            0
        );
    }

    async fn head_version(engine: &Engine, bucket: &str, key: &str) -> String {
        engine
            .head_object(bucket, key, GetParams::default())
            .await
            .unwrap()
            .record
            .version_id
    }
}
