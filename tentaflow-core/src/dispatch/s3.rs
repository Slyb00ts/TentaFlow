// =============================================================================
// File: dispatch/s3.rs - "Magazyn danych" over the binary protocol (LH01 K2.6)
// =============================================================================
//
// `MessageBody::S3Body` carries the whole family. The wire tier is
// `UserSession`; every request names its instance and the instance's matrix is
// the real gate:
//   * node settings, node status, access log check, bucket create/delete:
//     `s3.admin`; changing node settings (paths, listeners) also needs the
//     organization administrator, like other instance settings;
//   * bucket list: `s3.read` (own buckets; `s3.admin` sees all);
//   * keys: the caller's own user and project keys need what their data
//     needs (`s3.read`, or any wider right); service keys and other users'
//     keys need `s3.keys` and `s3.admin`;
//   * bucket ACL: `s3.admin`, or the owner of the bucket with `s3.keys`.
// Requests that touch the engine (bucket create/delete, node status, access
// log) act on the node the frame is routed to; an instance that does not run
// there answers `AppUnavailable`.
//
// Secrets leave only in `KeyCreateResponse` and `KeyRotateResponse`, both
// marked sensitive in `dispatch/mod.rs` so frame tracing never prints them.
// Audit: `s3.instance.settings`, `s3.bucket.create/delete`, `s3.key.create/
// rotate/disable/enable/delete`, `s3.acl.set/clear`, `s3.bucket.archive`
// (bucket archive mark: `s3.admin`).
//
// S3-5: quotas, setting events, write pause, lifecycle runs and new spaces
// need `s3.admin` (quota list and templates `s3.read`); audit `s3.bucket.quota`,
// `s3.quota.set`, `s3.bucket.events`, `s3.quiesce`/`s3.resume`,
// `s3.lifecycle.apply`.
//
// S3-6 security: a bucket's encryption, policy and Public Access Block are
// read and set by `s3.admin` or the bucket owner with `s3.keys`, except the
// policy, which needs `s3.admin` (the policy administrators of lockout
// protection), and the encryption opt-out (`none`), which also needs the
// organization administrator. The instance settings ("Blokuj dostęp
// publiczny", STS), the KEK and STS key rotations, the session revocation
// and the key bundles need `s3.admin` and the organization administrator.
// Audit: `s3.bucket.encryption`, `s3.bucket.policy`,
// `s3.bucket.public_access_block` (by the engine, for the S3 API too),
// `s3.security.set`, `s3.kek.rotate`, `s3.kek.rewrap`, `s3.sts.rotate`,
// `s3.sts.revoke`, `s3.keys.export`, `s3.keys.import`, and from the key
// store `s3.instance_key.create` and `s3.instance_key.adopt`.
//
// After the second audit of S3-6: the sessions of one key may be revoked by
// its owner as well (N14); `s3.admin` administers the buckets of its own
// organization only (N19). Volume orphans (P12), the volume claim (P14) and
// the keys of removed instances (P13) are the S3-7 console's: listing needs
// `s3.admin`, anything that registers, takes over or deletes also the
// organization administrator and a typed confirmation. Audit
// `s3.volume.orphan_adopt` (as `s3.bucket.adopt` by the registry),
// `s3.volume.orphan_purge`, `s3.volume.claim`,
// `s3.removed_instance.keys_export`, `s3.removed_instance.keys_purge`.
//
// S3-8 cluster: a paired node with settings for the instance is a host of
// it (owner decision P21). The hosts are listed by `s3.admin`; one that is
// gone for good is removed by `s3.admin` with the organization administrator
// (audit `s3.instance.host_remove`). A change of a bucket kept on another
// node runs there, with the caller's rights checked there; they are checked
// here first, so a caller without them is not told where a bucket is, nor
// that it is (audit S3-8-1 A-2).
//
// S3-7 console: the files of a bucket (`s3/objects.rs`) need any of
// `s3.read`, `s3.write`, `s3.admin`; the rest is decided by the S3 service,
// whose requests they are. Audit `s3.object.purge`, `s3.object.purge_done`,
// `s3.object.refused`, `s3.link.create`, `s3.console_key.create`. The same
// gate has what a person may know about themselves: their rights, the buckets
// shared with them, how to connect (`s3/rights.rs`). The settings of a bucket
// and who may use it (`s3/settings.rs`) are its administrators'
// (`require_bucket_admin`); so is every other message about one bucket, and
// those that need `s3.admin` on top of that take it only for a bucket of the
// caller's organization.
//
// What a screen says in a sentence travels as a reason with parameters
// (`ProtocolError::because`); the English text is for the log.

use std::collections::{BTreeMap, BTreeSet};

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::s3::{
    S3AclGrant, S3BucketEvents, S3BucketInfo, S3BucketSecurity, S3DefaultRetention,
    S3ForeignOrgEntry, S3InstanceKeyInfo, S3KeyGrant, S3LifecycleReport, S3Payload, S3PendingPurge,
    S3PublicAccessBlock, S3QuotaInfo, S3QuotaLimits, S3RemovedInstanceKeys, S3SecuritySettings,
    S3SpaceSpec, S3UnreadableSettings, S3Usage, S3VolumeOrphan,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::HandlerContext;
use crate::audit::object_names::OBJECT_PREFIX;
use crate::db::repository::{self, s3 as repo};
use crate::s3::{self as app, keys, PACKAGE_ID};

mod hosts;
#[cfg(test)]
mod hosts_tests;
mod journal;
#[cfg(test)]
mod journal_tests;
mod keeping;
#[cfg(test)]
mod keys_tests;
#[cfg(test)]
pub(crate) mod live;
mod objects;
pub(crate) use objects::{give_file, may_read, GivenFile};
#[cfg(test)]
mod objects_tests;
mod occupancy;
#[cfg(test)]
mod places_tests;
mod rights;
pub(crate) use rights::{grantor_may, known_files, person_may};
#[cfg(test)]
mod rights_tests;
mod search;
#[cfg(test)]
mod search_tests;
mod settings;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod together_tests;
mod transfers;
#[cfg(test)]
mod transfers_tests;

/// A reason that needs no parameters.
const NO_PARAMS: [(&str, &str); 0] = [];

fn user_id(ctx: &HandlerContext) -> Result<&str, ProtocolError> {
    ctx.org_context
        .as_ref()
        .map(|o| o.user_id.as_str())
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

fn require(ctx: &HandlerContext, instance_id: &str, perm: &str) -> Result<(), ProtocolError> {
    super::app_gate::require_instance_permission(ctx, PACKAGE_ID, instance_id, perm)
        .map(|_| ())
        .map_err(|e| match e.code {
            ProtocolErrorCode::PolicyDenied => e.because("role", [("permission", perm)]),
            _ => e,
        })
}

/// The caller's own keys: whoever may read the data may have a key to it,
/// which never does more than they may.
fn require_own_keys(ctx: &HandlerContext, instance_id: &str) -> Result<(), ProtocolError> {
    if has(ctx, instance_id, "s3.keys") {
        return Ok(());
    }
    objects::require_files(ctx, instance_id)
}

fn has(ctx: &HandlerContext, instance_id: &str, perm: &str) -> bool {
    require(ctx, instance_id, perm).is_ok()
}

fn db_err(e: anyhow::Error) -> ProtocolError {
    tracing::warn!("s3 dispatch: {e:#}");
    ProtocolError::internal("storage error").because("internal", NO_PARAMS)
}

fn engine_err(e: tentaflow_s3::Error) -> ProtocolError {
    use tentaflow_s3::Error as E;
    use ProtocolErrorCode as C;
    let (code, reason) = match &e {
        E::NoSuchBucket => (C::NotFound, "no_such_bucket"),
        E::BucketAlreadyExists | E::BucketAlreadyOwnedByYou => (C::Conflict, "bucket_name_taken"),
        E::BucketNotEmpty => (C::Conflict, "bucket_not_empty"),
        E::InvalidBucketName(_) => (C::BadRequest, "bucket_name_invalid"),
        E::MalformedPolicy(_) => (C::BadRequest, "policy_invalid"),
        E::InvalidArgument(_)
        | E::InvalidRequest(_)
        | E::InvalidRetentionPeriod(_)
        | E::MalformedXml(_)
        | E::InvalidTag(_) => (C::BadRequest, "invalid"),
        E::InvalidBucketState(_) => (C::Conflict, "bucket_state"),
        E::AccessDenied(_) => (C::PolicyDenied, "refused_by_settings"),
        E::QuotaExceeded(_) => (C::PolicyDenied, "quota_exceeded"),
        E::WritesPaused => (C::Conflict, "writes_paused"),
        E::OperationAborted(_) | E::Busy(_) => (C::Conflict, "busy"),
        E::NodeUnavailable(_) => (C::NodeUnreachable, "node_unreachable"),
        other => {
            tracing::warn!("s3 dispatch: engine: {other}");
            return match tentaflow_s3::store::meta::unreadable_part(other) {
                Some(part) => ProtocolError::internal("the bucket's settings do not read")
                    .because("settings_unreadable", [("part", part)]),
                None => {
                    ProtocolError::internal("storage engine error").because("internal", NO_PARAMS)
                }
            };
        }
    };
    ProtocolError::new(code, e.to_string()).because(reason, NO_PARAMS)
}

fn not_running(instance_id: &str) -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::AppUnavailable,
        format!("instance {instance_id} is not running on this node"),
    )
    .because("not_running", NO_PARAMS)
}

fn block_on<F: std::future::Future>(f: F) -> Result<F::Output, ProtocolError> {
    let handle =
        tokio::runtime::Handle::try_current().map_err(|_| ProtocolError::internal("no runtime"))?;
    Ok(super::run_sync_handler(|| handle.block_on(f)))
}

/// Engine work on the bucket `row` names, and on no other one that has its
/// name by now.
fn on_bucket<T>(
    row: &repo::DbS3Bucket,
    f: impl std::future::Future<Output = tentaflow_s3::Result<T>>,
) -> Result<T, ProtocolError> {
    block_on(tentaflow_s3::authz::on_bucket(
        &row.bucket,
        &row.bucket_id,
        f,
    ))?
    .map_err(engine_err)
}

tokio::task_local! {
    /// The id of the bucket the request is for, when it says so
    /// ([`S3Payload::BoundRequest`]).
    static MEANT: String;
}

/// `row`, unless the request is for another bucket, one that had the name
/// before. Whoever reads a bucket's row for a request asks this once the
/// caller may know of the bucket.
fn the_one_meant(row: repo::DbS3Bucket) -> Result<repo::DbS3Bucket, ProtocolError> {
    let other = MEANT.try_with(|id| *id != row.bucket_id).unwrap_or(false);
    if other {
        return Err(bucket_gone());
    }
    Ok(row)
}

/// The bucket went (or moved to another node) while its change ran.
fn bucket_gone() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::Conflict,
        "the bucket was deleted in the meantime; nothing was changed",
    )
    .because("no_such_bucket", NO_PARAMS)
}

/// S3 bucket naming rules (general purpose buckets).
fn validate_bucket_name(name: &str) -> Result<(), ProtocolError> {
    let b = name.as_bytes();
    let ok = (3..=63).contains(&b.len())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'.')
        && b[0].is_ascii_alphanumeric()
        && b[b.len() - 1].is_ascii_alphanumeric()
        && !name.contains("..")
        && name.parse::<std::net::Ipv4Addr>().is_err();
    if ok {
        Ok(())
    } else {
        Err(ProtocolError::bad_request("invalid bucket name"))
    }
}

/// What only the node that keeps a bucket can tell about it.
#[derive(Default)]
struct Kept {
    stats: Option<(u64, u64)>,
    used: Option<S3Usage>,
    template: Option<String>,
    unreadable: Option<String>,
    damaged: u64,
}

/// Files that came damaged are shown with their bucket for so long.
const DAMAGED_FOR_MS: i64 = 7 * 86_400_000;

/// Nothing is known of a bucket that goes away meanwhile, or of one of
/// another node.
fn kept_here(instance_id: &str, b: &repo::DbS3Bucket) -> Result<Kept, ProtocolError> {
    use tentaflow_s3::Error as E;
    let run = app::running(instance_id).filter(|_| b.home_node == app::local_node_id());
    let Some(run) = run else {
        return Ok(Kept::default());
    };
    let told = async {
        let mut kept = Kept {
            stats: run
                .engine
                .bucket_stats(&b.bucket)
                .await
                .ok()
                .map(|s| (s.objects, s.bytes)),
            used: usage_in(&run, b).await,
            ..Default::default()
        };
        match run.engine.bucket_settings(&b.bucket).await {
            Ok(settings) => {
                let tags = settings.as_ref().and_then(|(_, c)| c.tags.as_deref());
                kept.template = tags.and_then(app::templates::of_tags);
                let since = chrono::Utc::now().timestamp_millis() - DAMAGED_FOR_MS;
                let damaged = run.engine.damaged_since(&b.bucket, since).await;
                kept.damaged = damaged.unwrap_or_default();
            }
            Err(E::NoSuchBucket | E::Stopped) => {}
            Err(e) => {
                let part = tentaflow_s3::store::meta::unreadable_part(&e);
                kept.unreadable = Some(part.unwrap_or("database").to_string());
            }
        }
        kept
    };
    block_on(tentaflow_s3::authz::on_bucket(
        &b.bucket,
        &b.bucket_id,
        told,
    ))
}

/// What the bucket counts toward its quota on this node.
async fn usage_in(run: &app::Running, b: &repo::DbS3Bucket) -> Option<S3Usage> {
    let used = run.engine.bucket_usage(&b.bucket);
    let used = tentaflow_s3::authz::on_bucket(&b.bucket, &b.bucket_id, used);
    let (bytes, objects) = used.await.ok()?;
    Some(S3Usage { bytes, objects })
}

fn quota_of(b: &repo::DbS3Bucket) -> S3QuotaLimits {
    S3QuotaLimits {
        bytes: b.quota_bytes.and_then(|v| u64::try_from(v).ok()),
        objects: b.quota_objects.and_then(|v| u64::try_from(v).ok()),
    }
}

fn bucket_info(b: &repo::DbS3Bucket, kept: Kept) -> S3BucketInfo {
    S3BucketInfo {
        name: b.bucket.clone(),
        bucket_id: b.bucket_id.clone(),
        owner: b.owner_subject(),
        created_at_ms: b.created_at,
        objects: kept.stats.map(|s| s.0),
        bytes: kept.stats.map(|s| s.1),
        used: kept.used,
        template: kept.template,
        unreadable: kept.unreadable,
        compliance_archive: b.compliance_archive,
        project_id: b.project_id.clone(),
        quota: quota_of(b),
        home_node: b.home_node.clone(),
        versioning: b.versioning.clone(),
        object_lock: b.object_lock_enabled,
        damaged: kept.damaged,
    }
}

/// The caller as the principal of a configuration change (bucket audit).
fn caller_principal(ctx: &HandlerContext) -> Result<tentaflow_s3::Principal, ProtocolError> {
    Ok(tentaflow_s3::Principal {
        access_key: String::new(),
        owner_id: format!("user:{}", user_id(ctx)?),
        display_name: String::new(),
        tenant: Some(org_of(ctx)?.to_string()),
        ..Default::default()
    })
}

/// The organization the request acts in.
fn org_of(ctx: &HandlerContext) -> Result<&str, ProtocolError> {
    ctx.org_context
        .as_ref()
        .map(|o| o.org_id.as_str())
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::PolicyDenied, "no organization"))
}

fn no_such_key() -> ProtocolError {
    ProtocolError::not_found("no such key").because("no_such_access_key", NO_PARAMS)
}

fn other_organization(message: &str) -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::PolicyDenied, message)
        .because("other_organization", NO_PARAMS)
}

fn key_of_instance(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
) -> Result<repo::DbS3AccessKey, ProtocolError> {
    repo::s3_key_get(&ctx.state.db, access_key_id)
        .map_err(db_err)?
        // The key of a console session is nobody's to manage.
        .filter(|k| k.instance_id == instance_id && k.kind != app::console::KIND)
        .ok_or_else(no_such_key)
}

/// The caller may manage this key: their own, or any key with `s3.keys` and
/// `s3.admin`.
fn require_key_owner(
    ctx: &HandlerContext,
    instance_id: &str,
    key: &repo::DbS3AccessKey,
) -> Result<(), ProtocolError> {
    require_own_keys(ctx, instance_id)?;
    // A key of another organization is never managed from this one, not by
    // its `s3.admin` either (audit S3-6-3 N23; owner decision P16).
    if key.org_id != org_of(ctx)? {
        return Err(other_organization(
            "the key belongs to another organization",
        ));
    }
    let me = user_id(ctx)?;
    if key.kind != "service" && key.user_id.as_deref() == Some(me) {
        return Ok(());
    }
    require(ctx, instance_id, "s3.keys")?;
    require(ctx, instance_id, "s3.admin")?;
    // The programs of the tables would lose their files, or not learn of a
    // new secret.
    let tables = repository::tables::tables_settings(&ctx.state.db).map_err(db_err)?;
    if tables.is_some_and(|t| t.keys.contains(&key.access_key_id)) {
        return Err(of_the_tables());
    }
    Ok(())
}

/// What belongs to "Tabele i zapytania" changes only with that app.
fn of_the_tables() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        "it belongs to the tables and changes only with that app",
    )
    .because("tables_bucket", NO_PARAMS)
}

/// Refuses a change of the bucket that keeps the tables: whoever could give
/// rights to it or delete a file there would go around the rights to the
/// tables, or break them.
fn require_no_tables(ctx: &HandlerContext, row: &repo::DbS3Bucket) -> Result<(), ProtocolError> {
    match repository::tables::tables_in(&ctx.state.db, row).map_err(db_err)? {
        Some(_) => Err(of_the_tables()),
        None => Ok(()),
    }
}

/// The node's settings cipher (the one the instance's lifecycle hooks get).
fn cipher(
    ctx: &HandlerContext,
) -> Result<std::sync::Arc<crate::crypto::SettingsCipher>, ProtocolError> {
    Ok(ctx.state.settings_cipher.clone())
}

// ---- instance on this node ----------------------------------------------------

/// The nodes this one has a connection to now.
fn connected_nodes(ctx: &HandlerContext) -> Result<Vec<String>, ProtocolError> {
    match ctx.state.quic_mesh.clone() {
        Some(mesh) => block_on(async move { mesh.connected_peers().await }),
        None => Ok(Vec::new()),
    }
}

/// Sends the secrets this node holds to the peers that may have them at once
/// instead of with the next round.
fn push_to_peers(ctx: &HandlerContext) -> Result<(), ProtocolError> {
    let Some(mesh) = ctx.state.quic_mesh.clone() else {
        return Ok(());
    };
    block_on(async move {
        tokio::spawn(async move { mesh.push_shared_secrets_to_trusted(None).await });
    })
}

fn node_status(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let node_id = app::local_node_id();
    let settings = app::node_settings(&ctx.state.db, instance_id, &node_id).map_err(db_err)?;
    let run = app::running(instance_id);
    let (unreadable_settings, volume_orphans, volume_foreign) = match &run {
        Some(r) => {
            // Ids only: no orphan's database is opened for a status (review
            // S3-6-3 D6).
            let scan = block_on(r.engine.scan_ids())?.map_err(engine_err)?;
            (
                block_on(r.engine.unreadable_settings())?
                    .map_err(engine_err)?
                    .into_iter()
                    .map(|(bucket, reason)| S3UnreadableSettings { bucket, reason })
                    .collect(),
                Some(scan.orphans.len() as u64),
                scan.foreign,
            )
        }
        None => (Vec::new(), None, Vec::new()),
    };
    let hosts = hosts::hosts(ctx, instance_id)?;
    // Owner decision P20: what the S3 API refuses, for a platform
    // administrator to clean up.
    let (foreign_org_keys, foreign_org_buckets) =
        if super::SessionAuthKind::Admin.session_satisfies(&ctx.session) {
            let entry = |(name, org_id): (String, String)| S3ForeignOrgEntry { name, org_id };
            let (keys, buckets) =
                repo::s3_foreign_org_entries(&ctx.state.db, instance_id).map_err(db_err)?;
            (
                keys.into_iter().map(entry).collect(),
                buckets.into_iter().map(entry).collect(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
    Ok(S3Payload::NodeStatusResponse {
        instance_id: instance_id.to_string(),
        node_id,
        settings,
        running: run.is_some(),
        error: app::last_error(instance_id),
        endpoint: run.as_ref().map(|r| r.endpoint.clone()),
        plain_endpoint: run.as_ref().and_then(|r| r.plain_endpoint.clone()),
        access_log_pending: run.as_ref().map_or(0, |r| {
            r.log
                .counters
                .pending
                .load(std::sync::atomic::Ordering::Relaxed) as u64
        }),
        unreadable_settings,
        volume_orphans,
        hosts,
        volume_foreign,
        foreign_org_keys,
        foreign_org_buckets,
    })
}

fn access_log_verify(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let path = run.log.path().to_path_buf();
    let (batches, broken) = super::run_sync_handler(|| {
        run.log.flush();
        app::access_log::verify_file(&path)
    })
    .map_err(db_err)?;
    use app::access_log::ChainBreak;
    let broken_batch = broken.map(|b| match b {
        ChainBreak::Link { batch_id } | ChainBreak::Content { batch_id } => batch_id,
    });
    Ok(S3Payload::AccessLogVerifyResponse {
        instance_id: instance_id.to_string(),
        batches,
        intact: broken_batch.is_none(),
        broken_batch,
    })
}

// ---- buckets ------------------------------------------------------------------

fn bucket_list(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.read")?;
    let all = has(ctx, instance_id, "s3.admin");
    let mine = format!("user:{}", user_id(ctx)?);
    let org = org_of(ctx)?;
    // Buckets another organization's member made before an instance had
    // one organization (owner decision P16) stay out of this one's view.
    let rows = repo::s3_bucket_list(&ctx.state.db, instance_id)
        .map_err(db_err)?
        .into_iter()
        .filter(|b| b.org_id == org && (all || b.owner_subject() == mine))
        .collect();
    // Each node tells of its own: their sizes are in their databases only.
    let told = rights::everywhere(
        ctx,
        instance_id,
        rows,
        S3Payload::BucketListRequest {
            instance_id: instance_id.to_string(),
        },
        |_, rows| {
            rows.iter()
                .map(|b| Ok(bucket_info(b, kept_here(instance_id, b)?)))
                .collect::<Result<Vec<_>, ProtocolError>>()
        },
        |p| match p {
            S3Payload::BucketListResponse { buckets, .. } => Some(buckets),
            _ => None,
        },
    )?;
    let mut buckets: Vec<_> = told.parts.into_iter().flatten().collect();
    let silent = told.silent.iter().map(|b| bucket_info(b, Kept::default()));
    buckets.extend(silent);
    buckets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(S3Payload::BucketListResponse {
        instance_id: instance_id.to_string(),
        buckets,
        away: told.away,
    })
}

/// How a new bucket keeps its files.
struct Keeping<'a> {
    versioning: bool,
    object_lock: bool,
    default_retention: Option<&'a S3DefaultRetention>,
}

fn bucket_create(
    ctx: &HandlerContext,
    instance_id: &str,
    name: &str,
    owner_access_key_id: Option<&str>,
    keeping: &Keeping<'_>,
) -> Result<S3Payload, ProtocolError> {
    use tentaflow_s3::store::lock::{LockMode, Versioning};
    require(ctx, instance_id, "s3.admin")?;
    validate_bucket_name(name)?;
    let retention = keeping
        .default_retention
        .map(settings::default_retention)
        .transpose()?;
    if retention.is_some() && !keeping.object_lock {
        return Err(objects::refuse("lock_off", []));
    }
    // COMPLIANCE is for a bucket marked as an archive, and none is at birth.
    if retention.is_some_and(|d| d.mode == LockMode::Compliance) {
        return Err(objects::refuse("archive_only", []));
    }
    let (owner_id, tenant) = match owner_access_key_id {
        Some(akid) => {
            let key = key_of_instance(ctx, instance_id, akid)?;
            if key.kind != "service" {
                return Err(ProtocolError::bad_request(
                    "a bucket can be given only to a service key",
                )
                .because("invalid", [("field", "owner_access_key_id")]));
            }
            (key.subject(), key.org_id)
        }
        None => (format!("user:{}", user_id(ctx)?), org_of(ctx)?.to_string()),
    };
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = tentaflow_s3::Principal {
        access_key: String::new(),
        owner_id,
        display_name: String::new(),
        tenant: Some(tenant),
        ..Default::default()
    };
    let record = block_on(
        run.engine
            .create_bucket(name, &principal, keeping.object_lock),
    )?
    .map_err(engine_err)?;
    let caller = caller_principal(ctx)?;
    let kept = async {
        if keeping.versioning && !keeping.object_lock {
            run.engine
                .put_bucket_versioning(name, Versioning::Enabled, Some(&caller))
                .await?;
        }
        if retention.is_some() {
            run.engine
                .put_object_lock_config(name, retention, Some(&caller))
                .await?;
        }
        Ok(())
    };
    let kept = tentaflow_s3::authz::on_bucket(name, &record.bucket_id, kept);
    if let Err(e) = block_on(kept)? {
        // Files would come to a bucket that keeps them less than asked for.
        discard_new_bucket(instance_id, name, &record.bucket_id);
        return Err(engine_err(e));
    }
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, &record.name)
        .map_err(db_err)?
        .filter(|b| b.bucket_id == record.bucket_id)
        .ok_or_else(bucket_gone)?;
    Ok(S3Payload::BucketCreateResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket_info(&row, kept_here(instance_id, &row)?),
    })
}

/// Removes a bucket whose setup failed; it is still empty.
fn discard_new_bucket(instance_id: &str, name: &str, bucket_id: &str) {
    if let Some(run) = app::running(instance_id) {
        let gone = run.engine.delete_bucket(name);
        if let Ok(Err(e)) = block_on(tentaflow_s3::authz::on_bucket(name, bucket_id, gone)) {
            tracing::warn!("s3 {name}: cleanup after a failed setup: {e}");
        }
    }
}

/// A bucket only an administrator of the instance may act on: of the
/// caller's own organization, as everywhere ([`require_bucket_admin`]).
fn require_instance_bucket(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<repo::DbS3Bucket, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    require_bucket_admin(ctx, instance_id, bucket)
}

/// [`require_instance_bucket`] for a change made here: only the node that
/// keeps the bucket makes it.
fn instance_bucket_here(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<repo::DbS3Bucket, ProtocolError> {
    let row = require_instance_bucket(ctx, instance_id, bucket)?;
    if row.home_node != app::local_node_id() {
        return Err(objects::refuse("no_such_bucket", []));
    }
    Ok(row)
}

fn bucket_delete(
    ctx: &HandlerContext,
    instance_id: &str,
    name: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = instance_bucket_here(ctx, instance_id, name)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    on_bucket(&row, run.engine.delete_bucket(name))?;
    Ok(S3Payload::BucketDeleteResponse {
        instance_id: instance_id.to_string(),
    })
}

// ---- keys ---------------------------------------------------------------------

fn key_list(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require_own_keys(ctx, instance_id)?;
    let all = has(ctx, instance_id, "s3.admin");
    let me = user_id(ctx)?;
    let org = org_of(ctx)?;
    let keys = repo::s3_key_list(&ctx.state.db, instance_id)
        .map_err(db_err)?
        .iter()
        .filter(|k| k.org_id == org && k.kind != app::console::KIND)
        .filter(|k| all || (k.kind != "service" && k.user_id.as_deref() == Some(me)))
        .map(keys::to_info)
        .collect();
    Ok(S3Payload::KeyListResponse {
        instance_id: instance_id.to_string(),
        keys,
    })
}

/// What was wrong with the key, as the screen says it.
fn key_err(e: anyhow::Error) -> ProtocolError {
    use app::keys::KeyError as K;
    if let Some(repo::BucketGone(bucket)) = e.downcast_ref() {
        return ProtocolError::not_found("no such bucket")
            .because("no_such_bucket", [("bucket", bucket)]);
    }
    let Some(k) = e.downcast_ref::<K>() else {
        return db_err(e);
    };
    match k {
        K::Invalid(field) => {
            ProtocolError::bad_request(k.to_string()).because("invalid", [("field", *field)])
        }
        K::PastProjectEnd(until) => ProtocolError::bad_request(k.to_string())
            .because("past_project_end", [("until_ms", until.to_string())]),
        K::Unknown => no_such_key(),
        K::Inactive => ProtocolError::new(ProtocolErrorCode::Conflict, k.to_string())
            .because("key_inactive", NO_PARAMS),
        K::Changed => ProtocolError::new(ProtocolErrorCode::Conflict, k.to_string())
            .because("key_changed", NO_PARAMS),
    }
}

/// The end of the person's part in the project, the last day of their
/// project keys; refused when it is over.
fn project_end(project: &str, user: &str) -> Result<Option<i64>, ProtocolError> {
    crate::s3::platform::project_membership(project, user)
        .map_err(db_err)?
        .ok_or_else(|| {
            ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "the key's person is not an active member of the project",
            )
            .because("not_in_project", NO_PARAMS)
        })
}

fn key_create(
    ctx: &HandlerContext,
    instance_id: &str,
    spec: &tentaflow_protocol::s3::S3KeySpec,
    grants: &[S3KeyGrant],
) -> Result<S3Payload, ProtocolError> {
    let me = user_id(ctx)?;
    let mut spec = spec.clone();
    match spec.kind.as_str() {
        "service" => {
            require(ctx, instance_id, "s3.keys")?;
            require(ctx, instance_id, "s3.admin")?;
        }
        "project" => {
            require_own_keys(ctx, instance_id)?;
            let project = spec.project_id.as_deref().unwrap_or_default();
            let end = project_end(project, me)?;
            spec.expires_at_ms = keys::key_end(spec.expires_at_ms, end, "expires_at_ms")
                .map_err(|e| key_err(e.into()))?;
        }
        _ => require_own_keys(ctx, instance_id)?,
    }
    let rights = key_rights(ctx, instance_id, &spec.kind, grants)?;
    let cipher = cipher(ctx)?;
    let node = app::local_node_id();
    // The key acts in the caller's organization: the buckets it creates and
    // the same-organization checks (audit S3-6-2 N19, P11) follow it.
    let (row, secret) = keys::create(
        &ctx.state.db,
        &cipher,
        instance_id,
        org_of(ctx)?,
        &spec,
        &rights,
        (spec.kind != "service").then_some(me),
        me,
        Some(&node),
    )
    .map_err(key_err)?;
    push_to_peers(ctx)?;
    Ok(S3Payload::KeyCreateResponse {
        instance_id: instance_id.to_string(),
        key: keys::to_info(&row),
        secret: tentaflow_protocol::s3::S3Secret(secret.to_string()),
    })
}

/// The rights a new service key starts with. Giving them needs the same as
/// an entry of each bucket's access list.
fn key_rights(
    ctx: &HandlerContext,
    instance_id: &str,
    kind: &str,
    grants: &[S3KeyGrant],
) -> Result<Vec<repo::KeyRight>, ProtocolError> {
    let wrong = || objects::refuse("invalid", [("field", "grants".to_string())]);
    if kind != "service" && !grants.is_empty() {
        return Err(wrong());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for g in grants {
        let known = |a: &String| matches!(a.as_str(), "read" | "write" | "admin");
        if g.actions.is_empty() || !g.actions.iter().all(known) || !seen.insert(&g.bucket) {
            return Err(wrong());
        }
        let row = require_bucket_admin(ctx, instance_id, &g.bucket).map_err(|e| {
            let reason = e.reason.clone().unwrap_or_default();
            let mut params = reason.params;
            params.insert("bucket".into(), g.bucket.clone());
            e.because(&reason.code, params)
        })?;
        require_no_tables(ctx, &row)?;
        out.push(repo::KeyRight {
            bucket: row.bucket,
            bucket_id: row.bucket_id,
            actions: g.actions.clone(),
        });
    }
    Ok(out)
}

fn key_rotate(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
    overlap_secs: u32,
    revoke_sessions: bool,
    new_expires_at_ms: Option<i64>,
) -> Result<S3Payload, ProtocolError> {
    let old = key_of_instance(ctx, instance_id, access_key_id)?;
    require_key_owner(ctx, instance_id, &old)?;
    let me = user_id(ctx)?;
    if overlap_secs > keys::MAX_ROTATION_OVERLAP_SECS {
        return Err(key_err(keys::KeyError::Invalid("overlap_secs").into()));
    }
    let limit = match (old.project_id.as_deref(), old.user_id.as_deref()) {
        (Some(project), Some(user)) => project_end(project, user)?,
        _ => None,
    };
    let end = keys::rotated_end(&old, new_expires_at_ms, limit).map_err(|e| key_err(e.into()))?;
    let cipher = cipher(ctx)?;
    let node = app::local_node_id();
    // A new secret does not end the sessions made with the old one; after a
    // leak they must end too (audit S3-6-2 N14). Revoked first: if the
    // rotation then fails, the sessions are still gone, and the refusal says
    // so.
    if revoke_sessions {
        app::security::revoke_sessions(&ctx.state.db, instance_id, Some(access_key_id), me, &node)
            .map_err(db_err)?;
    }
    let (row, secret, old_end) = keys::rotate(
        &ctx.state.db,
        &cipher,
        &old,
        overlap_secs,
        end,
        me,
        Some(&node),
    )
    .map_err(|e| {
        let e = key_err(e);
        let reason = e.reason.clone().unwrap_or_default();
        e.because(
            reason.code,
            [("sessions_ended", revoke_sessions.to_string())],
        )
    })?;
    push_to_peers(ctx)?;
    Ok(S3Payload::KeyRotateResponse {
        instance_id: instance_id.to_string(),
        key: keys::to_info(&row),
        secret: tentaflow_protocol::s3::S3Secret(secret.to_string()),
        old_expires_at_ms: old_end,
    })
}

fn key_set_status(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
    active: bool,
) -> Result<S3Payload, ProtocolError> {
    let key = key_of_instance(ctx, instance_id, access_key_id)?;
    require_key_owner(ctx, instance_id, &key)?;
    // The owner may switch a key off; switching one on needs `s3.admin`, so
    // an administrator's disable cannot be undone by the key's owner.
    let was_active = key.status == "active";
    if active && !was_active {
        require(ctx, instance_id, "s3.admin")?;
    }
    let node = app::local_node_id();
    // Sessions of a disabled key are refused while it is off (the parent is
    // looked up on every request); revoking them as well keeps a later
    // enable from bringing them back (audit W5). The revocation goes first:
    // a failure between the two writes then leaves the sessions revoked
    // and the key on, never the key off with its sessions waiting for an
    // enable (audit S3-6-2 W8). An enable revokes again: a session issued
    // between that revocation and the disable would otherwise come back
    // with the key (review S3-6-3 W11).
    if !active || !was_active {
        app::security::revoke_sessions(
            &ctx.state.db,
            instance_id,
            Some(access_key_id),
            user_id(ctx)?,
            &node,
        )
        .map_err(db_err)?;
    }
    let changed = repo::s3_key_set_status(
        &ctx.state.db,
        access_key_id,
        active,
        was_active,
        Some(user_id(ctx)?),
        Some(&node),
    )
    .map_err(db_err)?;
    let key = match changed {
        repo::KeyChange::Done(key) => key,
        repo::KeyChange::Unknown => return Err(no_such_key()),
        // Somebody switched it off meanwhile, and it must not come on again.
        repo::KeyChange::Inactive | repo::KeyChange::Changed => {
            return Err(key_err(keys::KeyError::Changed.into()))
        }
    };
    Ok(S3Payload::KeySetStatusResponse {
        instance_id: instance_id.to_string(),
        key: keys::to_info(&key),
    })
}

fn key_delete(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
) -> Result<S3Payload, ProtocolError> {
    let key = key_of_instance(ctx, instance_id, access_key_id)?;
    require_key_owner(ctx, instance_id, &key)?;
    let node = app::local_node_id();
    repo::s3_key_delete(
        &ctx.state.db,
        access_key_id,
        Some(user_id(ctx)?),
        Some(&node),
    )
    .map_err(db_err)?
    .ok_or_else(no_such_key)?;
    Ok(S3Payload::KeyDeleteResponse {
        instance_id: instance_id.to_string(),
    })
}

// ---- bucket ACL -----------------------------------------------------------------

fn require_bucket_admin(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<repo::DbS3Bucket, ProtocolError> {
    let instance_admin = has(ctx, instance_id, "s3.admin");
    if !instance_admin {
        require(ctx, instance_id, "s3.keys")?;
    }
    let refused = || {
        ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only the bucket owner, its ACL admin or an s3.admin may change its ACL",
        )
        .because("not_administrator", NO_PARAMS)
    };
    let row = match repo::s3_bucket_get(&ctx.state.db, instance_id, bucket).map_err(db_err)? {
        Some(row) => row,
        None if instance_admin => return Err(objects::refuse("no_such_bucket", [])),
        // Whoever has no rights on a bucket is not told whether it exists.
        None => return Err(refused()),
    };
    // `s3.admin` administers the buckets of its own organization; an
    // instance may serve several (audit S3-6-2 N19).
    if instance_admin && row.org_id == org_of(ctx)? {
        return the_one_meant(row);
    }
    require(ctx, instance_id, "s3.keys")?;
    if administers_by_acl(ctx, instance_id, &row)? {
        the_one_meant(row)
    } else {
        Err(refused())
    }
}

/// The bucket's administrators are the same people as in the S3 API
/// (owner decision P18, review S3-6-3 W12): its owner, and a user with an
/// effective ACL `admin` on it. An ACL deny row stops both.
fn administers_by_acl(
    ctx: &HandlerContext,
    instance_id: &str,
    row: &repo::DbS3Bucket,
) -> Result<bool, ProtocolError> {
    let me = user_id(ctx)?;
    Ok(match bucket_acl(ctx, instance_id, row, "admin", me)? {
        Some(said) => said,
        None => row.owner_subject() == format!("user:{me}"),
    })
}

/// [`require_bucket_admin`] as an answer, for a bucket of the caller's
/// organization.
fn administers(
    ctx: &HandlerContext,
    instance_id: &str,
    row: &repo::DbS3Bucket,
) -> Result<bool, ProtocolError> {
    Ok(has(ctx, instance_id, "s3.admin")
        || (has(ctx, instance_id, "s3.keys") && administers_by_acl(ctx, instance_id, row)?))
}

/// What the access list says about a user doing `action` to the bucket;
/// `None` when it says nothing.
fn bucket_acl(
    ctx: &HandlerContext,
    instance_id: &str,
    row: &repo::DbS3Bucket,
    action: &str,
    user: &str,
) -> Result<Option<bool>, ProtocolError> {
    let conn = ctx.state.db.read().map_err(|e| db_err(e.into()))?;
    repository::resource_permissions::rule(
        &conn,
        repo::S3_BUCKET_ACL_TYPE,
        &repo::acl_resource_id(instance_id, &row.bucket_id),
        action,
        crate::auth::actor::ActorKind::User,
        user,
    )
    .map_err(db_err)
}

/// `resource_permissions` subject of a grant: a key grant is stored for the
/// service identity (its API key), so rotation keeps it.
fn acl_subject(
    ctx: &HandlerContext,
    instance_id: &str,
    subject_type: &str,
    subject_id: &str,
) -> Result<(&'static str, String), ProtocolError> {
    match subject_type {
        "user" if !subject_id.is_empty() => Ok(("user", subject_id.to_string())),
        "group" if !subject_id.is_empty() => Ok(("group", subject_id.to_string())),
        "key" => {
            let key = key_of_instance(ctx, instance_id, subject_id)?;
            match (key.kind.as_str(), key.api_key_uid) {
                ("service", Some(uid)) => Ok(("api_key", uid)),
                _ => Err(ProtocolError::bad_request(
                    "only service keys get their own grants; user keys act as their user",
                )),
            }
        }
        _ => Err(ProtocolError::bad_request(
            "subject_type must be user, group or key",
        )),
    }
}

/// The entries as messages carry them: a program by its newest access key.
fn acl_grants<'a>(
    ctx: &HandlerContext,
    instance_id: &str,
    rows: impl IntoIterator<Item = &'a repo::AclRow>,
) -> Result<Vec<S3AclGrant>, ProtocolError> {
    let keys = repo::s3_key_list(&ctx.state.db, instance_id).map_err(db_err)?;
    let grant = |r: &repo::AclRow| {
        let (subject_type, subject_id) = if r.subject_type == "api_key" {
            let akid = keys
                .iter()
                .filter(|k| k.api_key_uid.as_deref() == Some(r.subject_id.as_str()))
                .max_by_key(|k| k.created_at)
                .map_or(&r.subject_id, |k| &k.access_key_id);
            ("key".to_string(), akid.clone())
        } else {
            (r.subject_type.clone(), r.subject_id.clone())
        };
        S3AclGrant {
            subject_type,
            subject_id,
            action: r.action.clone(),
            effect: r.effect.clone(),
        }
    };
    Ok(rows.into_iter().map(grant).collect())
}

fn acl_list(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let rows = repo::s3_acl_rows(&ctx.state.db, instance_id, &row.bucket_id).map_err(db_err)?;
    Ok(S3Payload::AclListResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        grants: acl_grants(ctx, instance_id, &rows)?,
    })
}

/// What an entry of an access list may say.
fn check_grant(grant: &S3AclGrant) -> Result<(), ProtocolError> {
    if !matches!(grant.action.as_str(), "read" | "write" | "admin") {
        return Err(ProtocolError::bad_request(
            "action must be read, write or admin",
        ));
    }
    if !matches!(grant.effect.as_str(), "allow" | "deny") {
        return Err(ProtocolError::bad_request("effect must be allow or deny"));
    }
    Ok(())
}

/// Whether a right may name this person or group: a member of the bucket's
/// organization, or a group with members in it (audit N7). Of anybody else
/// nothing is told, not even whether the id is somebody's; only an
/// administrator of the platform may name a group nobody is in yet.
pub(super) fn in_organization(
    ctx: &HandlerContext,
    org_id: &str,
    subject_type: &str,
    subject_id: &str,
) -> Result<bool, ProtocolError> {
    let db = &ctx.state.db;
    Ok(match subject_type {
        "user" => crate::services::org::repo::get_user_role_in_org(db, subject_id, org_id)
            .map_err(|e| db_err(anyhow::anyhow!("{e}")))?
            .is_some(),
        "group" => {
            let theirs = repository::list_org_groups(db, org_id).map_err(db_err)?;
            // A group nobody is in yet is of no organization. Whoever makes
            // groups, an administrator of the platform, gives it rights first
            // and fills it later.
            let makes_groups = super::SessionAuthKind::Admin.session_satisfies(&ctx.session);
            let new = || -> anyhow::Result<bool> {
                Ok(repository::get_group_by_id(db, subject_id)?.is_some()
                    && repository::list_group_members(db, subject_id)?.is_empty())
            };
            theirs.iter().any(|g| g.id == subject_id) || (makes_groups && new().map_err(db_err)?)
        }
        _ => true,
    })
}

fn acl_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    grant: &S3AclGrant,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    check_grant(grant)?;
    let (stype, sid) = acl_subject(ctx, instance_id, &grant.subject_type, &grant.subject_id)?;
    if !in_organization(ctx, &row.org_id, stype, &sid)? {
        return Err(ProtocolError::bad_request(
            "no such user or group in the bucket's organization",
        )
        .because("invalid", [("field", "subject_id")]));
    }
    let effect = Some(grant.effect.as_str());
    change_acl(
        ctx,
        instance_id,
        &row,
        "s3.acl.set",
        (stype, &sid),
        &grant.action,
        effect,
    )?;
    Ok(S3Payload::AclSetResponse {
        instance_id: instance_id.to_string(),
    })
}

/// Sets, or removes for `None`, one entry of a bucket's access list.
fn change_acl(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &repo::DbS3Bucket,
    entry: &str,
    (subject_type, subject_id): (&str, &str),
    action: &str,
    effect: Option<&str>,
) -> Result<(), ProtocolError> {
    use repository::access_changes::{change_rule, By, Rule};
    let node_id = app::local_node_id();
    let by = By {
        user_id: Some(user_id(ctx)?),
        node_id: Some(&node_id),
        module: Some(instance_id),
    };
    let rule = Rule {
        resource_type: repo::S3_BUCKET_ACL_TYPE,
        resource_id: &repo::acl_resource_id(instance_id, &bucket.bucket_id),
        subject_type,
        subject_id,
        action: Some(action),
    };
    let about = format!("s3_bucket:{}", bucket.bucket);
    change_rule(&ctx.state.db, by, &[(entry, &about)], &rule, effect).map_err(db_err)?;
    repo::bump_s3_generation();
    Ok(())
}

fn acl_clear(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    subject_type: &str,
    subject_id: &str,
    action: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let (stype, sid) = acl_subject(ctx, instance_id, subject_type, subject_id)?;
    change_acl(
        ctx,
        instance_id,
        &row,
        "s3.acl.clear",
        (stype, &sid),
        action,
        None,
    )?;
    Ok(S3Payload::AclClearResponse {
        instance_id: instance_id.to_string(),
    })
}

/// Plan decision P4: only an administrator of the instance marks a bucket as
/// an archive without personal data (COMPLIANCE allowed). The engine asks the
/// registry on every COMPLIANCE request, so the mark acts at once on every
/// node that has the row.
fn bucket_set_archive(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    archive: bool,
) -> Result<S3Payload, ProtocolError> {
    let row = instance_bucket_here(ctx, instance_id, bucket)?;
    // The bucket database is authoritative for the default retention; the
    // core row only mirrors it (a failed mirror update must not let the mark
    // go while a COMPLIANCE default stays).
    if !archive {
        if let Some(run) = app::running(instance_id) {
            let cfg = on_bucket(&row, run.engine.bucket_config(bucket))?;
            if cfg
                .default_retention
                .is_some_and(|d| d.mode == tentaflow_s3::store::lock::LockMode::Compliance)
            {
                return Err(default_is_compliance());
            }
        }
    }
    let out = repo::s3_bucket_set_archive(
        &ctx.state.db,
        instance_id,
        &row.bucket_id,
        archive,
        Some(user_id(ctx)?),
        &app::local_node_id(),
    )
    .map_err(db_err)?;
    match out {
        repo::ArchiveSet::Done(row) => Ok(S3Payload::BucketSetArchiveResponse {
            instance_id: instance_id.to_string(),
            bucket: bucket_info(&row, kept_here(instance_id, &row)?),
        }),
        repo::ArchiveSet::NoSuchBucket => Err(bucket_gone()),
        repo::ArchiveSet::DefaultIsCompliance => Err(default_is_compliance()),
    }
}

fn default_is_compliance() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::Conflict,
        "the bucket's default retention is COMPLIANCE; change it before clearing the archive mark",
    )
}

// ---- quotas (S3-5) --------------------------------------------------------------

fn bucket_quota_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    limits: Option<S3QuotaLimits>,
    project_id: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = instance_bucket_here(ctx, instance_id, bucket)?;
    if project_id.is_some_and(|p| p.len() > 128) {
        return Err(ProtocolError::bad_request("invalid project id"));
    }
    // Absent keeps the bucket's project, empty clears it.
    let project = project_id.map(|p| (!p.is_empty()).then_some(p));
    let row = repo::s3_bucket_set_quota(
        &ctx.state.db,
        instance_id,
        &row.bucket_id,
        limits.map(|l| (l.bytes, l.objects)),
        project,
        Some(user_id(ctx)?),
        &app::local_node_id(),
    )
    .map_err(db_err)?
    .ok_or_else(bucket_gone)?;
    Ok(S3Payload::BucketQuotaSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket_info(&row, kept_here(instance_id, &row)?),
    })
}

/// Usage of a set of buckets on this node (`None` when not running here).
fn usage_of(
    instance_id: &str,
    buckets: &[&repo::DbS3Bucket],
) -> Result<Option<S3Usage>, ProtocolError> {
    let Some(run) = app::running(instance_id) else {
        return Ok(None);
    };
    let node = app::local_node_id();
    let mut total = S3Usage::default();
    for b in buckets.iter().filter(|b| b.home_node == node) {
        if let Some(used) = block_on(usage_in(&run, b))? {
            total.bytes += used.bytes;
            total.objects += used.objects;
        }
    }
    Ok(Some(total))
}

fn quota_info(
    instance_id: &str,
    scope: String,
    limits: S3QuotaLimits,
    buckets: &[&repo::DbS3Bucket],
) -> Result<S3QuotaInfo, ProtocolError> {
    let used = usage_of(instance_id, buckets)?;
    Ok(S3QuotaInfo {
        scope,
        limits,
        used_bytes: used.map(|u| u.bytes),
        used_objects: used.map(|u| u.objects),
    })
}

fn quota_set(
    ctx: &HandlerContext,
    instance_id: &str,
    scope: &str,
    limits: S3QuotaLimits,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    app::quota::set(
        &ctx.state.db,
        instance_id,
        scope,
        app::quota::to_engine(limits),
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    let rows = repo::s3_bucket_list(&ctx.state.db, instance_id).map_err(db_err)?;
    let covered: Vec<&repo::DbS3Bucket> = match scope.strip_prefix(app::quota::PROJECT_SCOPE_PREFIX)
    {
        Some(p) => rows
            .iter()
            .filter(|b| b.project_id.as_deref() == Some(p))
            .collect(),
        None => rows.iter().collect(),
    };
    Ok(S3Payload::QuotaSetResponse {
        instance_id: instance_id.to_string(),
        quota: quota_info(instance_id, scope.to_string(), limits, &covered)?,
    })
}

fn quota_list(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.read")?;
    let rows = repo::s3_bucket_list(&ctx.state.db, instance_id).map_err(db_err)?;
    let mut quotas = Vec::new();
    for (scope, limits) in app::quota::list(&ctx.state.db, instance_id).map_err(db_err)? {
        let covered: Vec<&repo::DbS3Bucket> =
            match scope.strip_prefix(app::quota::PROJECT_SCOPE_PREFIX) {
                Some(p) => rows
                    .iter()
                    .filter(|b| b.project_id.as_deref() == Some(p))
                    .collect(),
                None => rows.iter().collect(),
            };
        quotas.push(quota_info(
            instance_id,
            scope,
            app::quota::to_wire(limits),
            &covered,
        )?);
    }
    let org = org_of(ctx)?;
    for b in rows
        .iter()
        .filter(|b| b.org_id == org && (b.quota_bytes.is_some() || b.quota_objects.is_some()))
    {
        quotas.push(quota_info(
            instance_id,
            format!("bucket:{}", b.bucket),
            quota_of(b),
            &[b],
        )?);
    }
    Ok(S3Payload::QuotaListResponse {
        instance_id: instance_id.to_string(),
        quotas,
    })
}

// ---- object events to TentaBus (S3-5) -------------------------------------------

fn bucket_events_get(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    // The topic and how far behind it is are the bucket's administrators'
    // business, not everybody's who may read something of the instance.
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let cfg = on_bucket(&row, run.engine.bucket_config(bucket))?;
    let pending = on_bucket(&row, run.engine.pending_event_count(bucket))?;
    Ok(S3Payload::BucketEventsGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        events: cfg.events.as_ref().and_then(app::events::to_wire),
        status: run.events.status(bucket, pending),
    })
}

/// Events publish as the caller, so the caller must be allowed to produce to
/// the topic now (the bus checks it again on every publish).
fn bucket_events_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    events: Option<&S3BucketEvents>,
) -> Result<S3Payload, ProtocolError> {
    let row = instance_bucket_here(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let config = match events {
        None => None,
        Some(e) => {
            if !e.created && !e.removed {
                return Err(ProtocolError::bad_request(
                    "choose created, removed or both",
                ));
            }
            let target = app::events::Target {
                bus_instance_id: e.bus_instance_id.clone(),
                topic: e.topic.clone(),
                actor: user_id(ctx)?.to_string(),
                actor_kind: "user".into(),
            };
            let bctx = app::events::call_context(&target, instance_id)
                .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
            let svc = crate::bus::instance(&bctx.instance_id).ok_or_else(|| {
                ProtocolError::new(
                    ProtocolErrorCode::AppUnavailable,
                    "the TentaBus instance does not run on this node",
                )
            })?;
            let (_, produce, _) = svc.topic_access(&bctx, &e.topic);
            if !produce {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::PolicyDenied,
                    "the caller may not publish to that topic",
                ));
            }
            Some(app::events::to_config(e, &target))
        }
    };
    let principal = caller_principal(ctx)?;
    on_bucket(
        &row,
        run.engine
            .put_bucket_events(bucket, config, Some(&principal)),
    )?;
    // The bucket database is the source of truth; the core keeps no copy of
    // the target, so the change is audited here.
    let details = match events {
        None => "off".to_string(),
        Some(e) => serde_json::json!({
            "bus_instance_id": e.bus_instance_id,
            "topic": e.topic,
            "created": e.created,
            "removed": e.removed,
            "prefix": e.prefix,
            "suffix": e.suffix,
        })
        .to_string(),
    };
    repository::log_audit(
        &ctx.state.db,
        Some(user_id(ctx)?),
        Some(instance_id),
        "s3.bucket.events",
        Some(&format!("s3_bucket:{bucket}")),
        Some(&details),
        None,
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?;
    run.events.watch(bucket);
    Ok(S3Payload::BucketEventsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
    })
}

// ---- write pause, lifecycle (S3-5) ----------------------------------------------

fn quiesce(
    ctx: &HandlerContext,
    instance_id: &str,
    hold_secs: u32,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let me = user_id(ctx)?.to_string();
    let resumes_at_ms = block_on(app::quiesce(&ctx.state.db, instance_id, hold_secs, &me))?
        .map_err(|e| ProtocolError::new(ProtocolErrorCode::Conflict, format!("{e:#}")))?;
    Ok(S3Payload::QuiesceResponse {
        instance_id: instance_id.to_string(),
        resumes_at_ms,
    })
}

fn resume(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let was_paused = app::resume(&ctx.state.db, instance_id, user_id(ctx)?)
        .map_err(|_| not_running(instance_id))?;
    Ok(S3Payload::ResumeResponse {
        instance_id: instance_id.to_string(),
        was_paused,
    })
}

fn lifecycle_run(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = instance_bucket_here(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let now = chrono::Utc::now().timestamp_millis();
    let r = on_bucket(&row, run.engine.apply_lifecycle(bucket, now))?;
    Ok(S3Payload::LifecycleRunResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        report: S3LifecycleReport {
            expired: r.expired,
            noncurrent: r.noncurrent,
            expired_delete_markers: r.markers,
            aborted_uploads: r.aborted,
            bytes: r.bytes,
            kept_locked: r.kept_locked,
            interrupted: r.interrupted,
        },
    })
}

// ---- space templates (S3-5, ML 31) ------------------------------------------------

fn space_template_list(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.read")?;
    Ok(S3Payload::SpaceTemplateListResponse {
        instance_id: instance_id.to_string(),
        templates: app::templates::all(),
    })
}

/// A bucket from a template: versioning, lifecycle, tags, quota and project,
/// and the group grant. A failed step removes the (still empty) bucket.
fn space_create(
    ctx: &HandlerContext,
    instance_id: &str,
    spec: &S3SpaceSpec,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let template = app::templates::get(&spec.template)
        .ok_or_else(|| ProtocolError::bad_request("unknown space template"))?;
    if spec
        .project_id
        .as_deref()
        .is_some_and(|p| p.is_empty() || p.len() > 128)
    {
        return Err(ProtocolError::bad_request("invalid project id"));
    }
    if spec.group_id.as_deref().is_some_and(str::is_empty) {
        return Err(ProtocolError::bad_request("invalid group id"));
    }
    let created = bucket_create(
        ctx,
        instance_id,
        &spec.name,
        spec.owner_access_key_id.as_deref(),
        &Keeping {
            versioning: template.versioning,
            object_lock: spec.object_lock,
            default_retention: spec.default_retention.as_ref(),
        },
    )?;
    let S3Payload::BucketCreateResponse { bucket, .. } = created else {
        return Err(ProtocolError::internal("unexpected bucket create reply"));
    };
    match space_setup(ctx, instance_id, spec, &bucket.bucket_id, &template) {
        Ok(row) => Ok(S3Payload::SpaceCreateResponse {
            instance_id: instance_id.to_string(),
            bucket: bucket_info(&row, kept_here(instance_id, &row)?),
        }),
        Err(e) => {
            discard_new_bucket(instance_id, &spec.name, &bucket.bucket_id);
            Err(e)
        }
    }
}

/// Sets up the bucket `bucket_id` just made for the space.
fn space_setup(
    ctx: &HandlerContext,
    instance_id: &str,
    spec: &S3SpaceSpec,
    bucket_id: &str,
    template: &tentaflow_protocol::s3::S3SpaceTemplate,
) -> Result<repo::DbS3Bucket, ProtocolError> {
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = caller_principal(ctx)?;
    let e = &run.engine;
    let name = spec.name.as_str();
    block_on(tentaflow_s3::authz::on_bucket(name, bucket_id, async {
        e.put_bucket_lifecycle(
            name,
            Some(app::templates::lifecycle(template)),
            Some(&principal),
        )
        .await?;
        e.put_bucket_tags(name, Some(template.tags.clone()), Some(&principal))
            .await
    }))?
    .map_err(engine_err)?;
    let quota = match spec.quota_bytes {
        Some(0) => None,
        Some(q) => Some(q),
        None => template.quota_bytes,
    };
    let row = repo::s3_bucket_set_quota(
        &ctx.state.db,
        instance_id,
        bucket_id,
        Some((quota, None)),
        Some(spec.project_id.as_deref()),
        Some(user_id(ctx)?),
        &app::local_node_id(),
    )
    .map_err(db_err)?
    .ok_or_else(bucket_gone)?;
    if let Some(group) = &spec.group_id {
        for action in ["read", "write"] {
            acl_set(
                ctx,
                instance_id,
                name,
                &S3AclGrant {
                    subject_type: "group".into(),
                    subject_id: group.clone(),
                    action: action.into(),
                    effect: "allow".into(),
                },
            )?;
        }
    }
    Ok(row)
}

// ---- security (S3-6) --------------------------------------------------------------

fn pab_to_wire(p: tentaflow_s3::store::security::PublicAccessBlock) -> S3PublicAccessBlock {
    S3PublicAccessBlock {
        block_public_acls: p.block_public_acls,
        ignore_public_acls: p.ignore_public_acls,
        block_public_policy: p.block_public_policy,
        restrict_public_buckets: p.restrict_public_buckets,
    }
}

fn pab_from_wire(p: S3PublicAccessBlock) -> tentaflow_s3::store::security::PublicAccessBlock {
    tentaflow_s3::store::security::PublicAccessBlock {
        block_public_acls: p.block_public_acls,
        ignore_public_acls: p.ignore_public_acls,
        block_public_policy: p.block_public_policy,
        restrict_public_buckets: p.restrict_public_buckets,
    }
}

fn bucket_security_of(
    run: &app::Running,
    row: &repo::DbS3Bucket,
) -> Result<S3BucketSecurity, ProtocolError> {
    use tentaflow_s3::store::security::{BucketEncryption, PublicAccessBlock};
    let cfg = on_bucket(row, run.engine.bucket_config(&row.bucket))?;
    let instance_blocks =
        tentaflow_s3::Platform::security(run.platform.as_ref()).block_public_access;
    // Plan decision P10: object names, metadata and tags are stored in plain
    // text, so the console warns when the volume is not known to be encrypted.
    let volume = app::volume_crypt::detect(run.engine.volume().root());
    // The access log (object names, addresses, keys, session names) lives
    // in the instance's data directory under TENTAFLOW_HOME, which the
    // volume's encryption does not cover (audit S3-6-2 N6).
    let data_dir = app::volume_crypt::detect(run.log.path());
    Ok(S3BucketSecurity {
        encryption: match cfg.encryption {
            None => "default",
            Some(BucketEncryption::Aes256) => "sse-s3",
            Some(BucketEncryption::Off) => "none",
        }
        .to_string(),
        policy: cfg.policy.as_ref().map(|p| p.text.clone()),
        policy_is_public: cfg.policy.as_ref().is_some_and(|p| p.parsed.is_public()),
        public_access_block: cfg.public_access_block.map(pab_to_wire),
        effective_public_access_block: pab_to_wire(PublicAccessBlock::effective(
            cfg.public_access_block,
            instance_blocks,
        )),
        volume_encryption: volume.state.as_str().to_string(),
        volume_encryption_detail: Some(volume.detail),
        data_dir_encryption: data_dir.state.as_str().to_string(),
        data_dir_encryption_detail: Some(data_dir.detail),
    })
}

fn bucket_security_get(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    Ok(S3Payload::BucketSecurityGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, &row)?,
    })
}

fn bucket_encryption_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    mode: &str,
) -> Result<S3Payload, ProtocolError> {
    use tentaflow_s3::store::security::BucketEncryption;
    let setting = match mode {
        "default" => None,
        "sse-s3" => Some(BucketEncryption::Aes256),
        "none" => Some(BucketEncryption::Off),
        _ => {
            return Err(ProtocolError::bad_request(
                "mode must be default, sse-s3 or none",
            ))
        }
    };
    let row = if mode == "none" {
        // Switching SSE-S3 off for a bucket lowers protection below the
        // instance default: the same bar as the instance security settings
        // (audit D11).
        super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
        None
    } else {
        Some(require_bucket_admin(ctx, instance_id, bucket)?)
    };
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let row = match row {
        Some(row) => row,
        None => {
            let row = instance_bucket_here(ctx, instance_id, bucket)?;
            of_own_organization(ctx, &row)?;
            row
        }
    };
    let principal = caller_principal(ctx)?;
    on_bucket(
        &row,
        run.engine
            .put_bucket_encryption(bucket, setting, Some(&principal)),
    )?;
    Ok(S3Payload::BucketEncryptionSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, &row)?,
    })
}

/// SSE-S3 is switched off only for a bucket of the caller's own organization:
/// an ACL on a bucket of another one does not make an administrator of the
/// instance one who may lower its protection (audit N8).
fn of_own_organization(ctx: &HandlerContext, row: &repo::DbS3Bucket) -> Result<(), ProtocolError> {
    if row.org_id == org_of(ctx)? {
        return Ok(());
    }
    Err(ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        "only an administrator of the bucket's organization may switch its encryption off",
    )
    .because("not_administrator", NO_PARAMS))
}

/// Only `s3.admin`: the policy administrators who may always repair a
/// policy that locks everyone out (plan §7.4).
fn bucket_policy_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    policy: Option<&str>,
    only_if_unreadable: bool,
) -> Result<S3Payload, ProtocolError> {
    let row = instance_bucket_here(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let who = caller_principal(ctx)?;
    let saved = block_on(tentaflow_s3::authz::on_bucket(
        bucket,
        &row.bucket_id,
        async {
            if only_if_unreadable {
                let repair = run.engine.repair_bucket_policy(bucket, policy, Some(&who));
                return repair.await;
            }
            run.engine
                .put_bucket_policy(bucket, policy, Some(&who))
                .await
        },
    ))?;
    saved.map_err(|e| match e {
        tentaflow_s3::Error::PreconditionFailed => objects::refuse("policy_readable", []),
        e => engine_err(e),
    })?;
    Ok(S3Payload::BucketPolicySetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, &row)?,
    })
}

fn bucket_public_access_block_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    block: Option<S3PublicAccessBlock>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = caller_principal(ctx)?;
    on_bucket(
        &row,
        run.engine
            .put_public_access_block(bucket, block.map(pab_from_wire), Some(&principal)),
    )?;
    Ok(S3Payload::BucketPublicAccessBlockSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, &row)?,
    })
}

fn security_to_wire(s: tentaflow_s3::SecuritySettings) -> S3SecuritySettings {
    S3SecuritySettings {
        block_public_access: s.block_public_access,
        sts_enabled: s.sts_enabled,
        sts_max_session_secs: s.sts_max_session_secs,
        sts_not_before_ms: s.sts_not_before_ms,
    }
}

fn security_get(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let settings = app::security::settings(&ctx.state.db, instance_id).map_err(db_err)?;
    let rows = repo::s3_instance_key_list(&ctx.state.db, Some(instance_id)).map_err(db_err)?;
    let current = |kind: &str| {
        rows.iter()
            .filter(|k| k.kind == kind && k.retired_at.is_none())
            .max_by(|a, b| (a.created_at, &a.key_id).cmp(&(b.created_at, &b.key_id)))
            .map(|k| k.key_id.clone())
    };
    let (kek, sts) = (
        current(app::security::KIND_KEK),
        current(app::security::KIND_STS),
    );
    // Data keys wrapped by each KEK on this node's volume (plan decision P9:
    // a retired KEK with none left may go; one still in use must not).
    let usage = match app::running(instance_id) {
        Some(run) => match block_on(app::security::kek_usage(&run.engine))? {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::warn!("s3 dispatch: data key count of {instance_id}: {e:#}");
                None
            }
        },
        None => None,
    };
    let keys = rows
        .iter()
        // The key of the listing tokens protects nothing an administrator
        // decides about.
        .filter(|k| k.kind != app::security::KIND_TOKEN)
        .map(|k| S3InstanceKeyInfo {
            kind: k.kind.clone(),
            key_id: k.key_id.clone(),
            created_at_ms: k.created_at,
            retired_at_ms: k.retired_at,
            current: Some(&k.key_id)
                == if k.kind == app::security::KIND_KEK {
                    kek.as_ref()
                } else {
                    sts.as_ref()
                },
            data_keys_here: match (&usage, k.kind == app::security::KIND_KEK) {
                (Some(m), true) => Some(m.get(&k.key_id).copied().unwrap_or(0)),
                _ => None,
            },
        })
        .collect();
    Ok(S3Payload::SecurityGetResponse {
        instance_id: instance_id.to_string(),
        settings: security_to_wire(settings),
        keys,
    })
}

fn security_set(
    ctx: &HandlerContext,
    instance_id: &str,
    settings: S3SecuritySettings,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    // `sts_not_before_ms` is not taken from the caller: it moves only when STS
    // is switched or sessions are revoked (audit W5).
    let s = tentaflow_s3::SecuritySettings {
        block_public_access: settings.block_public_access,
        sts_enabled: settings.sts_enabled,
        sts_max_session_secs: settings.sts_max_session_secs,
        ..Default::default()
    };
    let stored = app::security::set_settings(
        &ctx.state.db,
        instance_id,
        &s,
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    Ok(S3Payload::SecuritySetResponse {
        instance_id: instance_id.to_string(),
        settings: security_to_wire(stored),
    })
}

/// A rotation too soon after the previous one is the caller's to retry
/// later; anything else is a storage error.
fn rotation_err(e: anyhow::Error) -> ProtocolError {
    if e.downcast_ref::<app::security::RotationTooSoon>().is_some() {
        ProtocolError::new(ProtocolErrorCode::RateLimited, format!("{e:#}"))
    } else {
        db_err(e)
    }
}

fn kek_rotate(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let cipher = cipher(ctx)?;
    let (kek_id, retired) = app::security::rotate_kek(
        &ctx.state.db,
        &cipher,
        instance_id,
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(rotation_err)?;
    push_to_peers(ctx)?;
    Ok(S3Payload::KekRotateResponse {
        instance_id: instance_id.to_string(),
        kek_id,
        retired,
    })
}

/// A new STS key: every session made with an older one is refused at once
/// (audit W5).
fn sts_rotate(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let cipher = cipher(ctx)?;
    let (sts_key_id, retired) = app::security::rotate_sts(
        &ctx.state.db,
        &cipher,
        instance_id,
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(rotation_err)?;
    push_to_peers(ctx)?;
    Ok(S3Payload::StsRotateResponse {
        instance_id: instance_id.to_string(),
        sts_key_id,
        retired,
    })
}

/// Ends the STS sessions issued until now: those of one parent key, or all
/// of the instance (audit W5). Ending the sessions of one key is a
/// protective act its owner may take (or `s3.admin`), for example after the
/// secret leaked (audit S3-6-2 N14); ending all of them stays with the
/// administrator of the organization.
fn sts_revoke(
    ctx: &HandlerContext,
    instance_id: &str,
    parent: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    match parent {
        Some(akid) => {
            let key = key_of_instance(ctx, instance_id, akid)?;
            require_key_owner(ctx, instance_id, &key)?;
        }
        None => {
            super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
        }
    }
    let revoked_before_ms = app::security::revoke_sessions(
        &ctx.state.db,
        instance_id,
        parent,
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(db_err)?;
    Ok(S3Payload::StsRevokeResponse {
        instance_id: instance_id.to_string(),
        parent_access_key_id: parent.map(str::to_string),
        revoked_before_ms,
    })
}

/// Every KEK of the instance sealed with the passphrase (plan decisions P9,
/// P15: no STS key). The answer is marked sensitive: it is never logged.
fn key_bundle_export(
    ctx: &HandlerContext,
    instance_id: &str,
    passphrase: &tentaflow_protocol::s3::S3Secret,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let cipher = cipher(ctx)?;
    let me = user_id(ctx)?;
    // The KDF takes a second or more: off the worker's queue.
    let (bundle, key_ids) = super::run_sync_handler(|| {
        app::key_bundle::export(
            &ctx.state.db,
            &cipher,
            instance_id,
            passphrase.expose(),
            "s3.keys.export",
            me,
            &app::local_node_id(),
        )
    })
    .map_err(bundle_err)?;
    Ok(S3Payload::KeyBundleExportResponse {
        instance_id: instance_id.to_string(),
        bundle,
        key_ids,
    })
}

/// Restores the keys of a bundle into this instance (plan decision P9).
fn key_bundle_import(
    ctx: &HandlerContext,
    instance_id: &str,
    bundle: &str,
    passphrase: &tentaflow_protocol::s3::S3Secret,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let cipher = cipher(ctx)?;
    let me = user_id(ctx)?;
    let report = super::run_sync_handler(|| {
        app::key_bundle::import(
            &ctx.state.db,
            &cipher,
            instance_id,
            bundle,
            passphrase.expose(),
            me,
            &app::local_node_id(),
        )
    })
    .map_err(bundle_err)?;
    if let Some(run) = app::running(instance_id) {
        run.rewrap.notify_one();
    }
    Ok(S3Payload::KeyBundleImportResponse {
        instance_id: instance_id.to_string(),
        source_instance_id: report.source_instance_id,
        imported: report.imported,
        replaced: report.replaced,
        already_present: report.already_present,
        ignored_sts: report.ignored_sts,
        sts_key_id: report.sts_key_id,
    })
}

// ---- volume and removed instances (owner decisions P12-P14) --------------------

/// A typed confirmation must repeat `expected` exactly.
fn confirmed(confirm: &str, expected: &str, what: &str) -> Result<(), ProtocolError> {
    if confirm == expected {
        Ok(())
    } else {
        Err(ProtocolError::bad_request(format!(
            "type {what} to confirm"
        )))
    }
}

fn orphan_to_wire(
    o: tentaflow_s3::store::OrphanBucket,
    registered_on: Option<String>,
) -> S3VolumeOrphan {
    let summary = o.summary.as_ref();
    let record = summary.and_then(|s| s.record.as_ref());
    S3VolumeOrphan {
        name: record.map(|r| r.name.clone()),
        owner: record.map(|r| r.owner_id.clone()),
        versions: summary.map(|s| s.versions),
        locked: summary.map(|s| s.locked),
        uploads_open: summary.map(|s| s.uploads),
        bucket_id: o.bucket_id,
        database: o.database,
        data: o.data,
        uploads: o.uploads,
        error: o.error,
        delete_intent: o.delete_intent,
        symlinks: o.symlinks,
        unreadable_locks: summary.map(|s| s.unreadable_locks),
        invalid_paths: summary.map(|s| s.invalid_paths),
        audit_pending: summary.map(|s| s.audit_pending),
        policy_sha256: summary.and_then(|s| s.policy.as_ref()).map(|p| p.0.clone()),
        policy_len: summary.and_then(|s| s.policy.as_ref()).map(|p| p.1 as u64),
        public_access_block: summary.and_then(|s| s.public_access_block.clone()),
        registered_on,
    }
}

/// The node another registration of `bucket_id` names in this instance,
/// when one does (audit S3-6-3 N24).
fn registered_on(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket_id: &str,
) -> Result<Option<repo::DbS3Bucket>, ProtocolError> {
    repo::s3_bucket_by_id(&ctx.state.db, instance_id, bucket_id).map_err(db_err)
}

fn volume_orphans(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let scan = block_on(run.engine.scan_volume())?.map_err(engine_err)?;
    let mut orphans = Vec::with_capacity(scan.orphans.len());
    for o in scan.orphans {
        let home = registered_on(ctx, instance_id, &o.bucket_id)?.map(|b| b.home_node);
        orphans.push(orphan_to_wire(o, home));
    }
    Ok(S3Payload::VolumeOrphansResponse {
        instance_id: instance_id.to_string(),
        orphans,
        foreign: scan.foreign,
    })
}

/// The owner subject and organization an adopted bucket is registered
/// with: the service key the caller names, else the registration's own
/// owner, else the caller. The owner and organization the bucket's
/// database recorded are never used: the copy on the volume is untrusted
/// input (audit S3-6-4 N34). A registration keeps its owner (review W15):
/// naming another key for it is refused, not ignored.
fn adoption_owner(
    ctx: &HandlerContext,
    instance_id: &str,
    held: Option<&repo::DbS3Bucket>,
    owner_access_key_id: Option<&str>,
) -> Result<(String, String), ProtocolError> {
    match owner_access_key_id {
        Some(akid) => {
            let key = key_of_instance(ctx, instance_id, akid)?;
            if key.kind != "service" {
                return Err(ProtocolError::bad_request(
                    "a bucket can be given only to a service key",
                ));
            }
            if held.is_some_and(|h| h.owner_subject() != key.subject()) {
                return Err(ProtocolError::bad_request(
                    "the registration keeps its owner when it moves",
                ));
            }
            Ok((key.subject(), key.org_id))
        }
        None => Ok(match held {
            Some(h) => (h.owner_subject(), h.org_id.clone()),
            None => (format!("user:{}", user_id(ctx)?), org_of(ctx)?.to_string()),
        }),
    }
}

/// The record an orphan is registered with. Only the creation time comes
/// from the copy's database; the owner, the organization and the archive
/// mark never do (audit S3-6-4 N34): a registration keeps its own archive
/// mark, a new one starts without.
fn adoption_record(
    name: String,
    bucket_id: &str,
    (owner_id, tenant): (String, String),
    recorded: Option<&tentaflow_s3::BucketRecord>,
) -> tentaflow_s3::BucketRecord {
    tentaflow_s3::BucketRecord {
        name,
        bucket_id: bucket_id.to_string(),
        owner_id,
        created_ms: recorded
            .map_or_else(|| chrono::Utc::now().timestamp_millis(), |r| r.created_ms),
        compliance_archive: false,
        tenant: Some(tenant),
    }
}

/// Registers an orphan again under its own id: its SSE-S3 objects decrypt
/// (the id is part of their data keys' associated data) and its versions,
/// legal holds and retention stay (owner decision P12). The bucket name is
/// typed again; a registration on another node moves here only as
/// `<name>@<node>` and only once that node no longer hosts the instance
/// (audit S3-6-3 N24). The registration keeps its owner then (review W15).
fn volume_orphan_adopt(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket_id: &str,
    name: Option<&str>,
    owner_access_key_id: Option<&str>,
    confirm: &str,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let orphan = block_on(run.engine.orphan(bucket_id))?.map_err(|e| match e {
        tentaflow_s3::Error::NoSuchBucket => {
            ProtocolError::not_found("no such bucket on the volume")
        }
        other => engine_err(other),
    })?;
    let recorded = orphan.summary.as_ref().and_then(|s| s.record.clone());
    let held = registered_on(ctx, instance_id, bucket_id)?;
    let name = match (name, &held, &recorded) {
        (Some(n), _, _) => n.to_string(),
        (None, Some(h), _) => h.bucket.clone(),
        (None, None, Some(r)) => r.name.clone(),
        (None, None, None) => {
            return Err(ProtocolError::bad_request(
                "the bucket's database records no name: give one",
            ))
        }
    };
    validate_bucket_name(&name)?;
    let moved_from = match &held {
        Some(h) if h.home_node != app::local_node_id() => {
            confirmed(
                confirm,
                &format!("{name}@{}", h.home_node),
                "<bucket>@<node>",
            )?;
            Some(h.home_node.clone())
        }
        _ => {
            confirmed(confirm, &name, "the bucket name")?;
            None
        }
    };
    let (owner_id, tenant) = adoption_owner(ctx, instance_id, held.as_ref(), owner_access_key_id)?;
    if tenant != org_of(ctx)? {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "the bucket belongs to another organization",
        ));
    }
    let record = adoption_record(name, bucket_id, (owner_id, tenant), recorded.as_ref());
    let principal = caller_principal(ctx)?;
    let record = block_on(run.engine.adopt_orphan(
        record,
        Some(&principal),
        moved_from.as_deref(),
    ))?
    .map_err(engine_err)?;
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, &record.name)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::internal("bucket row missing after registration"))?;
    Ok(S3Payload::VolumeOrphanAdoptResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket_info(&row, kept_here(instance_id, &row)?),
        previous_home_node: moved_from,
    })
}

/// Deletes an orphan by hand: typed confirmation, refused while anything in
/// it is locked (as a delete would be), audited before the files go.
fn volume_orphan_purge(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket_id: &str,
    confirm: &str,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    confirmed(confirm, bucket_id, "the bucket id")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    // A registration on another node means the tree may be that bucket's
    // live data (a volume both nodes see): never removed from here. One of
    // this node's own is live too, unless it only waits for a name another
    // bucket holds (two hosts registered it while apart, S3-8); it goes
    // with the data.
    let held = registered_on(ctx, instance_id, bucket_id)?;
    let waiting = match &held {
        Some(h) if h.home_node == app::local_node_id() => {
            repo::s3_bucket_get(&ctx.state.db, instance_id, &h.bucket)
                .map_err(db_err)?
                .is_some_and(|b| b.bucket_id != bucket_id)
        }
        _ => false,
    };
    if let Some(held) = held.filter(|_| !waiting) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "the bucket is registered on node {}: it is not removed from here",
                held.home_node
            ),
        ));
    }
    let o = block_on(run.engine.check_orphan_purge(bucket_id))?.map_err(engine_err)?;
    let record = o.summary.as_ref().and_then(|s| s.record.as_ref());
    if record
        .and_then(|r| r.tenant.as_deref())
        .is_some_and(|t| t != org_of(ctx).unwrap_or(""))
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "the bucket belongs to another organization",
        ));
    }
    // Recorded before the files go: a crash in between leaves the record
    // of who asked, and the sweeper finishes the removal (tombstone).
    repository::log_audit(
        &ctx.state.db,
        Some(user_id(ctx)?),
        Some(instance_id),
        "s3.volume.orphan_purge",
        Some(&format!("s3_volume_bucket:{bucket_id}")),
        Some(
            &serde_json::json!({
                "bucket_id": bucket_id,
                "name": record.map(|r| r.name.as_str()),
                "owner": record.map(|r| r.owner_id.as_str()),
                "versions": o.summary.as_ref().map(|s| s.versions),
                "database": o.database,
                "data": o.data,
                "uploads": o.uploads,
            })
            .to_string(),
        ),
        None,
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?;
    // The engine withdraws a registration that waits for its name before any
    // file goes, and stops when the bucket got the name meanwhile (review
    // S3-8-1 B2).
    if let Err(e) = block_on(run.engine.purge_orphan(bucket_id))? {
        repository::log_audit(
            &ctx.state.db,
            Some(user_id(ctx)?),
            Some(instance_id),
            "s3.volume.orphan_purge_failed",
            Some(&format!("s3_volume_bucket:{bucket_id}")),
            Some(&format!("bucket_id={bucket_id} error={e}")),
            None,
            Some(&app::local_node_id()),
        )
        .map_err(db_err)?;
        return Err(engine_err(e));
    }
    Ok(S3Payload::VolumeOrphanPurgeResponse {
        instance_id: instance_id.to_string(),
        bucket_id: bucket_id.to_string(),
    })
}

/// Takes over a volume whose identity file names another instance (a
/// restore onto a new instance, owner decision P14), then starts the
/// instance on it.
fn volume_claim(
    ctx: &HandlerContext,
    instance_id: &str,
    confirm: &str,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    if app::running(instance_id).is_some() {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "the instance runs on this node: its volume is its own",
        ));
    }
    let node_id = app::local_node_id();
    let settings = app::node_settings(&ctx.state.db, instance_id, &node_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::bad_request("set the node settings (volume) first"))?;
    // The location is checked before anything on the volume changes: the
    // start after the claim would refuse it anyway, with the identity
    // already rewritten (review S3-6-4 B5). The claim works on the resolved
    // directory, as the engine does.
    let data_dir =
        crate::addon::fs_sandbox::addon_data_dir(crate::services::org::DEFAULT_ORG_ID, instance_id)
            .map_err(|e| ProtocolError::internal(format!("instance data dir: {e:?}")))?;
    app::validate_settings(&settings).map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    let root = app::check_volume_location(
        &ctx.state.db,
        instance_id,
        &node_id,
        &data_dir,
        &settings.volume_path,
    )
    .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    let root = root.as_path();
    let held = tentaflow_s3::store::volume::identity(root)
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?
        .ok_or_else(|| {
            ProtocolError::bad_request(format!(
                "{} has no identity file: nothing to claim",
                root.display()
            ))
        })?;
    if held.instance_id == instance_id {
        return Err(ProtocolError::bad_request(
            "the volume already belongs to this instance",
        ));
    }
    // The instance the volume names may still run on it, here or on
    // another node that sees the same path: it has to be removed first
    // (audit S3-6-3 N22). The engine's lock on the volume refuses the claim
    // as well while any engine on this host holds it.
    if repo::s3_instance_installed(&ctx.state.db, &held.instance_id).map_err(db_err)? {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "the volume belongs to instance {}, which is installed: remove it first",
                held.instance_id
            ),
        ));
    }
    confirmed(
        confirm,
        &held.instance_id,
        "the instance id the volume names",
    )?;
    let me = user_id(ctx)?;
    repository::log_audit(
        &ctx.state.db,
        Some(me),
        Some(instance_id),
        "s3.volume.claim",
        Some(&format!("s3_instance:{instance_id}")),
        Some(
            &serde_json::json!({
                "volume_path": settings.volume_path,
                "previous_instance": held.instance_id,
                "previous_node": held.node_id,
                "node": node_id,
            })
            .to_string(),
        ),
        None,
        Some(&node_id),
    )
    .map_err(db_err)?;
    tentaflow_s3::store::volume::claim(root, &held.instance_id, (instance_id.to_string(), node_id))
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    let (running, error) = hosts::start_here(ctx, instance_id, &data_dir);
    Ok(S3Payload::VolumeClaimResponse {
        instance_id: instance_id.to_string(),
        previous_instance_id: held.instance_id,
        running,
        error,
    })
}

/// Who the caller is for the keys of removed instances (owner decision
/// P17): an organization administrator acts on the removals recorded with
/// that organization; a platform administrator on those whose organization
/// is not known reliably. Anyone else is refused.
fn removed_scope(ctx: &HandlerContext) -> Result<repo::RemovedScope<'_>, ProtocolError> {
    let scope = repo::RemovedScope {
        org_admin_of: ctx
            .org_context
            .as_ref()
            .filter(|o| o.has("org.admin"))
            .map(|o| o.org_id.as_str()),
        platform_admin: super::SessionAuthKind::Admin.session_satisfies(&ctx.session),
    };
    if scope.org_admin_of.is_none() && !scope.platform_admin {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "org Admin role required",
        ));
    }
    Ok(scope)
}

/// A removed instance whose keys this node holds and the caller may act
/// on; any other is "not found".
fn removed_instance(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<repo::DbS3RemovedInstance, ProtocolError> {
    let scope = removed_scope(ctx)?;
    repo::s3_removed_instance_list(&ctx.state.db)
        .map_err(db_err)?
        .into_iter()
        .find(|r| r.instance_id == instance_id && scope.admits(r.org_id.as_deref(), r.org_trusted))
        .ok_or_else(|| ProtocolError::not_found("no keys of such a removed instance"))
}

fn removed_instance_keys_list(ctx: &HandlerContext) -> Result<S3Payload, ProtocolError> {
    let scope = removed_scope(ctx)?;
    let instances = repo::s3_removed_instance_list(&ctx.state.db)
        .map_err(db_err)?
        .into_iter()
        .filter(|r| scope.admits(r.org_id.as_deref(), r.org_trusted))
        .map(|r| S3RemovedInstanceKeys {
            instance_id: r.instance_id,
            removed_at_ms: r.removed_at,
            keys: r
                .keys
                .into_iter()
                .filter(|k| k.kind != app::security::KIND_TOKEN)
                .map(|k| S3InstanceKeyInfo {
                    current: k.retired_at.is_none(),
                    kind: k.kind,
                    key_id: k.key_id,
                    created_at_ms: k.created_at,
                    retired_at_ms: k.retired_at,
                    data_keys_here: None,
                })
                .collect(),
            org_id: r.org_id,
            org_trusted: r.org_trusted,
            pending_purge: r.pending_purge.map(|p| S3PendingPurge {
                from_node: p.from_node,
                requested_at_ms: p.requested_at,
                delete_after_ms: p.delete_after,
                stopped_at_ms: p.stopped_at,
                stopped_by: p.stopped_by,
            }),
        })
        .collect();
    Ok(S3Payload::RemovedInstanceKeysListResponse { instances })
}

fn removed_instance_keys_export(
    ctx: &HandlerContext,
    instance_id: &str,
    passphrase: &tentaflow_protocol::s3::S3Secret,
) -> Result<S3Payload, ProtocolError> {
    removed_instance(ctx, instance_id)?;
    let cipher = cipher(ctx)?;
    let me = user_id(ctx)?;
    let (bundle, key_ids) = super::run_sync_handler(|| {
        app::key_bundle::export(
            &ctx.state.db,
            &cipher,
            instance_id,
            passphrase.expose(),
            "s3.removed_instance.keys_export",
            me,
            &app::local_node_id(),
        )
    })
    .map_err(bundle_err)?;
    Ok(S3Payload::RemovedInstanceKeysExportResponse {
        instance_id: instance_id.to_string(),
        bundle,
        key_ids,
    })
}

/// Deletes the keys of a removed instance here; the purge is recorded and
/// sent to the other hosts, which delete their copies after a grace period
/// (audits S3-6-3 N29, S3-6-4 N36). Who may purge is checked again in the
/// transaction that deletes (review W17).
fn removed_instance_keys_purge(
    ctx: &HandlerContext,
    instance_id: &str,
    confirm: &str,
) -> Result<S3Payload, ProtocolError> {
    removed_instance(ctx, instance_id)?;
    confirmed(confirm, instance_id, "the instance id")?;
    let node_id = app::local_node_id();
    let purged = repo::s3_removed_instance_purge(
        &ctx.state.db,
        instance_id,
        removed_scope(ctx)?,
        Some(user_id(ctx)?),
        Some(&node_id),
    )
    .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?
    .ok_or_else(|| ProtocolError::not_found("no keys of such a removed instance"))?;
    Ok(S3Payload::RemovedInstanceKeysPurgeResponse {
        instance_id: instance_id.to_string(),
        purged: purged as u64,
        node_id,
    })
}

/// Keeps the keys of a removed instance on this node although another host
/// reported that an administrator purged its own (audit S3-6-4 N36).
fn removed_instance_keys_purge_stop(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<S3Payload, ProtocolError> {
    removed_instance(ctx, instance_id)?;
    let stopped = repo::s3_key_purge_stop(
        &ctx.state.db,
        instance_id,
        removed_scope(ctx)?,
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(db_err)?;
    if !stopped {
        return Err(ProtocolError::not_found(
            "no purge of these keys is waiting",
        ));
    }
    Ok(S3Payload::RemovedInstanceKeysPurgeStopResponse {
        instance_id: instance_id.to_string(),
    })
}

// ---- hosts of an instance (S3-8) ------------------------------------------------

/// Removes a host that is gone for good, so nothing waits for it any more.
/// Its buckets stay registered: the answer names them. A host that still
/// answers is not removed, it would take its buckets away while they work.
fn host_remove(
    ctx: &HandlerContext,
    instance_id: &str,
    node_id: &str,
    confirm: &str,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    confirmed(confirm, node_id, "the node id")?;
    if hosts::hosts(ctx, instance_id)?
        .iter()
        .any(|h| h.node_id == node_id && h.online)
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("node {node_id} is connected: only a host that is gone for good is removed"),
        ));
    }
    let db = &ctx.state.db;
    if !repo::s3_host_remove(
        db,
        instance_id,
        node_id,
        user_id(ctx)?,
        &app::local_node_id(),
    )
    .map_err(db_err)?
    {
        return Err(ProtocolError::not_found("no such host of the instance"));
    }
    // The other nodes hear of it through the ledger; this one wrote it.
    app::hosts_changed(db, instance_id);
    let buckets = repo::s3_bucket_list(db, instance_id)
        .map_err(db_err)?
        .into_iter()
        .filter(|b| b.home_node == node_id)
        .map(|b| b.bucket)
        .collect();
    Ok(S3Payload::HostRemoveResponse {
        instance_id: instance_id.to_string(),
        node_id: node_id.to_string(),
        buckets,
    })
}

// ---- requests another node of the instance serves (S3-8) ------------------------

/// The bucket whose home node runs the request, for those that change the
/// bucket or read what only its database holds.
fn home_request(payload: &S3Payload) -> Option<(&str, &str)> {
    use S3Payload as P;
    match payload {
        P::BucketDeleteRequest {
            instance_id,
            name: bucket,
        }
        | P::AclSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::AclClearRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketSetArchiveRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketQuotaSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketEventsGetRequest {
            instance_id,
            bucket,
        }
        | P::BucketEventsSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::LifecycleRunRequest {
            instance_id,
            bucket,
        }
        | P::BucketSecurityGetRequest {
            instance_id,
            bucket,
        }
        | P::BucketEncryptionSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketPolicySetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketPublicAccessBlockSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectListRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectVersionListRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectHeadRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectPresignRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectDeleteRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectRestoreRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectPurgeRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectPurgeStatusRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectRetentionSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectLegalHoldSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectTagsSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectDescribeRequest {
            instance_id,
            bucket,
            ..
        }
        | P::ObjectDescribedRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketFieldsSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketTransferSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketNamingSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketKeepingGetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketKeepingSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::TransferListRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketSumsRequest {
            instance_id,
            bucket,
            ..
        }
        | P::OccupancyRequest {
            instance_id,
            bucket: Some(bucket),
            ..
        }
        | P::SpareListRequest {
            instance_id,
            bucket: Some(bucket),
            ..
        }
        | P::BucketRightsRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketConfigGetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketVersioningSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketLockSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketCleanupSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketCorsSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketTagsSetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketAccessGetRequest {
            instance_id,
            bucket,
            ..
        }
        | P::BucketAccessSetRequest {
            instance_id,
            bucket,
            ..
        } => Some((instance_id, bucket)),
        _ => None,
    }
}

/// Longest name of a file S3 takes.
const MAX_KEY_BYTES: usize = 1024;

/// The bucket or the file a request is for, as the audit log names it. `None`
/// for one that names no single bucket, or none that could be there.
pub(super) fn asked_about(payload: &S3Payload) -> Option<String> {
    use S3Payload as P;
    let request = match payload {
        P::BoundRequest { request, .. } => request,
        _ => payload,
    };
    let (_, bucket) = home_request(request)?;
    validate_bucket_name(bucket).ok()?;
    let key = match request {
        P::ObjectVersionListRequest { key, .. }
        | P::ObjectHeadRequest { key, .. }
        | P::ObjectPresignRequest { key, .. }
        | P::ObjectRestoreRequest { key, .. }
        | P::ObjectPurgeRequest { key, .. }
        | P::ObjectPurgeStatusRequest { key, .. }
        | P::ObjectRetentionSetRequest { key, .. }
        | P::ObjectLegalHoldSetRequest { key, .. }
        | P::ObjectTagsSetRequest { key, .. }
        | P::ObjectDescribeRequest { key, .. }
        | P::ObjectDescribedRequest { key, .. } => Some(key),
        P::ObjectDeleteRequest { keys, .. } if keys.len() == 1 => keys.first(),
        _ => None,
    };
    Some(match key.filter(|key| key.len() <= MAX_KEY_BYTES) {
        Some(key) => format!("{OBJECT_PREFIX}{bucket}/{key}"),
        None => format!("s3_bucket:{bucket}"),
    })
}

/// The rights a [`home_request`] needs, checked before anything is said about
/// the bucket. The home checks them again from its own database.
fn require_home_request(ctx: &HandlerContext, payload: &S3Payload) -> Result<(), ProtocolError> {
    use S3Payload as P;
    let Some((instance_id, bucket)) = home_request(payload) else {
        return Ok(());
    };
    match payload {
        P::BucketEncryptionSetRequest { mode, .. } if mode == "none" => {
            super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
            of_own_organization(ctx, &require_bucket_admin(ctx, instance_id, bucket)?)
        }
        P::AclSetRequest { .. }
        | P::AclClearRequest { .. }
        | P::BucketEventsGetRequest { .. }
        | P::BucketSecurityGetRequest { .. }
        | P::BucketEncryptionSetRequest { .. }
        | P::BucketPublicAccessBlockSetRequest { .. }
        | P::BucketConfigGetRequest { .. }
        | P::BucketVersioningSetRequest { .. }
        | P::BucketLockSetRequest { .. }
        | P::BucketCleanupSetRequest { .. }
        | P::BucketCorsSetRequest { .. }
        | P::BucketTagsSetRequest { .. }
        | P::BucketFieldsSetRequest { .. }
        | P::BucketTransferSetRequest { .. }
        | P::BucketNamingSetRequest { .. }
        | P::BucketKeepingGetRequest { .. }
        | P::BucketKeepingSetRequest { .. }
        | P::TransferListRequest { .. }
        | P::BucketSumsRequest { .. }
        | P::OccupancyRequest { .. }
        | P::SpareListRequest { .. }
        | P::BucketAccessGetRequest { .. }
        | P::BucketAccessSetRequest { .. } => {
            require_bucket_admin(ctx, instance_id, bucket).map(|_| ())
        }
        P::ObjectListRequest { .. }
        | P::ObjectVersionListRequest { .. }
        | P::ObjectHeadRequest { .. }
        | P::ObjectPresignRequest { .. }
        | P::ObjectDeleteRequest { .. }
        | P::ObjectRestoreRequest { .. }
        | P::ObjectPurgeRequest { .. }
        | P::ObjectPurgeStatusRequest { .. }
        | P::ObjectRetentionSetRequest { .. }
        | P::ObjectLegalHoldSetRequest { .. }
        | P::ObjectTagsSetRequest { .. }
        | P::ObjectDescribeRequest { .. }
        | P::ObjectDescribedRequest { .. } => objects::require_files(ctx, instance_id),
        P::BucketRightsRequest {
            subject_type,
            subject_id,
            ..
        } => rights::require_bucket_rights(ctx, instance_id, bucket, subject_type, subject_id),
        _ => require_instance_bucket(ctx, instance_id, bucket).map(|_| ()),
    }
}

fn require_host(ctx: &HandlerContext, instance_id: &str, node: &str) -> Result<(), ProtocolError> {
    let hosts = repo::s3_instance_nodes(&ctx.state.db, instance_id).map_err(db_err)?;
    if hosts.contains(node) {
        return Ok(());
    }
    Err(
        ProtocolError::bad_request(format!("node {node} is not a host of the instance"))
            .because("no_such_node", [("node", node)]),
    )
}

/// The host a new bucket is made on: the chosen one, or the one with the
/// most free space. `None` = this node. A request another node relayed was
/// placed there.
fn new_bucket_node(
    ctx: &HandlerContext,
    instance_id: &str,
    name: &str,
    chosen: Option<&str>,
) -> Result<Option<String>, ProtocolError> {
    let local = app::local_node_id();
    let node = match chosen {
        Some(node) => {
            require_host(ctx, instance_id, node)?;
            node.to_string()
        }
        None if !ctx.origin.is_local() => return Ok(None),
        None => {
            let Some(run) = app::running(instance_id) else {
                // This node keeps no files: the console of any node works.
                let node = hosts::roomiest(ctx, instance_id)?;
                return Ok(node.filter(|node| *node != local));
            };
            use tentaflow_s3::forward::Placement;
            let place = block_on(tentaflow_s3::Platform::place_new_bucket(
                run.platform.as_ref(),
                name,
            ))?;
            match place.map_err(engine_err)? {
                Placement::Node { node, .. } => node,
                _ => return Ok(None),
            }
        }
    };
    Ok((node != local).then_some(node))
}

/// The node that serves this request instead of this one, if any, with the
/// id of the bucket the request is about.
fn serving_node(
    ctx: &HandlerContext,
    payload: &S3Payload,
) -> Result<Option<(String, Option<String>)>, ProtocolError> {
    use S3Payload as P;
    if let Some((instance_id, bucket)) = home_request(payload) {
        require_home_request(ctx, payload)?;
        let row = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket).map_err(db_err)?;
        let Some(row) = row.filter(|b| b.home_node != app::local_node_id()) else {
            return Ok(None);
        };
        let row = the_one_meant(row)?;
        return Ok(Some((row.home_node, Some(row.bucket_id))));
    }
    let node = match payload {
        P::BucketCreateRequest {
            instance_id,
            name,
            node_id,
            ..
        } => {
            require(ctx, instance_id, "s3.admin")?;
            new_bucket_node(ctx, instance_id, name, node_id.as_deref())?
        }
        P::SpaceCreateRequest { instance_id, spec } => {
            require(ctx, instance_id, "s3.admin")?;
            new_bucket_node(ctx, instance_id, &spec.name, spec.node_id.as_deref())?
        }
        P::CertificateGetRequest {
            instance_id,
            node_id: Some(node),
        } => {
            objects::require_files(ctx, instance_id)?;
            require_host(ctx, instance_id, node)?;
            (*node != app::local_node_id()).then(|| node.clone())
        }
        _ => None,
    };
    Ok(node.map(|node| (node, None)))
}

/// Whether the caller may know which node keeps the bucket: an administrator
/// of its organization, its owner, or somebody a grant names.
fn may_know_home(
    ctx: &HandlerContext,
    instance_id: &str,
    row: &repo::DbS3Bucket,
) -> Result<bool, ProtocolError> {
    let me = user_id(ctx)?;
    if row.owner_subject() == format!("user:{me}")
        || (has(ctx, instance_id, "s3.admin") && row.org_id == org_of(ctx)?)
    {
        return Ok(true);
    }
    for action in ["read", "write", "admin"] {
        if bucket_acl(ctx, instance_id, row, action, me)? == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The refusal of a request whose node did not answer. It names the node to
/// whoever may know it. A request that changes something may have arrived:
/// `outcome` is then `unknown`.
fn home_away(
    ctx: &HandlerContext,
    node: &str,
    payload: &S3Payload,
    variant: &str,
    e: ProtocolError,
) -> Result<ProtocolError, ProtocolError> {
    // What the node itself answered carries its own reason.
    if e.reason.is_some()
        || !matches!(
            e.code,
            ProtocolErrorCode::NodeUnreachable | ProtocolErrorCode::NotAvailable
        )
    {
        return Ok(e);
    }
    let mut params = Vec::new();
    if e.code == ProtocolErrorCode::NodeUnreachable
        && !super::app_route::is_read_only_variant(variant)
    {
        params.push(("outcome", "unknown".to_string()));
    }
    let known = match home_request(payload) {
        Some((instance_id, bucket)) => {
            match repo::s3_bucket_get(&ctx.state.db, instance_id, bucket).map_err(db_err)? {
                Some(row) => may_know_home(ctx, instance_id, &row)?,
                None => false,
            }
        }
        None => true,
    };
    if !known {
        return Ok(ProtocolError::new(
            ProtocolErrorCode::NodeUnreachable,
            "the node that keeps the bucket did not answer",
        )
        .because("bucket_unreachable", params));
    }
    params.push(("node", node.to_string()));
    params.push(("name", super::app_route::node_display_name(ctx, node)));
    Ok(ProtocolError {
        code: ProtocolErrorCode::NodeUnreachable,
        ..e.because("node_unreachable", params)
    })
}

/// Passes the request to the node that serves it, for the bucket this node
/// took it for. That node checks the caller's rights from its own database
/// and audits what it does; the answer names it when it cannot be reached.
fn pass_to(
    ctx: &HandlerContext,
    node: &str,
    bucket_id: Option<String>,
    payload: &S3Payload,
) -> Result<MessageBody, ProtocolError> {
    if !ctx.origin.is_local() {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("node {node} serves this request: send it there"),
        ));
    }
    let request = MessageBody::S3Body(match bucket_id {
        Some(bucket_id) => S3Payload::BoundRequest {
            bucket_id,
            request: Box::new(payload.clone()),
        },
        None => payload.clone(),
    });
    let body = tentaflow_protocol::cbor::encode(&request)
        .map_err(|e| ProtocolError::internal(format!("message body encode failed: {e}")))?;
    match block_on(super::app_route::forward_to_node(ctx, node, body))? {
        Ok(answer) => Ok(answer),
        Err(e) => {
            let variant = super::variant_name_of(&request);
            Err(home_away(ctx, node, payload, variant, e)?)
        }
    }
}

/// Bundle errors are the caller's (a wrong passphrase, a damaged bundle, a
/// key that differs from the one held); their text never carries key bytes.
fn bundle_err(e: anyhow::Error) -> ProtocolError {
    ProtocolError::bad_request(format!("{e:#}"))
}

/// What a request acts on, for the organization gate (owner decision P16).
enum RequestScope<'a> {
    /// An instance: refused unless the caller acts in its organization.
    Instance(&'a str),
    /// Keys of removed instances: scoped by their recorded organization
    /// (owner decision P17) in the handlers.
    RemovedInstances,
    /// A bucket by its id: the handler finds its instance, and tells another
    /// organization no more than of a bucket that is not there.
    CataloguedBucket,
    /// Every instance of the caller's organization, which the handler finds.
    Organization,
    Reply,
}

/// Every request names its scope here; the match has no catch-all, so a new
/// request cannot pass the organization gate unseen.
fn request_scope(payload: &S3Payload) -> RequestScope<'_> {
    use S3Payload as P;
    match payload {
        P::NodeStatusRequest { instance_id, .. }
        | P::NodeSettingsSetRequest { instance_id, .. }
        | P::NodeCheckRequest { instance_id, .. }
        | P::HostSwitchRequest { instance_id, .. }
        | P::AccessLogVerifyRequest { instance_id, .. }
        | P::BucketListRequest { instance_id, .. }
        | P::BucketCreateRequest { instance_id, .. }
        | P::BucketDeleteRequest { instance_id, .. }
        | P::KeyListRequest { instance_id, .. }
        | P::KeyCreateRequest { instance_id, .. }
        | P::KeyRotateRequest { instance_id, .. }
        | P::KeySetStatusRequest { instance_id, .. }
        | P::KeyDeleteRequest { instance_id, .. }
        | P::AclListRequest { instance_id, .. }
        | P::AclSetRequest { instance_id, .. }
        | P::AclClearRequest { instance_id, .. }
        | P::BucketSetArchiveRequest { instance_id, .. }
        | P::BucketQuotaSetRequest { instance_id, .. }
        | P::QuotaSetRequest { instance_id, .. }
        | P::QuotaListRequest { instance_id, .. }
        | P::BucketEventsGetRequest { instance_id, .. }
        | P::BucketEventsSetRequest { instance_id, .. }
        | P::QuiesceRequest { instance_id, .. }
        | P::ResumeRequest { instance_id, .. }
        | P::LifecycleRunRequest { instance_id, .. }
        | P::SpaceTemplateListRequest { instance_id, .. }
        | P::SpaceCreateRequest { instance_id, .. }
        | P::BucketSecurityGetRequest { instance_id, .. }
        | P::BucketEncryptionSetRequest { instance_id, .. }
        | P::BucketPolicySetRequest { instance_id, .. }
        | P::BucketPublicAccessBlockSetRequest { instance_id, .. }
        | P::SecurityGetRequest { instance_id, .. }
        | P::SecuritySetRequest { instance_id, .. }
        | P::KekRotateRequest { instance_id, .. }
        | P::StsRotateRequest { instance_id, .. }
        | P::StsRevokeRequest { instance_id, .. }
        | P::KeyBundleExportRequest { instance_id, .. }
        | P::KeyBundleImportRequest { instance_id, .. }
        | P::VolumeOrphansRequest { instance_id, .. }
        | P::VolumeOrphanAdoptRequest { instance_id, .. }
        | P::VolumeOrphanPurgeRequest { instance_id, .. }
        | P::VolumeClaimRequest { instance_id, .. }
        | P::HostListRequest { instance_id }
        | P::HostRemoveRequest { instance_id, .. }
        | P::ObjectListRequest { instance_id, .. }
        | P::ObjectVersionListRequest { instance_id, .. }
        | P::ObjectHeadRequest { instance_id, .. }
        | P::ObjectPresignRequest { instance_id, .. }
        | P::ObjectDeleteRequest { instance_id, .. }
        | P::ObjectRestoreRequest { instance_id, .. }
        | P::ObjectPurgeRequest { instance_id, .. }
        | P::ObjectPurgeStatusRequest { instance_id, .. }
        | P::ObjectRetentionSetRequest { instance_id, .. }
        | P::ObjectLegalHoldSetRequest { instance_id, .. }
        | P::ObjectTagsSetRequest { instance_id, .. }
        | P::ObjectSearchRequest { instance_id, .. }
        | P::ObjectSearchPartRequest { instance_id, .. }
        | P::ObjectDescribeRequest { instance_id, .. }
        | P::ObjectDescribedRequest { instance_id, .. }
        | P::BucketFieldsSetRequest { instance_id, .. }
        | P::BucketTransferSetRequest { instance_id, .. }
        | P::BucketNamingSetRequest { instance_id, .. }
        | P::BucketKeepingGetRequest { instance_id, .. }
        | P::BucketKeepingSetRequest { instance_id, .. }
        | P::TransferListRequest { instance_id, .. }
        | P::BucketSumsRequest { instance_id, .. }
        | P::OccupancyRequest { instance_id, .. }
        | P::SpareListRequest { instance_id, .. }
        | P::BucketRightsRequest { instance_id, .. }
        | P::SharedBucketListRequest { instance_id, .. }
        | P::KeyRightsRequest { instance_id, .. }
        | P::InstanceOverviewRequest { instance_id, .. }
        | P::CertificateGetRequest { instance_id, .. }
        | P::BucketConfigGetRequest { instance_id, .. }
        | P::BucketVersioningSetRequest { instance_id, .. }
        | P::BucketLockSetRequest { instance_id, .. }
        | P::BucketCleanupSetRequest { instance_id, .. }
        | P::BucketCorsSetRequest { instance_id, .. }
        | P::BucketTagsSetRequest { instance_id, .. }
        | P::BucketAccessGetRequest { instance_id, .. }
        | P::BucketAccessSetRequest { instance_id, .. }
        | P::SubjectFindRequest { instance_id, .. } => RequestScope::Instance(instance_id),
        P::BoundRequest { request, .. } => request_scope(request),
        P::RemovedInstanceKeysListRequest {}
        | P::RemovedInstanceKeysExportRequest { .. }
        | P::RemovedInstanceKeysPurgeRequest { .. }
        | P::RemovedInstanceKeysPurgeStopRequest { .. } => RequestScope::RemovedInstances,
        P::ObjectOpenableRequest { .. } => RequestScope::CataloguedBucket,
        P::AccessLogRequest { .. } => RequestScope::Organization,
        P::NodeStatusResponse { .. }
        | P::NodeSettingsSetResponse { .. }
        | P::AccessLogVerifyResponse { .. }
        | P::AccessLogResponse { .. }
        | P::BucketListResponse { .. }
        | P::BucketCreateResponse { .. }
        | P::BucketDeleteResponse { .. }
        | P::KeyListResponse { .. }
        | P::KeyCreateResponse { .. }
        | P::KeyRotateResponse { .. }
        | P::KeySetStatusResponse { .. }
        | P::KeyDeleteResponse { .. }
        | P::AclListResponse { .. }
        | P::AclSetResponse { .. }
        | P::AclClearResponse { .. }
        | P::BucketSetArchiveResponse { .. }
        | P::BucketQuotaSetResponse { .. }
        | P::QuotaSetResponse { .. }
        | P::QuotaListResponse { .. }
        | P::BucketEventsGetResponse { .. }
        | P::BucketEventsSetResponse { .. }
        | P::QuiesceResponse { .. }
        | P::ResumeResponse { .. }
        | P::LifecycleRunResponse { .. }
        | P::SpaceTemplateListResponse { .. }
        | P::SpaceCreateResponse { .. }
        | P::BucketSecurityGetResponse { .. }
        | P::BucketEncryptionSetResponse { .. }
        | P::BucketPolicySetResponse { .. }
        | P::BucketPublicAccessBlockSetResponse { .. }
        | P::SecurityGetResponse { .. }
        | P::SecuritySetResponse { .. }
        | P::KekRotateResponse { .. }
        | P::StsRotateResponse { .. }
        | P::StsRevokeResponse { .. }
        | P::KeyBundleExportResponse { .. }
        | P::KeyBundleImportResponse { .. }
        | P::VolumeOrphansResponse { .. }
        | P::VolumeOrphanAdoptResponse { .. }
        | P::VolumeOrphanPurgeResponse { .. }
        | P::VolumeClaimResponse { .. }
        | P::RemovedInstanceKeysListResponse { .. }
        | P::RemovedInstanceKeysExportResponse { .. }
        | P::RemovedInstanceKeysPurgeResponse { .. }
        | P::HostListResponse { .. }
        | P::HostRemoveResponse { .. }
        | P::NodeCheckResponse { .. }
        | P::HostSwitchResponse { .. }
        | P::RemovedInstanceKeysPurgeStopResponse { .. }
        | P::ObjectListResponse { .. }
        | P::ObjectVersionListResponse { .. }
        | P::ObjectHeadResponse { .. }
        | P::ObjectOpenableResponse { .. }
        | P::ObjectPresignResponse { .. }
        | P::ObjectDeleteResponse { .. }
        | P::ObjectRestoreResponse { .. }
        | P::ObjectPurgeResponse { .. }
        | P::ObjectRetentionSetResponse { .. }
        | P::ObjectLegalHoldSetResponse { .. }
        | P::ObjectTagsSetResponse { .. }
        | P::ObjectSearchResponse { .. }
        | P::ObjectSearchPartResponse { .. }
        | P::ObjectDescribeResponse { .. }
        | P::ObjectDescribedResponse { .. }
        | P::BucketFieldsSetResponse { .. }
        | P::BucketTransferSetResponse { .. }
        | P::BucketNamingSetResponse { .. }
        | P::BucketKeepingGetResponse { .. }
        | P::BucketKeepingSetResponse { .. }
        | P::TransferListResponse { .. }
        | P::BucketSumsResponse { .. }
        | P::OccupancyResponse { .. }
        | P::SpareListResponse { .. }
        | P::BucketRightsResponse { .. }
        | P::SharedBucketListResponse { .. }
        | P::KeyRightsResponse { .. }
        | P::InstanceOverviewResponse { .. }
        | P::CertificateGetResponse { .. }
        | P::BucketConfigGetResponse { .. }
        | P::BucketVersioningSetResponse { .. }
        | P::BucketLockSetResponse { .. }
        | P::BucketCleanupSetResponse { .. }
        | P::BucketCorsSetResponse { .. }
        | P::BucketTagsSetResponse { .. }
        | P::BucketAccessGetResponse { .. }
        | P::BucketAccessSetResponse { .. }
        | P::SubjectFindResponse { .. } => RequestScope::Reply,
    }
}

/// One S3 instance belongs to exactly one organization, the one it was
/// installed in (owner decision P16): only that organization's members
/// reach it, whatever the permission matrix says, and a request from
/// another organization is refused with an audit entry `s3.org.refused`
/// (audit S3-6-3 N23). An instance that is not installed is left to the
/// handler (which answers "unavailable").
fn require_instance_org(
    ctx: &HandlerContext,
    instance_id: &str,
    request: &str,
) -> Result<(), ProtocolError> {
    let Some(owner) = repo::s3_instance_org(&ctx.state.db, instance_id).map_err(db_err)? else {
        return Ok(());
    };
    let caller = ctx.org_context.as_ref().map(|o| o.org_id.as_str());
    if caller == Some(owner.as_str()) {
        return Ok(());
    }
    repository::log_audit(
        &ctx.state.db,
        ctx.org_context.as_ref().map(|o| o.user_id.as_str()),
        Some(instance_id),
        "s3.org.refused",
        Some(&format!("s3_instance:{instance_id}")),
        Some(
            &serde_json::json!({
                "request": request,
                "caller_org": caller,
                "instance_org": owner,
            })
            .to_string(),
        ),
        None,
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?;
    Err(other_organization(
        "the instance belongs to another organization",
    ))
}

#[handler(variant = "S3Body", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn s3_dispatch(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::S3Body(p) => p,
        _ => return Err(ProtocolError::bad_request("expected S3Body")),
    };
    use S3Payload as P;
    if let RequestScope::Instance(instance_id) = request_scope(payload) {
        require_instance_org(ctx, instance_id, super::variant_name_of(req))?;
    }
    let named = match payload {
        P::BoundRequest { request, .. } => home_request(request),
        _ => home_request(payload),
    };
    if let Some((instance_id, bucket)) =
        named.filter(|_| !super::app_route::is_read_only_variant(super::variant_name_of(req)))
    {
        if let Some(row) =
            repo::s3_bucket_get(&ctx.state.db, instance_id, bucket).map_err(db_err)?
        {
            require_no_tables(ctx, &row)?;
        }
    }
    match payload {
        P::BoundRequest { bucket_id, request } => {
            if home_request(request).is_none() {
                return Err(ProtocolError::bad_request("the request names no bucket"));
            }
            MEANT.sync_scope(bucket_id.clone(), || serve(ctx, request))
        }
        _ => serve(ctx, payload),
    }
}

fn serve(ctx: &HandlerContext, payload: &S3Payload) -> Result<MessageBody, ProtocolError> {
    use S3Payload as P;
    let serving = serving_node(ctx, payload)?;
    // Where the page is known: on the node the console talks to.
    if let P::ObjectPresignRequest {
        instance_id,
        origin: Some(origin),
        ..
    } = payload
    {
        objects::require_known_origin(ctx, instance_id, origin)?;
    }
    if let Some((node, bucket_id)) = serving {
        return pass_to(ctx, &node, bucket_id, payload);
    }
    let reply = match payload {
        P::NodeStatusRequest { instance_id } => node_status(ctx, instance_id)?,
        P::NodeSettingsSetRequest {
            instance_id,
            settings,
        } => hosts::node_settings_set(ctx, instance_id, settings)?,
        P::NodeCheckRequest {
            instance_id,
            settings,
        } => hosts::node_check(ctx, instance_id, settings.as_ref())?,
        P::HostSwitchRequest { instance_id, on } => hosts::host_switch(ctx, instance_id, *on)?,
        P::AccessLogVerifyRequest { instance_id } => access_log_verify(ctx, instance_id)?,
        P::AccessLogRequest {
            filters,
            before,
            limit,
        } => journal::list(ctx, filters, before.as_deref(), *limit)?,
        P::BucketListRequest { instance_id } => bucket_list(ctx, instance_id)?,
        P::BucketCreateRequest {
            instance_id,
            name,
            owner_access_key_id,
            node_id: _,
            versioning,
            object_lock,
            default_retention,
        } => bucket_create(
            ctx,
            instance_id,
            name,
            owner_access_key_id.as_deref(),
            &Keeping {
                versioning: *versioning,
                object_lock: *object_lock,
                default_retention: default_retention.as_ref(),
            },
        )?,
        P::BucketDeleteRequest { instance_id, name } => bucket_delete(ctx, instance_id, name)?,
        P::KeyListRequest { instance_id } => key_list(ctx, instance_id)?,
        P::KeyCreateRequest {
            instance_id,
            spec,
            grants,
        } => key_create(ctx, instance_id, spec, grants)?,
        P::KeyRotateRequest {
            instance_id,
            access_key_id,
            overlap_secs,
            revoke_sessions,
            new_expires_at_ms,
        } => key_rotate(
            ctx,
            instance_id,
            access_key_id,
            *overlap_secs,
            *revoke_sessions,
            *new_expires_at_ms,
        )?,
        P::KeySetStatusRequest {
            instance_id,
            access_key_id,
            active,
        } => key_set_status(ctx, instance_id, access_key_id, *active)?,
        P::KeyDeleteRequest {
            instance_id,
            access_key_id,
        } => key_delete(ctx, instance_id, access_key_id)?,
        P::AclListRequest {
            instance_id,
            bucket,
        } => acl_list(ctx, instance_id, bucket)?,
        P::AclSetRequest {
            instance_id,
            bucket,
            grant,
        } => acl_set(ctx, instance_id, bucket, grant)?,
        P::AclClearRequest {
            instance_id,
            bucket,
            subject_type,
            subject_id,
            action,
        } => acl_clear(ctx, instance_id, bucket, subject_type, subject_id, action)?,
        P::BucketSetArchiveRequest {
            instance_id,
            bucket,
            archive,
        } => bucket_set_archive(ctx, instance_id, bucket, *archive)?,
        P::BucketQuotaSetRequest {
            instance_id,
            bucket,
            limits,
            project_id,
        } => bucket_quota_set(ctx, instance_id, bucket, *limits, project_id.as_deref())?,
        P::QuotaSetRequest {
            instance_id,
            scope,
            limits,
        } => quota_set(ctx, instance_id, scope, *limits)?,
        P::QuotaListRequest { instance_id } => quota_list(ctx, instance_id)?,
        P::BucketEventsGetRequest {
            instance_id,
            bucket,
        } => bucket_events_get(ctx, instance_id, bucket)?,
        P::BucketEventsSetRequest {
            instance_id,
            bucket,
            events,
        } => bucket_events_set(ctx, instance_id, bucket, events.as_ref())?,
        P::QuiesceRequest {
            instance_id,
            hold_secs,
        } => quiesce(ctx, instance_id, *hold_secs)?,
        P::ResumeRequest { instance_id } => resume(ctx, instance_id)?,
        P::LifecycleRunRequest {
            instance_id,
            bucket,
        } => lifecycle_run(ctx, instance_id, bucket)?,
        P::SpaceTemplateListRequest { instance_id } => space_template_list(ctx, instance_id)?,
        P::SpaceCreateRequest { instance_id, spec } => space_create(ctx, instance_id, spec)?,
        P::BucketSecurityGetRequest {
            instance_id,
            bucket,
        } => bucket_security_get(ctx, instance_id, bucket)?,
        P::BucketEncryptionSetRequest {
            instance_id,
            bucket,
            mode,
        } => bucket_encryption_set(ctx, instance_id, bucket, mode)?,
        P::BucketPolicySetRequest {
            instance_id,
            bucket,
            policy,
            only_if_unreadable,
        } => bucket_policy_set(
            ctx,
            instance_id,
            bucket,
            policy.as_deref(),
            *only_if_unreadable,
        )?,
        P::BucketPublicAccessBlockSetRequest {
            instance_id,
            bucket,
            block,
        } => bucket_public_access_block_set(ctx, instance_id, bucket, *block)?,
        P::SecurityGetRequest { instance_id } => security_get(ctx, instance_id)?,
        P::SecuritySetRequest {
            instance_id,
            settings,
        } => security_set(ctx, instance_id, *settings)?,
        P::KekRotateRequest { instance_id } => kek_rotate(ctx, instance_id)?,
        P::StsRotateRequest { instance_id } => sts_rotate(ctx, instance_id)?,
        P::StsRevokeRequest {
            instance_id,
            parent_access_key_id,
        } => sts_revoke(ctx, instance_id, parent_access_key_id.as_deref())?,
        P::KeyBundleExportRequest {
            instance_id,
            passphrase,
        } => key_bundle_export(ctx, instance_id, passphrase)?,
        P::KeyBundleImportRequest {
            instance_id,
            bundle,
            passphrase,
        } => key_bundle_import(ctx, instance_id, bundle, passphrase)?,
        P::VolumeOrphansRequest { instance_id } => volume_orphans(ctx, instance_id)?,
        P::VolumeOrphanAdoptRequest {
            instance_id,
            bucket_id,
            name,
            owner_access_key_id,
            confirm,
        } => volume_orphan_adopt(
            ctx,
            instance_id,
            bucket_id,
            name.as_deref(),
            owner_access_key_id.as_deref(),
            confirm,
        )?,
        P::VolumeOrphanPurgeRequest {
            instance_id,
            bucket_id,
            confirm,
        } => volume_orphan_purge(ctx, instance_id, bucket_id, confirm)?,
        P::VolumeClaimRequest {
            instance_id,
            confirm,
        } => volume_claim(ctx, instance_id, confirm)?,
        P::RemovedInstanceKeysListRequest {} => removed_instance_keys_list(ctx)?,
        P::RemovedInstanceKeysExportRequest {
            instance_id,
            passphrase,
        } => removed_instance_keys_export(ctx, instance_id, passphrase)?,
        P::RemovedInstanceKeysPurgeRequest {
            instance_id,
            confirm,
        } => removed_instance_keys_purge(ctx, instance_id, confirm)?,
        P::RemovedInstanceKeysPurgeStopRequest { instance_id } => {
            removed_instance_keys_purge_stop(ctx, instance_id)?
        }
        P::HostListRequest { instance_id } => hosts::host_list(ctx, instance_id)?,
        P::HostRemoveRequest {
            instance_id,
            node_id,
            confirm,
        } => host_remove(ctx, instance_id, node_id, confirm)?,
        P::ObjectListRequest {
            instance_id,
            bucket,
            prefix,
            view,
            cursor,
            limit,
        } => objects::list(
            ctx,
            instance_id,
            bucket,
            prefix,
            view,
            cursor.as_deref(),
            *limit,
        )?,
        P::ObjectVersionListRequest {
            instance_id,
            bucket,
            key,
            cursor,
            limit,
        } => objects::versions(ctx, instance_id, bucket, key, cursor.as_deref(), *limit)?,
        P::ObjectHeadRequest {
            instance_id,
            bucket,
            key,
            version_id,
            source_version,
        } => objects::head(
            ctx,
            instance_id,
            bucket,
            key,
            version_id.as_deref(),
            source_version.as_deref(),
        )?,
        P::ObjectPresignRequest {
            instance_id,
            bucket,
            key,
            operation,
            version_id,
            upload_id,
            part_numbers,
            content_type,
            download_name,
            ttl_secs,
            origin,
            only_new,
            expected_etag,
        } => objects::presign(
            ctx,
            instance_id,
            bucket,
            key,
            operation,
            version_id.as_deref(),
            upload_id.as_deref(),
            part_numbers,
            content_type.as_deref(),
            download_name.as_deref(),
            *ttl_secs,
            origin.as_deref(),
            *only_new,
            expected_etag.as_deref(),
        )?,
        P::ObjectDeleteRequest {
            instance_id,
            bucket,
            keys,
            permanent,
            expected,
        } => objects::delete(ctx, instance_id, bucket, keys, *permanent, expected)?,
        P::ObjectRestoreRequest {
            instance_id,
            bucket,
            key,
            version_id,
        } => objects::restore(ctx, instance_id, bucket, key, version_id.as_deref())?,
        P::ObjectPurgeRequest {
            instance_id,
            bucket,
            key,
            version_ids,
            bypass_governance,
            dry_run,
            confirm,
            plan,
        } => objects::purge(
            ctx,
            instance_id,
            bucket,
            key,
            version_ids,
            *bypass_governance,
            *dry_run,
            confirm,
            plan.as_deref(),
            objects::ANSWER_WITHIN,
        )?,
        P::ObjectPurgeStatusRequest {
            instance_id,
            bucket,
            key,
            work,
        } => objects::purge_status(ctx, instance_id, bucket, key, work)?,
        P::ObjectRetentionSetRequest {
            instance_id,
            bucket,
            key,
            version_id,
            mode,
            until_ms,
            confirm,
        } => objects::retention_set(
            ctx,
            instance_id,
            bucket,
            key,
            version_id.as_deref(),
            mode.as_deref(),
            *until_ms,
            confirm.as_deref(),
        )?,
        P::ObjectLegalHoldSetRequest {
            instance_id,
            bucket,
            key,
            version_id,
            on,
            confirm,
        } => objects::legal_hold_set(
            ctx,
            instance_id,
            bucket,
            key,
            version_id.as_deref(),
            *on,
            confirm.as_deref(),
        )?,
        P::ObjectTagsSetRequest {
            instance_id,
            bucket,
            key,
            version_id,
            tags,
            expected_etag,
        } => objects::tags_set(
            ctx,
            instance_id,
            bucket,
            key,
            version_id.as_deref(),
            tags,
            expected_etag.as_deref(),
        )?,
        P::ObjectSearchRequest {
            instance_id,
            query,
            limit,
            after,
        } => search::find(ctx, instance_id, query, *limit, after.as_deref())?,
        P::ObjectSearchPartRequest { instance_id, query } => {
            search::find_part(ctx, instance_id, query)?
        }
        P::ObjectDescribeRequest {
            instance_id,
            bucket,
            key,
            version_id,
            set,
            expected_etag,
        } => search::describe(
            ctx,
            instance_id,
            bucket,
            key,
            version_id.as_deref(),
            set,
            expected_etag.as_deref(),
        )?,
        P::ObjectDescribedRequest {
            instance_id,
            bucket,
            key,
        } => search::described(ctx, instance_id, bucket, key)?,
        P::BucketFieldsSetRequest {
            instance_id,
            bucket,
            fields,
            revision,
        } => settings::fields_set(ctx, instance_id, bucket, fields, revision.as_deref())?,
        P::BucketTransferSetRequest {
            instance_id,
            bucket,
            transfer,
            revision,
        } => transfers::rules_set(ctx, instance_id, bucket, *transfer, revision.as_deref())?,
        P::BucketNamingSetRequest {
            instance_id,
            bucket,
            naming,
            revision,
        } => settings::naming_set(ctx, instance_id, bucket, naming, revision.as_deref())?,
        P::BucketKeepingGetRequest {
            instance_id,
            bucket,
            count,
        } => keeping::get(ctx, instance_id, bucket, *count)?,
        P::BucketKeepingSetRequest {
            instance_id,
            bucket,
            keeping,
            understood,
            revision,
        } => {
            let seen = revision.as_deref();
            keeping::set(
                ctx,
                instance_id,
                bucket,
                keeping.as_ref(),
                *understood,
                seen,
            )?
        }
        P::TransferListRequest {
            instance_id,
            bucket,
            text,
            refused,
            before,
            limit,
        } => {
            let lines = tentaflow_s3::store::transfer::Lines {
                text: text.clone(),
                refused: *refused,
                before: *before,
                limit: *limit as usize,
            };
            transfers::list(ctx, instance_id, bucket, lines)?
        }
        P::BucketSumsRequest {
            instance_id,
            bucket,
            run,
        } => transfers::sums(ctx, instance_id, bucket, *run)?,
        P::OccupancyRequest {
            instance_id,
            disk,
            bucket,
        } => occupancy::held(ctx, instance_id, *disk, bucket.as_deref())?,
        P::SpareListRequest {
            instance_id,
            disk,
            bucket,
        } => occupancy::spare(ctx, instance_id, *disk, bucket.as_deref())?,
        P::BucketRightsRequest {
            instance_id,
            bucket,
            subject_type,
            subject_id,
        } => rights::of_bucket(ctx, instance_id, bucket, subject_type, subject_id)?,
        P::SharedBucketListRequest {
            instance_id,
            person,
        } => rights::shared_buckets(ctx, instance_id, person.as_deref())?,
        P::ObjectOpenableRequest {
            bucket_id,
            key,
            source_versions,
        } => rights::openable(ctx, bucket_id, key, source_versions)?,
        P::KeyRightsRequest {
            instance_id,
            access_key_ids,
        } => rights::of_keys(ctx, instance_id, access_key_ids)?,
        P::InstanceOverviewRequest { instance_id } => rights::overview(ctx, instance_id)?,
        P::CertificateGetRequest { instance_id, .. } => rights::certificate(ctx, instance_id)?,
        P::BucketConfigGetRequest {
            instance_id,
            bucket,
        } => settings::config_get(ctx, instance_id, bucket)?,
        P::BucketVersioningSetRequest {
            instance_id,
            bucket,
            enabled,
        } => settings::versioning_set(ctx, instance_id, bucket, *enabled)?,
        P::BucketLockSetRequest {
            instance_id,
            bucket,
            object_lock,
            default_retention,
            confirm,
        } => settings::lock_set(
            ctx,
            instance_id,
            bucket,
            *object_lock,
            default_retention.as_ref(),
            confirm.as_deref(),
        )?,
        P::BucketCleanupSetRequest {
            instance_id,
            bucket,
            rules,
            revision,
        } => settings::cleanup_set(ctx, instance_id, bucket, rules, revision.as_deref())?,
        P::BucketCorsSetRequest {
            instance_id,
            bucket,
            rules,
            revision,
        } => settings::cors_set(ctx, instance_id, bucket, rules, revision.as_deref())?,
        P::BucketTagsSetRequest {
            instance_id,
            bucket,
            tags,
            revision,
        } => settings::tags_set(ctx, instance_id, bucket, tags, revision.as_deref())?,
        P::BucketAccessGetRequest {
            instance_id,
            bucket,
        } => settings::access_get(ctx, instance_id, bucket)?,
        P::SubjectFindRequest { instance_id, text } => {
            settings::subject_find(ctx, instance_id, text)?
        }
        P::BucketAccessSetRequest {
            instance_id,
            bucket,
            revision,
            grants,
            policy,
        } => settings::access_set(
            ctx,
            instance_id,
            bucket,
            revision,
            grants,
            policy.as_deref(),
        )?,
        P::NodeStatusResponse { .. }
        | P::NodeSettingsSetResponse { .. }
        | P::AccessLogVerifyResponse { .. }
        | P::AccessLogResponse { .. }
        | P::BucketListResponse { .. }
        | P::BucketCreateResponse { .. }
        | P::BucketDeleteResponse { .. }
        | P::KeyListResponse { .. }
        | P::KeyCreateResponse { .. }
        | P::KeyRotateResponse { .. }
        | P::KeySetStatusResponse { .. }
        | P::KeyDeleteResponse { .. }
        | P::AclListResponse { .. }
        | P::AclSetResponse { .. }
        | P::AclClearResponse { .. }
        | P::BucketSetArchiveResponse { .. }
        | P::BucketQuotaSetResponse { .. }
        | P::QuotaSetResponse { .. }
        | P::QuotaListResponse { .. }
        | P::BucketEventsGetResponse { .. }
        | P::BucketEventsSetResponse { .. }
        | P::QuiesceResponse { .. }
        | P::ResumeResponse { .. }
        | P::LifecycleRunResponse { .. }
        | P::SpaceTemplateListResponse { .. }
        | P::SpaceCreateResponse { .. }
        | P::BucketSecurityGetResponse { .. }
        | P::BucketEncryptionSetResponse { .. }
        | P::BucketPolicySetResponse { .. }
        | P::BucketPublicAccessBlockSetResponse { .. }
        | P::SecurityGetResponse { .. }
        | P::SecuritySetResponse { .. }
        | P::KekRotateResponse { .. }
        | P::StsRotateResponse { .. }
        | P::StsRevokeResponse { .. }
        | P::KeyBundleExportResponse { .. }
        | P::KeyBundleImportResponse { .. }
        | P::VolumeOrphansResponse { .. }
        | P::VolumeOrphanAdoptResponse { .. }
        | P::VolumeOrphanPurgeResponse { .. }
        | P::VolumeClaimResponse { .. }
        | P::RemovedInstanceKeysListResponse { .. }
        | P::RemovedInstanceKeysExportResponse { .. }
        | P::RemovedInstanceKeysPurgeResponse { .. }
        | P::HostListResponse { .. }
        | P::HostRemoveResponse { .. }
        | P::NodeCheckResponse { .. }
        | P::HostSwitchResponse { .. }
        | P::RemovedInstanceKeysPurgeStopResponse { .. }
        | P::ObjectListResponse { .. }
        | P::ObjectVersionListResponse { .. }
        | P::ObjectHeadResponse { .. }
        | P::ObjectOpenableResponse { .. }
        | P::ObjectPresignResponse { .. }
        | P::ObjectDeleteResponse { .. }
        | P::ObjectRestoreResponse { .. }
        | P::ObjectPurgeResponse { .. }
        | P::ObjectRetentionSetResponse { .. }
        | P::ObjectLegalHoldSetResponse { .. }
        | P::ObjectTagsSetResponse { .. }
        | P::ObjectSearchResponse { .. }
        | P::ObjectSearchPartResponse { .. }
        | P::ObjectDescribeResponse { .. }
        | P::ObjectDescribedResponse { .. }
        | P::BucketFieldsSetResponse { .. }
        | P::BucketTransferSetResponse { .. }
        | P::BucketNamingSetResponse { .. }
        | P::BucketKeepingGetResponse { .. }
        | P::BucketKeepingSetResponse { .. }
        | P::TransferListResponse { .. }
        | P::BucketSumsResponse { .. }
        | P::OccupancyResponse { .. }
        | P::SpareListResponse { .. }
        | P::BucketRightsResponse { .. }
        | P::SharedBucketListResponse { .. }
        | P::KeyRightsResponse { .. }
        | P::InstanceOverviewResponse { .. }
        | P::CertificateGetResponse { .. }
        | P::BucketConfigGetResponse { .. }
        | P::BucketVersioningSetResponse { .. }
        | P::BucketLockSetResponse { .. }
        | P::BucketCleanupSetResponse { .. }
        | P::BucketCorsSetResponse { .. }
        | P::BucketTagsSetResponse { .. }
        | P::BucketAccessGetResponse { .. }
        | P::BucketAccessSetResponse { .. }
        | P::SubjectFindResponse { .. } => {
            return Err(ProtocolError::bad_request(
                "that variant is a reply, not a request",
            ))
        }
        P::BoundRequest { .. } => {
            return Err(ProtocolError::bad_request(
                "a request is for one bucket only once",
            ))
        }
    };
    Ok(MessageBody::S3Body(reply))
}

// `#[handler]` registers the family name, which no frame carries:
// `variant_name_of` reports the concrete request variant, so each one needs its
// own registry entry pointing at the same dispatch wrapper.
macro_rules! s3_handler_entry {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::UserSession,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_s3_dispatch,
            }
        }
    };
}

// A request for one bucket goes by the name of the request in it, so only one
// put in another carries this name. The handler refuses it.
s3_handler_entry!("S3BoundRequest", "tentaflow_ws_handler_s3_bound");
s3_handler_entry!("S3NodeStatusRequest", "tentaflow_ws_handler_s3_node_status");
s3_handler_entry!(
    "S3NodeSettingsSetRequest",
    "tentaflow_ws_handler_s3_node_settings_set"
);
s3_handler_entry!(
    "S3AccessLogVerifyRequest",
    "tentaflow_ws_handler_s3_access_log_verify"
);
s3_handler_entry!("S3AccessLogRequest", "tentaflow_ws_handler_s3_access_log");
s3_handler_entry!("S3BucketListRequest", "tentaflow_ws_handler_s3_bucket_list");
s3_handler_entry!(
    "S3BucketCreateRequest",
    "tentaflow_ws_handler_s3_bucket_create"
);
s3_handler_entry!(
    "S3BucketDeleteRequest",
    "tentaflow_ws_handler_s3_bucket_delete"
);
s3_handler_entry!("S3KeyListRequest", "tentaflow_ws_handler_s3_key_list");
s3_handler_entry!("S3KeyCreateRequest", "tentaflow_ws_handler_s3_key_create");
s3_handler_entry!("S3KeyRotateRequest", "tentaflow_ws_handler_s3_key_rotate");
s3_handler_entry!(
    "S3KeySetStatusRequest",
    "tentaflow_ws_handler_s3_key_set_status"
);
s3_handler_entry!("S3KeyDeleteRequest", "tentaflow_ws_handler_s3_key_delete");
s3_handler_entry!("S3AclListRequest", "tentaflow_ws_handler_s3_acl_list");
s3_handler_entry!("S3AclSetRequest", "tentaflow_ws_handler_s3_acl_set");
s3_handler_entry!("S3AclClearRequest", "tentaflow_ws_handler_s3_acl_clear");
s3_handler_entry!(
    "S3BucketSetArchiveRequest",
    "tentaflow_ws_handler_s3_bucket_set_archive"
);
s3_handler_entry!(
    "S3BucketQuotaSetRequest",
    "tentaflow_ws_handler_s3_bucket_quota_set"
);
s3_handler_entry!("S3QuotaSetRequest", "tentaflow_ws_handler_s3_quota_set");
s3_handler_entry!("S3QuotaListRequest", "tentaflow_ws_handler_s3_quota_list");
s3_handler_entry!(
    "S3BucketEventsGetRequest",
    "tentaflow_ws_handler_s3_bucket_events_get"
);
s3_handler_entry!(
    "S3BucketEventsSetRequest",
    "tentaflow_ws_handler_s3_bucket_events_set"
);
s3_handler_entry!("S3QuiesceRequest", "tentaflow_ws_handler_s3_quiesce");
s3_handler_entry!("S3ResumeRequest", "tentaflow_ws_handler_s3_resume");
s3_handler_entry!(
    "S3LifecycleRunRequest",
    "tentaflow_ws_handler_s3_lifecycle_run"
);
s3_handler_entry!(
    "S3SpaceTemplateListRequest",
    "tentaflow_ws_handler_s3_space_template_list"
);
s3_handler_entry!(
    "S3SpaceCreateRequest",
    "tentaflow_ws_handler_s3_space_create"
);
s3_handler_entry!(
    "S3BucketSecurityGetRequest",
    "tentaflow_ws_handler_s3_bucket_security_get"
);
s3_handler_entry!(
    "S3BucketEncryptionSetRequest",
    "tentaflow_ws_handler_s3_bucket_encryption_set"
);
s3_handler_entry!(
    "S3BucketPolicySetRequest",
    "tentaflow_ws_handler_s3_bucket_policy_set"
);
s3_handler_entry!(
    "S3BucketPublicAccessBlockSetRequest",
    "tentaflow_ws_handler_s3_bucket_public_access_block_set"
);
s3_handler_entry!(
    "S3SecurityGetRequest",
    "tentaflow_ws_handler_s3_security_get"
);
s3_handler_entry!(
    "S3SecuritySetRequest",
    "tentaflow_ws_handler_s3_security_set"
);
s3_handler_entry!("S3KekRotateRequest", "tentaflow_ws_handler_s3_kek_rotate");
s3_handler_entry!("S3StsRotateRequest", "tentaflow_ws_handler_s3_sts_rotate");
s3_handler_entry!("S3StsRevokeRequest", "tentaflow_ws_handler_s3_sts_revoke");
s3_handler_entry!(
    "S3KeyBundleExportRequest",
    "tentaflow_ws_handler_s3_key_bundle_export"
);
s3_handler_entry!(
    "S3KeyBundleImportRequest",
    "tentaflow_ws_handler_s3_key_bundle_import"
);
s3_handler_entry!(
    "S3VolumeOrphansRequest",
    "tentaflow_ws_handler_s3_volume_orphans"
);
s3_handler_entry!(
    "S3VolumeOrphanAdoptRequest",
    "tentaflow_ws_handler_s3_volume_orphan_adopt"
);
s3_handler_entry!(
    "S3VolumeOrphanPurgeRequest",
    "tentaflow_ws_handler_s3_volume_orphan_purge"
);
s3_handler_entry!(
    "S3VolumeClaimRequest",
    "tentaflow_ws_handler_s3_volume_claim"
);
s3_handler_entry!(
    "S3RemovedInstanceKeysListRequest",
    "tentaflow_ws_handler_s3_removed_instance_keys_list"
);
s3_handler_entry!(
    "S3RemovedInstanceKeysExportRequest",
    "tentaflow_ws_handler_s3_removed_instance_keys_export"
);
s3_handler_entry!(
    "S3RemovedInstanceKeysPurgeRequest",
    "tentaflow_ws_handler_s3_removed_instance_keys_purge"
);
s3_handler_entry!(
    "S3RemovedInstanceKeysPurgeStopRequest",
    "tentaflow_ws_handler_s3_removed_instance_keys_purge_stop"
);
s3_handler_entry!("S3HostListRequest", "tentaflow_ws_handler_s3_host_list");
s3_handler_entry!("S3HostRemoveRequest", "tentaflow_ws_handler_s3_host_remove");
s3_handler_entry!("S3NodeCheckRequest", "tentaflow_ws_handler_s3_node_check");
s3_handler_entry!("S3HostSwitchRequest", "tentaflow_ws_handler_s3_host_switch");
s3_handler_entry!("S3ObjectListRequest", "tentaflow_ws_handler_s3_object_list");
s3_handler_entry!(
    "S3ObjectVersionListRequest",
    "tentaflow_ws_handler_s3_object_version_list"
);
s3_handler_entry!("S3ObjectHeadRequest", "tentaflow_ws_handler_s3_object_head");
s3_handler_entry!(
    "S3ObjectPresignRequest",
    "tentaflow_ws_handler_s3_object_presign"
);
s3_handler_entry!(
    "S3ObjectDeleteRequest",
    "tentaflow_ws_handler_s3_object_delete"
);
s3_handler_entry!(
    "S3ObjectRestoreRequest",
    "tentaflow_ws_handler_s3_object_restore"
);
s3_handler_entry!(
    "S3ObjectPurgeRequest",
    "tentaflow_ws_handler_s3_object_purge"
);
s3_handler_entry!(
    "S3ObjectPurgeStatusRequest",
    "tentaflow_ws_handler_s3_object_purge_status"
);
s3_handler_entry!(
    "S3ObjectRetentionSetRequest",
    "tentaflow_ws_handler_s3_object_retention_set"
);
s3_handler_entry!(
    "S3ObjectLegalHoldSetRequest",
    "tentaflow_ws_handler_s3_object_legal_hold_set"
);
s3_handler_entry!(
    "S3ObjectTagsSetRequest",
    "tentaflow_ws_handler_s3_object_tags_set"
);
s3_handler_entry!(
    "S3ObjectSearchRequest",
    "tentaflow_ws_handler_s3_object_search"
);
s3_handler_entry!(
    "S3ObjectSearchPartRequest",
    "tentaflow_ws_handler_s3_object_search_part"
);
s3_handler_entry!(
    "S3ObjectDescribeRequest",
    "tentaflow_ws_handler_s3_object_describe"
);
s3_handler_entry!(
    "S3ObjectDescribedRequest",
    "tentaflow_ws_handler_s3_object_described"
);
s3_handler_entry!(
    "S3BucketFieldsSetRequest",
    "tentaflow_ws_handler_s3_bucket_fields_set"
);
s3_handler_entry!(
    "S3BucketTransferSetRequest",
    "tentaflow_ws_handler_s3_bucket_transfer_set"
);
s3_handler_entry!(
    "S3BucketNamingSetRequest",
    "tentaflow_ws_handler_s3_bucket_naming_set"
);
s3_handler_entry!(
    "S3BucketKeepingGetRequest",
    "tentaflow_ws_handler_s3_bucket_keeping_get"
);
s3_handler_entry!(
    "S3BucketKeepingSetRequest",
    "tentaflow_ws_handler_s3_bucket_keeping_set"
);
s3_handler_entry!(
    "S3TransferListRequest",
    "tentaflow_ws_handler_s3_transfer_list"
);
s3_handler_entry!("S3BucketSumsRequest", "tentaflow_ws_handler_s3_bucket_sums");
s3_handler_entry!("S3OccupancyRequest", "tentaflow_ws_handler_s3_occupancy");
s3_handler_entry!("S3SpareListRequest", "tentaflow_ws_handler_s3_spare_list");
s3_handler_entry!(
    "S3BucketRightsRequest",
    "tentaflow_ws_handler_s3_bucket_rights"
);
s3_handler_entry!(
    "S3SharedBucketListRequest",
    "tentaflow_ws_handler_s3_shared_bucket_list"
);
s3_handler_entry!("S3KeyRightsRequest", "tentaflow_ws_handler_s3_key_rights");
s3_handler_entry!(
    "S3ObjectOpenableRequest",
    "tentaflow_ws_handler_s3_object_openable"
);
s3_handler_entry!(
    "S3InstanceOverviewRequest",
    "tentaflow_ws_handler_s3_instance_overview"
);
s3_handler_entry!(
    "S3CertificateGetRequest",
    "tentaflow_ws_handler_s3_certificate_get"
);
s3_handler_entry!(
    "S3BucketConfigGetRequest",
    "tentaflow_ws_handler_s3_bucket_config_get"
);
s3_handler_entry!(
    "S3BucketVersioningSetRequest",
    "tentaflow_ws_handler_s3_bucket_versioning_set"
);
s3_handler_entry!(
    "S3BucketLockSetRequest",
    "tentaflow_ws_handler_s3_bucket_lock_set"
);
s3_handler_entry!(
    "S3BucketCleanupSetRequest",
    "tentaflow_ws_handler_s3_bucket_cleanup_set"
);
s3_handler_entry!(
    "S3BucketCorsSetRequest",
    "tentaflow_ws_handler_s3_bucket_cors_set"
);
s3_handler_entry!(
    "S3SubjectFindRequest",
    "tentaflow_ws_handler_s3_subject_find"
);
s3_handler_entry!(
    "S3BucketTagsSetRequest",
    "tentaflow_ws_handler_s3_bucket_tags_set"
);
s3_handler_entry!(
    "S3BucketAccessGetRequest",
    "tentaflow_ws_handler_s3_bucket_access_get"
);
s3_handler_entry!(
    "S3BucketAccessSetRequest",
    "tentaflow_ws_handler_s3_bucket_access_set"
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::app_gate::test_support;
    use crate::dispatch::state::AppState;
    use crate::services::rbac::OrgContext;
    use std::sync::Arc;
    use tentaflow_protocol::s3::S3Secret;
    use tentaflow_protocol::SessionAuth;

    pub(super) fn ctx(state: &Arc<AppState>, user_id: &str, org_admin: bool) -> HandlerContext {
        ctx_in(state, user_id, org_admin, "org-1", None)
    }

    /// A caller acting in `org`, with the platform account role `role`.
    pub(super) fn ctx_in(
        state: &Arc<AppState>,
        user_id: &str,
        org_admin: bool,
        org: &str,
        role: Option<&str>,
    ) -> HandlerContext {
        let mut permissions = std::collections::HashSet::new();
        if org_admin {
            permissions.insert("org.admin".to_string());
        }
        HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: [7u8; 16],
                role: role.map(str::to_string),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            org_context: Some(OrgContext {
                user_id: user_id.to_string(),
                org_id: org.to_string(),
                role_id: "role-1".to_string(),
                permissions,
            }),
        }
    }

    /// A request through the family's dispatch, organization gate included.
    pub(super) fn send(c: &HandlerContext, p: S3Payload) -> Result<S3Payload, ProtocolError> {
        match s3_dispatch(&MessageBody::S3Body(p), c)? {
            MessageBody::S3Body(reply) => Ok(reply),
            other => panic!("not an S3 reply: {other:?}"),
        }
    }

    /// An instance with one user holding `s3.admin`.
    pub(super) fn instance() -> (Arc<AppState>, String, String) {
        let state = AppState::for_test();
        let inst = test_support::install_app_instance(&state, PACKAGE_ID, "a", &[]);
        // Installed in the callers' organization (owner decision P16).
        repo::s3_instance_org_record(&state.db, &inst, "org-1").unwrap();
        let admin =
            repository::create_user_account(&state.db, "s3-admin", "$test$hash", "s3-admin", "")
                .expect("test user");
        test_support::grant(&state, &inst, &admin, "s3.admin");
        // Keys and buckets name their organization by a foreign key of the
        // sync ledger: the caller's (`ctx`) and a second one.
        for org in ["org-1", "org-2"] {
            state
                .db
                .write()
                .unwrap()
                .execute(
                    "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                     VALUES (?1, ?1, ?1, datetime('now'))",
                    [org],
                )
                .unwrap();
        }
        (state, inst, admin)
    }

    fn audit(state: &Arc<AppState>, prefix: &str) -> Vec<(String, String, String)> {
        let conn = state.db.read().unwrap();
        let mut st = conn
            .prepare(
                "SELECT COALESCE(user_id, ''), action, COALESCE(resource, '') FROM audit_log \
                 WHERE action LIKE ?1 ORDER BY id",
            )
            .unwrap();
        st.query_map([format!("{prefix}%")], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    }

    /// `node` hosts the instance.
    pub(super) fn host(state: &Arc<AppState>, inst: &str, node: &str) {
        let key = format!("{}{node}", repo::S3_NODE_SETTINGS_PREFIX);
        repository::upsert_addon_config_value(&state.db, inst, &key, "{}", false, None).unwrap();
    }

    /// A bucket kept on `node-x`.
    pub(super) fn their_bucket(state: &Arc<AppState>, inst: &str) {
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO s3_buckets (instance_id, bucket, bucket_id, org_id, owner_kind, \
                 owner_id, created_at, home_node, updated_at) \
                 VALUES (?1, 'theirs', 'id-1', 'org-1', 'user', 'u-1', 7, 'node-x', 7)",
                [inst],
            )
            .unwrap();
    }

    /// Review S3-8-1-2 B2: the quota and the archive mark of a bucket are
    /// changed by the node that keeps it. A request that arrives here after
    /// the name went to another node's bucket changes nothing.
    #[test]
    fn a_bucket_of_another_node_is_not_changed_here() {
        let (state, inst, admin) = instance();
        their_bucket(&state, &inst);
        let row = || {
            repo::s3_bucket_get(&state.db, &inst, "theirs")
                .unwrap()
                .unwrap()
        };
        let before = row();
        let ctx = ctx(&state, &admin, true);
        let limits = S3QuotaLimits {
            bytes: Some(1),
            objects: None,
        };
        assert!(bucket_quota_set(&ctx, &inst, "theirs", Some(limits), None).is_err());
        assert_eq!(row(), before, "quota");
        assert!(bucket_set_archive(&ctx, &inst, "theirs", true).is_err());
        assert_eq!(row(), before, "archive mark");
    }

    /// Merge of S3-7 and S3-8: the entry node passes a console request on for
    /// the bucket it found under the name. When the name belongs to another
    /// bucket by the time the request arrives, the request changes nothing and
    /// says the bucket went.
    #[test]
    fn a_request_passed_on_for_a_bucket_that_went_changes_nothing() {
        let (state, inst, admin) = instance();
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO s3_buckets (instance_id, bucket, bucket_id, org_id, owner_kind, \
                 owner_id, created_at, home_node, updated_at) \
                 VALUES (?1, 'ours', 'id-2', 'org-1', 'user', 'u-1', 7, ?2, 7)",
                [inst.as_str(), app::local_node_id().as_str()],
            )
            .unwrap();
        let row = || {
            repo::s3_bucket_get(&state.db, &inst, "ours")
                .unwrap()
                .unwrap()
        };
        let quota = || S3Payload::BucketQuotaSetRequest {
            instance_id: inst.clone(),
            bucket: "ours".into(),
            limits: Some(S3QuotaLimits {
                bytes: Some(1),
                objects: None,
            }),
            project_id: None,
        };
        let bound = |bucket_id: &str, request: S3Payload| S3Payload::BoundRequest {
            bucket_id: bucket_id.into(),
            request: Box::new(request),
        };
        let ctx = ctx(&state, &admin, true);
        let before = row();

        let gone = send(&ctx, bound("id-1", quota())).unwrap_err();
        assert_eq!(gone.code, ProtocolErrorCode::Conflict, "{gone:?}");
        assert_eq!(super::live::why::<()>(Err(gone)), "no_such_bucket");
        assert_eq!(row(), before, "the bucket that has the name now");

        let twice = send(&ctx, bound("id-2", bound("id-2", quota()))).unwrap_err();
        assert_eq!(twice.code, ProtocolErrorCode::BadRequest, "{twice:?}");
        let no_bucket = S3Payload::NodeStatusRequest {
            instance_id: inst.clone(),
        };
        let unbound = send(&ctx, bound("id-2", no_bucket)).unwrap_err();
        assert_eq!(unbound.code, ProtocolErrorCode::BadRequest, "{unbound:?}");
        assert_eq!(row(), before);

        send(&ctx, bound("id-2", quota())).unwrap();
        assert_eq!(row().quota_bytes, Some(1), "the bucket it was meant for");
    }

    /// A host that is gone for good goes with its settings, by an
    /// administrator with a typed confirmation; the answer names the buckets
    /// that stay registered on it. A host that works is not removed.
    #[test]
    fn a_host_that_is_gone_is_removed_and_its_buckets_are_named() {
        let (state, inst, admin) = instance();
        let local = app::local_node_id();
        host(&state, &inst, &local);
        host(&state, &inst, "node-x");
        their_bucket(&state, &inst);
        let remove = |org_admin: bool, node: &str, confirm: &str| {
            send(
                &ctx(&state, &admin, org_admin),
                S3Payload::HostRemoveRequest {
                    instance_id: inst.clone(),
                    node_id: node.into(),
                    confirm: confirm.into(),
                },
            )
        };
        for (what, org_admin, node, confirm) in [
            ("no administrator", false, "node-x", "node-x"),
            ("another confirmation", true, "node-x", "node-y"),
            ("this very node", true, local.as_str(), local.as_str()),
            ("no host", true, "node-y", "node-y"),
        ] {
            assert!(remove(org_admin, node, confirm).is_err(), "{what}");
        }
        let hosts = || repo::s3_instance_nodes(&state.db, &inst).unwrap();
        assert_eq!(hosts().len(), 2);

        let S3Payload::HostRemoveResponse { buckets, .. } =
            remove(true, "node-x", "node-x").unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(buckets, ["theirs"]);
        assert_eq!(hosts(), [local].into());
        assert_eq!(repo::s3_bucket_list(&state.db, &inst).unwrap().len(), 1);
        assert_eq!(audit(&state, "s3.instance.host_remove").len(), 1);
    }

    /// Review S3-8-1-2 I1: a node that waits for the instance's keys from the
    /// first host starts when that host is removed on this very node, which
    /// no ledger entry of another node tells about.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn removing_the_first_host_here_starts_the_instance_that_waited_for_it() {
        let (state, inst, admin) = instance();
        host(&state, &inst, "node-x");
        // The path is refused by a start, and by nothing before it: the
        // error tells that one was tried.
        let mut settings =
            serde_json::to_value(app::default_settings("relative/volume".into())).unwrap();
        settings["host_since"] = 1.into();
        let key = format!("{}{}", repo::S3_NODE_SETTINGS_PREFIX, app::local_node_id());
        let settings = settings.to_string();
        repository::upsert_addon_config_value(&state.db, &inst, &key, &settings, false, None)
            .unwrap();
        let data = tempfile::tempdir().unwrap();
        assert!(!app::start(&state.db, &inst, data.path()).unwrap());
        let why = || app::last_error(&inst).unwrap_or_default();
        assert!(why().contains("waits for the instance's keys"), "{}", why());

        send(
            &ctx(&state, &admin, true),
            S3Payload::HostRemoveRequest {
                instance_id: inst.clone(),
                node_id: "node-x".into(),
                confirm: "node-x".into(),
            },
        )
        .unwrap();
        let tried = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !why().contains("absolute path") {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        });
        assert!(tried.await.is_ok(), "still waits: {}", why());
    }

    /// Audit S3-8-1-3 W2: where the events of a bucket go is told to its
    /// administrators only, by the node that keeps it and by the one that
    /// passes the request on.
    #[test]
    fn the_events_of_a_bucket_are_shown_to_its_administrators_only() {
        let (state, inst, admin) = instance();
        their_bucket(&state, &inst);
        let reader =
            repository::create_user_account(&state.db, "s3-reader", "$test$hash", "s3-reader", "")
                .unwrap();
        test_support::grant(&state, &inst, &reader, "s3.read");
        let request = S3Payload::BucketEventsGetRequest {
            instance_id: inst.clone(),
            bucket: "theirs".into(),
        };
        for (who, refused) in [(&reader, true), (&admin, false)] {
            let c = ctx(&state, who, false);
            let here = bucket_events_get(&c, &inst, "theirs").unwrap_err();
            assert_eq!(
                here.code == ProtocolErrorCode::PolicyDenied,
                refused,
                "{here:?}"
            );
            let passed_on = require_home_request(&c, &request);
            assert_eq!(passed_on.is_err(), refused, "{passed_on:?}");
        }
    }

    /// Audit S3-8-1 A-2: a console user without rights on a bucket another
    /// node keeps gets the answer for a bucket that does not exist: not where
    /// it is, nor that it is.
    #[test]
    fn a_user_without_rights_learns_nothing_about_a_bucket_of_another_node() {
        let (state, inst, _admin) = instance();
        host(&state, &inst, "node-x");
        their_bucket(&state, &inst);
        let nobody =
            repository::create_user_account(&state.db, "s3-nobody", "$test$hash", "s3-nobody", "")
                .unwrap();
        test_support::grant(&state, &inst, &nobody, "s3.read");
        let c = ctx(&state, &nobody, false);
        let requests = |bucket: &str| {
            let (instance_id, bucket) = (inst.clone(), bucket.to_string());
            [
                S3Payload::BucketDeleteRequest {
                    instance_id: instance_id.clone(),
                    name: bucket.clone(),
                },
                S3Payload::AclClearRequest {
                    instance_id,
                    bucket,
                    subject_type: "user".into(),
                    subject_id: "u-1".into(),
                    action: "read".into(),
                },
            ]
        };
        for (kept, missing) in requests("theirs").into_iter().zip(requests("nothing")) {
            let (kept, missing) = (send(&c, kept).unwrap_err(), send(&c, missing).unwrap_err());
            assert_eq!(
                (kept.code, kept.message.clone()),
                (missing.code, missing.message)
            );
            assert!(!kept.message.contains("node-x"));
        }
    }

    /// Instance settings, instance keys, sessions, key bundles and switching
    /// SSE-S3 off for a bucket need `s3.admin` AND organization admin
    /// (audit W5, D11, plan decision P9); `s3.admin` alone is refused before
    /// anything is read or changed.
    #[test]
    fn instance_security_requests_need_an_organization_admin() {
        let (state, inst, admin) = instance();
        let secret = || S3Secret::new("correct horse battery staple");
        let settings = S3SecuritySettings {
            block_public_access: true,
            sts_enabled: true,
            sts_max_session_secs: 3600,
            sts_not_before_ms: 0,
        };
        let plain = ctx(&state, &admin, false);
        let refused = [
            security_set(&plain, &inst, settings).unwrap_err(),
            kek_rotate(&plain, &inst).unwrap_err(),
            sts_rotate(&plain, &inst).unwrap_err(),
            sts_revoke(&plain, &inst, None).unwrap_err(),
            key_bundle_export(&plain, &inst, &secret()).unwrap_err(),
            key_bundle_import(&plain, &inst, "bundle", &secret()).unwrap_err(),
            bucket_encryption_set(&plain, &inst, "b1", "none").unwrap_err(),
        ];
        for e in refused {
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{e:?}");
            assert_eq!(e.message, "org Admin role required");
        }
        // An organization admin without `s3.admin` on the instance is refused
        // as well, and so is a key holder for the policy and the SSE opt-out.
        let outsider = ctx(&state, "someone-else", true);
        assert_eq!(
            sts_revoke(&outsider, &inst, None).unwrap_err().code,
            ProtocolErrorCode::PolicyDenied
        );
        let holder =
            repository::create_user_account(&state.db, "s3-user", "$test$hash", "s3-user", "")
                .expect("test user");
        test_support::grant(&state, &inst, &holder, "s3.keys");
        let holder = ctx(&state, &holder, false);
        for e in [
            bucket_policy_set(&holder, &inst, "b1", Some("{}"), false).unwrap_err(),
            bucket_encryption_set(&holder, &inst, "b1", "none").unwrap_err(),
        ] {
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{e:?}");
        }
        assert!(audit(&state, "s3.").is_empty());
        assert_eq!(
            app::security::settings(&state.db, &inst).unwrap(),
            tentaflow_s3::SecuritySettings::default()
        );
        // Both: the gate lets the request through (the instance does not run
        // here, which is the next check).
        let both = ctx(&state, &admin, true);
        assert_eq!(
            bucket_encryption_set(&both, &inst, "b1", "none")
                .unwrap_err()
                .code,
            ProtocolErrorCode::AppUnavailable
        );
    }

    /// Switching STS off and on moves the session cutoff each time; a caller
    /// cannot set it; revoking every session moves it again; each step leaves
    /// an audit row naming the administrator (audit W5).
    #[test]
    fn sts_switches_and_revocations_end_older_sessions_and_are_audited() {
        let (state, inst, admin) = instance();
        let c = ctx(&state, &admin, true);
        let wanted = |on: bool| S3SecuritySettings {
            block_public_access: true,
            sts_enabled: on,
            sts_max_session_secs: 3600,
            // Ignored: only the server moves the cutoff.
            sts_not_before_ms: 1,
        };
        // STS is on by default: the same state keeps the cutoff at zero.
        let S3Payload::SecuritySetResponse { settings: same, .. } =
            security_set(&c, &inst, wanted(true)).unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(same.sts_not_before_ms, 0, "{same:?}");
        let S3Payload::SecuritySetResponse { settings: off, .. } =
            security_set(&c, &inst, wanted(false)).unwrap()
        else {
            panic!("wrong answer")
        };
        assert!(off.sts_not_before_ms > 1, "{off:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
        let S3Payload::SecuritySetResponse { settings: on, .. } =
            security_set(&c, &inst, wanted(true)).unwrap()
        else {
            panic!("wrong answer")
        };
        assert!(on.sts_not_before_ms > off.sts_not_before_ms, "{on:?}");
        // The same STS state again keeps the cutoff.
        let S3Payload::SecuritySetResponse {
            settings: again, ..
        } = security_set(&c, &inst, wanted(true)).unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(again.sts_not_before_ms, on.sts_not_before_ms);

        std::thread::sleep(std::time::Duration::from_millis(5));
        let S3Payload::StsRevokeResponse {
            revoked_before_ms,
            parent_access_key_id,
            ..
        } = sts_revoke(&c, &inst, None).unwrap()
        else {
            panic!("wrong answer")
        };
        assert!(parent_access_key_id.is_none());
        assert!(revoked_before_ms > on.sts_not_before_ms);
        let stored = app::security::settings(&state.db, &inst).unwrap();
        assert_eq!(stored.sts_not_before_ms, revoked_before_ms);
        assert!(stored.sts_enabled);
        // A parent key that is not a key of this instance is refused.
        assert_eq!(
            sts_revoke(&c, &inst, Some("AKNOSUCHKEY")).unwrap_err().code,
            ProtocolErrorCode::NotFound
        );
        let resource = format!("s3_instance:{inst}");
        assert_eq!(
            audit(&state, "s3."),
            vec![
                (admin.clone(), "s3.security.set".into(), resource.clone()),
                (admin.clone(), "s3.security.set".into(), resource.clone()),
                (admin.clone(), "s3.security.set".into(), resource.clone()),
                (admin.clone(), "s3.security.set".into(), resource.clone()),
                (admin.clone(), "s3.sts.revoke".into(), resource),
            ]
        );
    }

    /// A member of the callers' organization (`ctx`), without permissions.
    fn member(state: &Arc<AppState>, name: &str) -> String {
        let id = repository::create_user_account(&state.db, name, "$test$hash", name, "")
            .expect("test user");
        let role = "role-org-viewer";
        crate::services::org::repo::add_membership(&state.db, "org-1", &id, role, &id).unwrap();
        id
    }

    pub(super) fn new_user(
        state: &Arc<AppState>,
        inst: &str,
        name: &str,
        perms: &[&str],
    ) -> String {
        let id = repository::create_user_account(&state.db, name, "$test$hash", name, "")
            .expect("test user");
        for p in perms {
            test_support::grant(state, inst, &id, p);
        }
        id
    }

    fn own_key(c: &HandlerContext, inst: &str, name: &str) -> String {
        let spec = tentaflow_protocol::s3::S3KeySpec {
            kind: "user".into(),
            name: name.into(),
            project_id: None,
            scope: tentaflow_protocol::s3::S3KeyScope {
                buckets: vec![],
                prefixes: vec![],
                actions: vec![],
                create_buckets: false,
                source_ips: vec![],
            },
            expires_at_ms: None,
        };
        let S3Payload::KeyCreateResponse { key, .. } = key_create(c, inst, &spec, &[]).unwrap()
        else {
            panic!("wrong answer")
        };
        key.access_key_id
    }

    /// The owner of a key ends the sessions of that key, also when rotating
    /// its secret after a leak, without being an administrator; another
    /// user's key and all sessions of the instance stay out of reach;
    /// `s3.admin` may end any one key's sessions (audit S3-6-2 N14).
    #[test]
    fn a_key_owner_ends_the_sessions_of_their_own_key_only() {
        let (state, inst, admin) = instance();
        let owner = new_user(&state, &inst, "s3-owner", &["s3.keys"]);
        let other = new_user(&state, &inst, "s3-other", &["s3.keys"]);
        test_support::grant(&state, &inst, &admin, "s3.keys");
        let owner_c = ctx(&state, &owner, false);
        let mine = own_key(&owner_c, &inst, "mine");
        let theirs = own_key(&ctx(&state, &other, false), &inst, "theirs");

        let S3Payload::StsRevokeResponse {
            revoked_before_ms,
            parent_access_key_id,
            ..
        } = sts_revoke(&owner_c, &inst, Some(&mine)).unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(parent_access_key_id.as_deref(), Some(mine.as_str()));
        let revoked = app::security::session_revocations(&state.db, &inst).unwrap();
        assert_eq!(revoked[&mine], revoked_before_ms);
        assert!(!revoked.contains_key(&theirs));
        for refused in [
            sts_revoke(&owner_c, &inst, Some(&theirs)).unwrap_err(),
            sts_revoke(&owner_c, &inst, None).unwrap_err(),
        ] {
            assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied, "{refused:?}");
        }
        sts_revoke(&ctx(&state, &admin, false), &inst, Some(&theirs)).unwrap();

        // Rotating with `revoke_sessions` ends the sessions first.
        std::thread::sleep(std::time::Duration::from_millis(5));
        key_rotate(&owner_c, &inst, &mine, 0, true, None).unwrap();
        let later = app::security::session_revocations(&state.db, &inst).unwrap()[&mine];
        assert!(later > revoked_before_ms);
        let resources: Vec<(String, String)> = audit(&state, "s3.sts.revoke")
            .into_iter()
            .map(|(user, _, resource)| (user, resource))
            .collect();
        assert_eq!(
            resources,
            vec![
                (owner.clone(), format!("s3_key:{mine}")),
                (admin.clone(), format!("s3_key:{theirs}")),
                (owner.clone(), format!("s3_key:{mine}")),
            ]
        );
        assert!(
            app::security::settings(&state.db, &inst)
                .unwrap()
                .sts_not_before_ms
                == 0
        );
    }

    /// Disabling a key revokes its sessions before the key row changes: when
    /// the key update fails, the sessions are still revoked (audit S3-6-2
    /// W8).
    #[test]
    fn disabling_a_key_revokes_its_sessions_even_when_the_key_update_fails() {
        let (state, inst, admin) = instance();
        test_support::grant(&state, &inst, &admin, "s3.keys");
        let c = ctx(&state, &admin, false);
        let key = own_key(&c, &inst, "k");
        repository::with_writer_tx(&state.db, |tx| {
            Ok(tx.execute_batch(
                "CREATE TRIGGER fail BEFORE UPDATE ON s3_access_keys \
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )?)
        })
        .unwrap();
        assert!(key_set_status(&c, &inst, &key, false).is_err());
        let revoked = app::security::session_revocations(&state.db, &inst).unwrap();
        assert!(revoked.contains_key(&key), "{revoked:?}");
    }

    /// Review S3-8-1 B4: a key deleted or switched off by somebody else while a
    /// request about it runs (here between the revocation of its sessions and
    /// the change itself) is neither made again nor given a successor.
    #[test]
    fn a_request_about_a_key_that_went_meanwhile_does_not_bring_it_back() {
        let (state, inst, admin) = instance();
        test_support::grant(&state, &inst, &admin, "s3.keys");
        let c = ctx(&state, &admin, false);
        let meanwhile = |what: &str| {
            repository::with_writer_tx(&state.db, |tx| {
                Ok(tx.execute_batch(&format!(
                    "DROP TRIGGER IF EXISTS meanwhile; \
                     CREATE TRIGGER meanwhile AFTER INSERT ON addon_config BEGIN {what}; END;"
                ))?)
            })
            .unwrap();
        };
        let keys = || -> Vec<(String, String)> {
            repo::s3_key_list(&state.db, &inst)
                .unwrap()
                .into_iter()
                .map(|k| (k.access_key_id, k.status))
                .collect()
        };
        for change in ["disable", "rotate"] {
            let key = own_key(&c, &inst, change);
            meanwhile(&format!(
                "DELETE FROM s3_access_keys WHERE access_key_id = '{key}'"
            ));
            let refused = match change {
                "disable" => key_set_status(&c, &inst, &key, false).unwrap_err(),
                _ => key_rotate(&c, &inst, &key, 60, true, None).unwrap_err(),
            };
            assert_eq!(refused.code, ProtocolErrorCode::NotFound, "{refused:?}");
            assert_eq!(refused.message, "no such key");
            assert_eq!(keys(), [], "{change} brought a key back");
        }
        let key = own_key(&c, &inst, "off");
        meanwhile("UPDATE s3_access_keys SET status = 'inactive'");
        key_rotate(&c, &inst, &key, 60, true, None).unwrap_err();
        assert_eq!(keys(), [(key, "inactive".to_string())]);
    }

    fn bucket_row(inst: &str, name: &str, org: &str) -> repo::DbS3Bucket {
        repo::DbS3Bucket {
            instance_id: inst.into(),
            bucket: name.into(),
            bucket_id: format!("{:0>32}", name.len()),
            org_id: org.into(),
            owner_kind: "user".into(),
            owner_id: "u-somebody".into(),
            project_id: None,
            created_at: 1,
            versioning: "off".into(),
            object_lock_enabled: false,
            default_retention_json: None,
            lifecycle_json: None,
            policy_json: None,
            cors_json: None,
            sse_default: "sse-s3".into(),
            quota_bytes: None,
            quota_objects: None,
            tags_json: None,
            home_node: "n1".into(),
            replica_node: None,
            generation: 1,
            updated_at: 1,
            compliance_archive: false,
            registered_at: 1,
        }
    }

    /// `s3.admin` administers the buckets of its own organization only: the
    /// Public Access Block and the ACL of another organization's bucket on
    /// the same instance are refused (audit S3-6-2 N19).
    #[test]
    fn an_s3_admin_administers_only_the_buckets_of_their_organization() {
        let (state, inst, admin) = instance();
        repo::s3_bucket_insert(&state.db, &bucket_row(&inst, "ours", "org-1"), None, None).unwrap();
        repo::s3_bucket_insert(
            &state.db,
            &bucket_row(&inst, "theirs-b", "org-2"),
            None,
            None,
        )
        .unwrap();
        let c = ctx(&state, &admin, false);
        let block = Some(S3PublicAccessBlock::default());
        let jan = member(&state, "jan");
        // Past the gate: the instance does not run here, the next check.
        assert_eq!(
            bucket_public_access_block_set(&c, &inst, "ours", block)
                .unwrap_err()
                .code,
            ProtocolErrorCode::AppUnavailable
        );
        let grant = S3AclGrant {
            subject_type: "user".into(),
            subject_id: jan,
            action: "read".into(),
            effect: "allow".into(),
        };
        for e in [
            bucket_public_access_block_set(&c, &inst, "theirs-b", block).unwrap_err(),
            acl_set(&c, &inst, "theirs-b", &grant).unwrap_err(),
        ] {
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{e:?}");
        }
        acl_set(&c, &inst, "ours", &grant).unwrap();
    }

    /// Owner decision P13: the keys of a removed instance are listed for the
    /// administrator of its organization only, exported as a bundle of its
    /// KEKs, and purged with a typed confirmation; each step is audited.
    #[test]
    fn keys_of_a_removed_instance_stay_until_their_organization_purges_them() {
        let (state, _inst, admin) = instance();
        let cipher = state.settings_cipher.clone();
        for (gone, org) in [("s3-gone0001", "org-1"), ("s3-gone0002", "org-2")] {
            app::security::create_first(&state.db, &cipher, gone, "kek").unwrap();
            app::security::create_first(&state.db, &cipher, gone, "sts").unwrap();
            repo::s3_instance_purge(&state.db, gone, org, None, None).unwrap();
        }
        let plain = ctx(&state, &admin, false);
        assert_eq!(
            removed_instance_keys_list(&plain).unwrap_err().code,
            ProtocolErrorCode::PolicyDenied
        );
        let c = ctx(&state, &admin, true);
        let S3Payload::RemovedInstanceKeysListResponse { instances } =
            removed_instance_keys_list(&c).unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].instance_id, "s3-gone0001");
        assert_eq!(instances[0].keys.len(), 2);

        let secret = S3Secret::new("correct horse battery staple");
        assert_eq!(
            removed_instance_keys_export(&c, "s3-gone0002", &secret)
                .unwrap_err()
                .code,
            ProtocolErrorCode::NotFound
        );
        let S3Payload::RemovedInstanceKeysExportResponse {
            bundle, key_ids, ..
        } = removed_instance_keys_export(&c, "s3-gone0001", &secret).unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(key_ids.len(), 1);
        assert!(key_ids[0].starts_with("kek:"));
        assert_eq!(
            app::key_bundle::open(&bundle, secret.expose())
                .unwrap()
                .instance_id,
            "s3-gone0001"
        );

        assert_eq!(
            removed_instance_keys_purge(&c, "s3-gone0001", "s3-gone")
                .unwrap_err()
                .code,
            ProtocolErrorCode::BadRequest
        );
        assert_eq!(
            removed_instance_keys_purge(&c, "s3-gone0002", "s3-gone0002")
                .unwrap_err()
                .code,
            ProtocolErrorCode::NotFound
        );
        let S3Payload::RemovedInstanceKeysPurgeResponse { purged, .. } =
            removed_instance_keys_purge(&c, "s3-gone0001", "s3-gone0001").unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(purged, 2);
        let S3Payload::RemovedInstanceKeysListResponse { instances } =
            removed_instance_keys_list(&c).unwrap()
        else {
            panic!("wrong answer")
        };
        assert!(instances.is_empty());
        assert_eq!(
            repo::s3_instance_key_list(&state.db, Some("s3-gone0002"))
                .unwrap()
                .len(),
            2
        );
        let actions: Vec<String> = audit(&state, "s3.removed_instance.")
            .into_iter()
            .map(|(user, action, _)| format!("{action} {user}"))
            .collect();
        assert_eq!(
            actions,
            vec![
                format!("s3.removed_instance.keys_export {admin}"),
                format!("s3.removed_instance.keys_purge {admin}"),
            ]
        );
    }

    const ORPHAN: &str = "0123456789abcdef0123456789abcdef";

    fn volume_requests(inst: &str, confirm: &str) -> Vec<S3Payload> {
        vec![
            S3Payload::VolumeOrphansRequest {
                instance_id: inst.into(),
            },
            S3Payload::VolumeOrphanAdoptRequest {
                instance_id: inst.into(),
                bucket_id: ORPHAN.into(),
                name: Some("restored".into()),
                owner_access_key_id: None,
                confirm: confirm.into(),
            },
            S3Payload::VolumeOrphanPurgeRequest {
                instance_id: inst.into(),
                bucket_id: ORPHAN.into(),
                confirm: confirm.into(),
            },
            S3Payload::VolumeClaimRequest {
                instance_id: inst.into(),
                confirm: confirm.into(),
            },
        ]
    }

    /// Owner decision P20: keys and buckets of the instance recorded for
    /// another organization than the instance's are listed in the node
    /// status for a platform administrator, and for nobody else.
    #[test]
    fn the_node_status_lists_another_organization_for_platform_admins() {
        let (state, inst, admin) = instance();
        let (foreign, _) = keys::create(
            &state.db,
            &state.settings_cipher,
            &inst,
            "org-2",
            &tentaflow_protocol::s3::S3KeySpec {
                kind: "user".into(),
                name: "left over".into(),
                project_id: None,
                scope: Default::default(),
                expires_at_ms: None,
            },
            &[],
            Some(admin.as_str()),
            &admin,
            None,
        )
        .unwrap();
        repo::s3_bucket_insert(&state.db, &bucket_row(&inst, "ours", "org-1"), None, None).unwrap();
        let mut theirs = bucket_row(&inst, "theirs", "org-2");
        theirs.bucket_id = "00000000000000000000000000000b20".into();
        repo::s3_bucket_insert(&state.db, &theirs, None, None).unwrap();
        let status = |c: &HandlerContext| match send(
            c,
            S3Payload::NodeStatusRequest {
                instance_id: inst.clone(),
            },
        )
        .unwrap()
        {
            S3Payload::NodeStatusResponse {
                foreign_org_keys,
                foreign_org_buckets,
                ..
            } => (foreign_org_keys, foreign_org_buckets),
            other => panic!("{other:?}"),
        };
        let platform = ctx_in(&state, &admin, false, "org-1", Some("admin"));
        let entry = |name: &str| S3ForeignOrgEntry {
            name: name.into(),
            org_id: "org-2".into(),
        };
        assert_eq!(
            status(&platform),
            (vec![entry(&foreign.access_key_id)], vec![entry("theirs")])
        );
        assert_eq!(status(&ctx(&state, &admin, true)), (vec![], vec![]));
    }

    /// Owner decision P16 (audit S3-6-3 N23, N31): an instance belongs to
    /// the organization it was installed in. Every request of a member of
    /// another organization is refused before its handler runs, also with
    /// `s3.admin` and organization admin rights, with an audit entry naming
    /// both organizations; the instance's own organization passes. An
    /// instance installed before its organization was recorded belongs to
    /// the default one, the only one native applications are installed in.
    #[test]
    fn requests_from_another_organization_are_refused_and_audited() {
        let (state, inst, admin) = instance();
        let foreign = ctx_in(&state, &admin, true, "org-2", None);
        let mut requests = volume_requests(&inst, ORPHAN);
        requests.extend([
            S3Payload::KeyListRequest {
                instance_id: inst.clone(),
            },
            S3Payload::NodeStatusRequest {
                instance_id: inst.clone(),
            },
            S3Payload::BucketListRequest {
                instance_id: inst.clone(),
            },
            S3Payload::StsRevokeRequest {
                instance_id: inst.clone(),
                parent_access_key_id: None,
            },
        ]);
        let n = requests.len();
        for r in requests {
            let e = send(&foreign, r.clone()).unwrap_err();
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{r:?}: {e:?}");
            assert_eq!(e.message, "the instance belongs to another organization");
        }
        let refused = audit(&state, "s3.org.refused");
        assert_eq!(refused.len(), n);
        assert!(refused
            .iter()
            .all(|(user, _, res)| user == &admin && res == &format!("s3_instance:{inst}")));
        // Nothing past the gate ran: no revocation was written.
        assert!(
            app::security::settings(&state.db, &inst)
                .unwrap()
                .sts_not_before_ms
                == 0
        );
        // The instance's own organization passes the gate (the instance
        // does not run here, the next check).
        let own = ctx(&state, &admin, true);
        assert_eq!(
            send(&own, volume_requests(&inst, ORPHAN).remove(0))
                .unwrap_err()
                .code,
            ProtocolErrorCode::AppUnavailable
        );
        // Recorded once: a later record does not move the instance.
        repo::s3_instance_org_record(&state.db, &inst, "org-2").unwrap();
        assert_eq!(
            repo::s3_instance_org(&state.db, &inst).unwrap().as_deref(),
            Some("org-1")
        );
        // Without a record: the default organization.
        let older = test_support::install_app_instance(&state, PACKAGE_ID, "b", &[]);
        assert_eq!(
            repo::s3_instance_org(&state.db, &older).unwrap().as_deref(),
            Some(crate::services::org::DEFAULT_ORG_ID)
        );
        assert_eq!(
            send(&own, S3Payload::KeyListRequest { instance_id: older })
                .unwrap_err()
                .code,
            ProtocolErrorCode::PolicyDenied
        );
    }

    /// Audit S3-6-3 N31: the volume requests of the instance's own
    /// organization. Listing orphans needs `s3.admin`; adopting, purging
    /// and claiming need organization admin as well; a wrong purge
    /// confirmation is refused before anything is read; nothing is
    /// audited for a refusal.
    #[test]
    fn volume_requests_need_s3_admin_and_organization_admin() {
        let (state, inst, admin) = instance();
        let reader = new_user(&state, &inst, "s3-reader", &["s3.read", "s3.keys"]);
        for r in volume_requests(&inst, ORPHAN) {
            let e = send(&ctx(&state, &reader, true), r.clone()).unwrap_err();
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{r:?}: {e:?}");
        }
        let plain = ctx(&state, &admin, false);
        let mut requests = volume_requests(&inst, ORPHAN).into_iter();
        assert_eq!(
            send(&plain, requests.next().unwrap()).unwrap_err().code,
            ProtocolErrorCode::AppUnavailable
        );
        for r in requests {
            let e = send(&plain, r.clone()).unwrap_err();
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{r:?}");
            assert_eq!(e.message, "org Admin role required");
        }
        let both = ctx(&state, &admin, true);
        assert_eq!(
            send(&both, volume_requests(&inst, "not-the-id").remove(2))
                .unwrap_err()
                .code,
            ProtocolErrorCode::BadRequest
        );
        assert!(audit(&state, "s3.volume").is_empty());
        assert!(audit(&state, "s3.bucket.adopt").is_empty());
    }

    /// A volume whose identity file names `holder`.
    fn volume_held_by(volume: &std::path::Path, holder: &str) {
        std::fs::create_dir_all(volume.join(".tfs3")).unwrap();
        std::fs::write(
            volume.join(".tfs3").join("format.json"),
            serde_json::to_string(&tentaflow_s3::store::volume::FormatFile {
                format: tentaflow_s3::store::volume::FORMAT_VERSION,
                instance_id: holder.to_string(),
                node_id: "node-x".into(),
                created_ms: 1,
            })
            .unwrap(),
        )
        .unwrap();
    }

    /// Stores this node's settings for `inst` as they are, unchecked.
    fn volume_settings(state: &AppState, inst: &str, volume_path: &str) {
        let settings = tentaflow_protocol::s3::S3NodeSettings {
            volume_path: volume_path.to_string(),
            bind: "127.0.0.1:0".into(),
            plain_bind: None,
            region: "us-east-1".into(),
            tls_cert_path: None,
            tls_key_path: None,
            public_url: None,
            durability: "strict".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
            enabled: true,
            index_db: None,
        };
        repository::upsert_addon_config_value(
            &state.db,
            inst,
            &format!("{}{}", repo::S3_NODE_SETTINGS_PREFIX, app::local_node_id()),
            &serde_json::to_string(&settings).unwrap(),
            false,
            None,
        )
        .unwrap();
    }

    /// Review S3-6-4 B5: the claim checks the volume location before it
    /// rewrites the identity file; a refused location leaves the volume as
    /// it was.
    #[cfg(unix)]
    #[test]
    fn a_claim_checks_the_volume_location_first() {
        let (state, inst, admin) = instance();
        let data_dir = app::instance_data_dir(&inst).unwrap();
        let volume = data_dir.join("volume");
        volume_held_by(&volume, "s3-gone00b5");
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&data_dir, &link).unwrap();
        let both = ctx(&state, &admin, true);
        for path in [link.join("volume"), link.join("volume/../volume")] {
            volume_settings(&state, &inst, &path.display().to_string());
            let e = send(
                &both,
                S3Payload::VolumeClaimRequest {
                    instance_id: inst.clone(),
                    confirm: "s3-gone00b5".into(),
                },
            )
            .unwrap_err();
            assert_eq!(e.code, ProtocolErrorCode::BadRequest, "{e:?}");
            assert!(
                e.message.contains("overlaps") || e.message.contains("'..'"),
                "{}",
                e.message
            );
        }
        assert!(audit(&state, "s3.volume.claim").is_empty());
        let held = tentaflow_s3::store::volume::identity(&volume)
            .unwrap()
            .unwrap();
        assert_eq!(held.instance_id, "s3-gone00b5");
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Audit S3-6-3 N22: a volume whose identity names an instance that is
    /// still installed (it may run on it, here or on a node that sees the
    /// same path) is not claimed: that instance has to be removed first.
    #[test]
    fn a_volume_of_an_installed_instance_is_not_claimed() {
        let (state, inst, admin) = instance();
        let other = test_support::install_app_instance(&state, PACKAGE_ID, "b", &[]);
        let dir = tempfile::tempdir().unwrap();
        let volume = dir.path().join("volume");
        volume_held_by(&volume, &other);
        volume_settings(&state, &inst, &volume.display().to_string());
        let both = ctx(&state, &admin, true);
        let e = send(
            &both,
            S3Payload::VolumeClaimRequest {
                instance_id: inst.clone(),
                confirm: other.clone(),
            },
        )
        .unwrap_err();
        assert_eq!(e.code, ProtocolErrorCode::Conflict, "{e:?}");
        assert!(e.message.contains("remove it first"), "{}", e.message);
        assert!(audit(&state, "s3.volume.claim").is_empty());
        let held = tentaflow_s3::store::volume::identity(&volume)
            .unwrap()
            .unwrap();
        assert_eq!(held.instance_id, other);
    }

    /// Owner decision P17 (audit S3-6-3 N27): keys of an instance removed
    /// before its organization was recorded reliably are shown, exported
    /// and purged by a platform administrator only; an organization
    /// administrator, even of the organization the row names, does not see
    /// them.
    #[test]
    fn keys_of_a_removal_without_a_trusted_organization_are_for_platform_admins() {
        let (state, _inst, admin) = instance();
        let cipher = state.settings_cipher.clone();
        let gone = "s3-gone0003";
        app::security::create_first(&state.db, &cipher, gone, "kek").unwrap();
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO s3_removed_instances (instance_id, org_id, removed_at, org_trusted) \
                 VALUES (?1, 'org-1', 1, 0)",
                [gone],
            )
            .unwrap();
        let listed = |c: &HandlerContext| -> Vec<(String, bool)> {
            let S3Payload::RemovedInstanceKeysListResponse { instances } =
                removed_instance_keys_list(c).unwrap()
            else {
                panic!("wrong answer")
            };
            instances
                .into_iter()
                .map(|i| (i.instance_id, i.org_trusted))
                .collect()
        };
        let org_admin = ctx(&state, &admin, true);
        assert!(listed(&org_admin).is_empty());
        let secret = S3Secret::new("correct horse battery staple");
        assert_eq!(
            removed_instance_keys_export(&org_admin, gone, &secret)
                .unwrap_err()
                .code,
            ProtocolErrorCode::NotFound
        );
        assert_eq!(
            removed_instance_keys_purge(&org_admin, gone, gone)
                .unwrap_err()
                .code,
            ProtocolErrorCode::NotFound
        );
        let platform = ctx_in(&state, &admin, false, "org-2", Some("admin"));
        assert_eq!(listed(&platform), vec![(gone.to_string(), false)]);
        removed_instance_keys_export(&platform, gone, &secret).unwrap();
        let S3Payload::RemovedInstanceKeysPurgeResponse {
            purged, node_id, ..
        } = removed_instance_keys_purge(&platform, gone, gone).unwrap()
        else {
            panic!("wrong answer")
        };
        assert_eq!(purged, 1);
        assert_eq!(node_id, app::local_node_id());
        assert_eq!(
            repo::s3_removed_instance_purges_page(&state.db, "", 10).unwrap(),
            vec![gone.to_string()]
        );
        // A user with neither role is refused outright.
        assert_eq!(
            removed_instance_keys_list(&ctx(&state, &admin, false))
                .unwrap_err()
                .code,
            ProtocolErrorCode::PolicyDenied
        );
    }

    /// Review S3-6-3 W11: enabling a key again revokes its sessions once
    /// more, so a session issued between the revocation and the disable
    /// does not come back with the key.
    #[test]
    fn enabling_a_key_again_revokes_sessions_issued_before_the_disable() {
        let (state, inst, admin) = instance();
        test_support::grant(&state, &inst, &admin, "s3.keys");
        let c = ctx(&state, &admin, false);
        let key = own_key(&c, &inst, "k");
        key_set_status(&c, &inst, &key, false).unwrap();
        let at_disable = app::security::session_revocations(&state.db, &inst).unwrap()[&key];
        // A session issued in the gap is stamped one past that threshold.
        let gap_session = at_disable + 1;
        std::thread::sleep(std::time::Duration::from_millis(2));
        key_set_status(&c, &inst, &key, true).unwrap();
        let at_enable = app::security::session_revocations(&state.db, &inst).unwrap()[&key];
        assert!(gap_session <= at_enable, "{gap_session} > {at_enable}");
        assert_eq!(audit(&state, "s3.sts.revoke").len(), 2);
    }

    /// Owner decision P18 (review S3-6-3 W12): in the console as in the S3
    /// API, a user with an ACL `admin` on a bucket administers its ACL
    /// without `s3.admin`; the owner is stopped by an ACL deny row.
    #[test]
    fn an_acl_admin_administers_the_bucket_acl_in_the_console() {
        let (state, inst, _admin) = instance();
        let bob = new_user(&state, &inst, "s3-bob", &["s3.keys"]);
        let jan = member(&state, "jan");
        let mut row = bucket_row(&inst, "data", "org-1");
        row.owner_id = "u-owner".into();
        repo::s3_bucket_insert(&state.db, &row, None, None).unwrap();
        let grant = |id: &str, effect: &str| S3AclGrant {
            subject_type: "user".into(),
            subject_id: id.into(),
            action: "read".into(),
            effect: effect.into(),
        };
        let c = ctx(&state, &bob, false);
        assert_eq!(
            acl_set(&c, &inst, "data", &grant(&jan, "allow"))
                .unwrap_err()
                .code,
            ProtocolErrorCode::PolicyDenied
        );
        repository::resource_permissions::set_with_action(
            &state.db,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(&inst, &row.bucket_id),
            "user",
            &bob,
            "admin",
            "allow",
        )
        .unwrap();
        acl_set(&c, &inst, "data", &grant(&jan, "allow")).unwrap();
    }

    /// Audit S3-6-3 N23: a key that names another organization (a row
    /// replicated from it) is neither listed nor managed here, not even by
    /// its own user or this organization's `s3.admin`.
    #[test]
    fn a_key_of_another_organization_is_not_managed_here() {
        let (state, inst, admin) = instance();
        test_support::grant(&state, &inst, &admin, "s3.keys");
        let c = ctx(&state, &admin, false);
        let key = own_key(&c, &inst, "k");
        state
            .db
            .write()
            .unwrap()
            .execute(
                "UPDATE s3_access_keys SET org_id = 'org-2' WHERE access_key_id = ?1",
                [&key],
            )
            .unwrap();
        repo::bump_s3_generation();
        for e in [
            key_set_status(&c, &inst, &key, false).unwrap_err(),
            key_rotate(&c, &inst, &key, 0, false, None).unwrap_err(),
            key_delete(&c, &inst, &key).unwrap_err(),
        ] {
            assert_eq!(e.code, ProtocolErrorCode::PolicyDenied, "{e:?}");
            assert_eq!(e.message, "the key belongs to another organization");
        }
        let S3Payload::KeyListResponse { keys, .. } = key_list(&c, &inst).unwrap() else {
            panic!("wrong answer")
        };
        assert!(keys.iter().all(|k| k.access_key_id != key), "{keys:?}");
        assert_eq!(
            repo::s3_key_get(&state.db, &key).unwrap().unwrap().status,
            "active"
        );
    }

    /// Audit S3-6-3 N24, review W15: a bucket registered on another node of
    /// the instance moves to the adopting node only when the caller named
    /// that node and it no longer hosts the instance; the registration
    /// keeps its owner, the audit names the node it came from. A bucket id
    /// registered in another instance, for another organization or under
    /// another name is never taken over; a name another bucket holds on
    /// any node is refused.
    #[test]
    fn an_adoption_moves_a_registration_only_from_a_node_that_left() {
        let (state, inst, _admin) = instance();
        let other = test_support::install_app_instance(&state, PACKAGE_ID, "b", &[]);
        let mut held = bucket_row(&inst, "data", "org-1");
        held.bucket_id = ORPHAN.into();
        held.home_node = "node-1".into();
        held.owner_id = "u-owner".into();
        repo::s3_bucket_insert(&state.db, &held, None, None).unwrap();
        let host = |node: &str, on: bool| {
            let key = format!("{}{node}", repo::S3_NODE_SETTINGS_PREFIX);
            if on {
                repository::upsert_addon_config_value(&state.db, &inst, &key, "{}", false, None)
                    .unwrap();
            } else {
                repository::delete_addon_config_value(&state.db, &inst, &key).unwrap();
            }
        };
        host("node-1", true);
        let mut wanted = held.clone();
        wanted.home_node = "node-2".into();
        wanted.owner_id = "u-somebody-else".into();
        let adopt = |row: &repo::DbS3Bucket, from: Option<&str>| {
            repo::s3_bucket_adopt(&state.db, row, from, Some("u-admin"), Some("node-2")).unwrap()
        };
        assert_eq!(
            adopt(&wanted, None),
            repo::BucketAdopt::MoveNotConfirmed("node-1".into())
        );
        assert_eq!(
            adopt(&wanted, Some("node-9")),
            repo::BucketAdopt::MoveNotConfirmed("node-1".into())
        );
        assert_eq!(
            adopt(&wanted, Some("node-1")),
            repo::BucketAdopt::HomeStillHosts("node-1".into())
        );
        assert!(audit(&state, "s3.bucket.adopt").is_empty());
        // Another organization, another name, another instance.
        let mut foreign = wanted.clone();
        foreign.org_id = "org-2".into();
        assert!(matches!(
            adopt(&foreign, Some("node-1")),
            repo::BucketAdopt::RegisteredElsewhere(_)
        ));
        let mut renamed = wanted.clone();
        renamed.bucket = "renamed".into();
        assert!(matches!(
            adopt(&renamed, Some("node-1")),
            repo::BucketAdopt::RegisteredElsewhere(_)
        ));
        let mut there = bucket_row(&other, "there", "org-1");
        there.bucket_id = "fedcba9876543210fedcba9876543210".into();
        repo::s3_bucket_insert(&state.db, &there, None, None).unwrap();
        let mut copy = wanted.clone();
        copy.bucket = "there".into();
        copy.bucket_id = there.bucket_id.clone();
        assert!(matches!(
            adopt(&copy, None),
            repo::BucketAdopt::RegisteredElsewhere(_)
        ));
        // A name another bucket of the instance holds on another node.
        let mut taken = bucket_row(&inst, "taken", "org-1");
        taken.home_node = "node-3".into();
        repo::s3_bucket_insert(&state.db, &taken, None, None).unwrap();
        let mut clash = wanted.clone();
        clash.bucket = "taken".into();
        clash.bucket_id = "00000000000000000000000000000abc".into();
        assert_eq!(adopt(&clash, None), repo::BucketAdopt::NameTaken);

        // The node left the instance: the move, confirmed, goes through.
        host("node-1", false);
        let repo::BucketAdopt::Adopted { row, previous_home } = adopt(&wanted, Some("node-1"))
        else {
            panic!("not adopted")
        };
        assert_eq!(previous_home.as_deref(), Some("node-1"));
        assert_eq!(row.home_node, "node-2");
        assert_eq!(row.owner_id, "u-owner");
        let details: String = state
            .db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 's3.bucket.adopt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            details.contains("\"previous_home_node\":\"node-1\""),
            "{details}"
        );
        assert!(
            details.contains("\"owner_source\":\"registration\""),
            "{details}"
        );
    }

    /// Review W15: an adopted registration keeps its owner. Naming another
    /// service key for it is refused rather than silently ignored; naming
    /// its own owner, or none, keeps it. A bucket without a registration
    /// takes the service key named, never a person's key, else the caller;
    /// the owner, organization and archive mark the copied database names
    /// are never registered (audit S3-6-4 N34).
    #[test]
    fn an_adoption_refuses_another_owner_for_a_registration() {
        let (state, inst, admin) = instance();
        test_support::grant(&state, &inst, &admin, "s3.keys");
        let c = ctx(&state, &admin, false);
        let service = |name: &str| {
            let spec = tentaflow_protocol::s3::S3KeySpec {
                kind: "service".into(),
                name: name.into(),
                project_id: None,
                scope: tentaflow_protocol::s3::S3KeyScope {
                    buckets: vec![],
                    prefixes: vec![],
                    actions: vec![],
                    create_buckets: false,
                    source_ips: vec![],
                },
                expires_at_ms: None,
            };
            let S3Payload::KeyCreateResponse { key, .. } =
                key_create(&c, &inst, &spec, &[]).unwrap()
            else {
                panic!("wrong answer")
            };
            repo::s3_key_get(&state.db, &key.access_key_id)
                .unwrap()
                .unwrap()
        };
        let owner = service("owner");
        let other = service("other");
        let mut held = bucket_row(&inst, "data", "org-1");
        held.home_node = "node-1".into();
        let subject = owner.subject();
        let (kind, id) = subject.split_once(':').unwrap();
        held.owner_kind = kind.into();
        held.owner_id = id.into();

        let err = adoption_owner(&c, &inst, Some(&held), Some(&other.access_key_id)).unwrap_err();
        assert_eq!(err.code, ProtocolErrorCode::BadRequest, "{err:?}");
        assert!(err.message.contains("keeps its owner"), "{err:?}");
        assert_eq!(
            adoption_owner(&c, &inst, Some(&held), Some(&owner.access_key_id)).unwrap(),
            (owner.subject(), owner.org_id.clone())
        );
        assert_eq!(
            adoption_owner(&c, &inst, Some(&held), None).unwrap(),
            (owner.subject(), "org-1".to_string())
        );
        assert_eq!(
            adoption_owner(&c, &inst, None, Some(&other.access_key_id)).unwrap(),
            (other.subject(), other.org_id.clone())
        );
        // Without a registration and a key named, the caller: never the
        // owner the copied database recorded (audit S3-6-4 N34).
        assert_eq!(
            adoption_owner(&c, &inst, None, None).unwrap(),
            (format!("user:{admin}"), "org-1".to_string())
        );
        let copied = tentaflow_s3::BucketRecord {
            name: "data".into(),
            bucket_id: ORPHAN.into(),
            owner_id: "user:u-mallory".into(),
            created_ms: 7,
            compliance_archive: true,
            tenant: Some("org-2".into()),
        };
        let record = adoption_record(
            "data".into(),
            ORPHAN,
            adoption_owner(&c, &inst, None, None).unwrap(),
            Some(&copied),
        );
        assert_eq!(record.owner_id, format!("user:{admin}"));
        assert_eq!(record.tenant.as_deref(), Some("org-1"));
        assert!(!record.compliance_archive);
        assert_eq!(record.created_ms, 7);
        let mine = own_key(&c, &inst, "mine");
        assert_eq!(
            adoption_owner(&c, &inst, None, Some(&mine))
                .unwrap_err()
                .code,
            ProtocolErrorCode::BadRequest
        );
    }
}
