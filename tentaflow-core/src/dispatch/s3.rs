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
//   * keys: `s3.keys` for the caller's own user and project keys; service
//     keys and other users' keys also need `s3.admin`;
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
// S3-5: quotas, events, write pause, lifecycle runs and new spaces need
// `s3.admin` (quota list and templates `s3.read`); audit `s3.bucket.quota`,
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

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::s3::{
    S3AclGrant, S3BucketEvents, S3BucketInfo, S3BucketSecurity, S3HostAnnouncement,
    S3InstanceKeyInfo, S3LifecycleReport, S3Payload, S3PublicAccessBlock, S3QuotaInfo,
    S3QuotaLimits, S3RemovedInstanceKeys, S3SecuritySettings, S3SpaceSpec, S3UnreadableSettings,
    S3VolumeOrphan,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::HandlerContext;
use crate::db::repository::{self, s3 as repo};
use crate::s3::{self as app, keys, PACKAGE_ID};

fn user_id(ctx: &HandlerContext) -> Result<&str, ProtocolError> {
    ctx.org_context
        .as_ref()
        .map(|o| o.user_id.as_str())
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

fn require(ctx: &HandlerContext, instance_id: &str, perm: &str) -> Result<(), ProtocolError> {
    super::app_gate::require_instance_permission(ctx, PACKAGE_ID, instance_id, perm).map(|_| ())
}

fn has(ctx: &HandlerContext, instance_id: &str, perm: &str) -> bool {
    require(ctx, instance_id, perm).is_ok()
}

fn db_err(e: anyhow::Error) -> ProtocolError {
    tracing::warn!("s3 dispatch: {e:#}");
    ProtocolError::internal("storage error")
}

fn engine_err(e: tentaflow_s3::Error) -> ProtocolError {
    use tentaflow_s3::Error as E;
    match e {
        E::NoSuchBucket => ProtocolError::not_found("no such bucket"),
        E::BucketAlreadyExists | E::BucketAlreadyOwnedByYou => {
            ProtocolError::new(ProtocolErrorCode::Conflict, "the bucket name is taken")
        }
        E::BucketNotEmpty => {
            ProtocolError::new(ProtocolErrorCode::Conflict, "the bucket is not empty")
        }
        E::InvalidBucketName(m)
        | E::InvalidArgument(m)
        | E::InvalidRequest(m)
        | E::MalformedXml(m)
        | E::MalformedPolicy(m)
        | E::InvalidTag(m) => ProtocolError::bad_request(m),
        E::AccessDenied(m) | E::QuotaExceeded(m) => {
            ProtocolError::new(ProtocolErrorCode::PolicyDenied, m)
        }
        E::WritesPaused => ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "writes are paused for a snapshot",
        ),
        other => {
            tracing::warn!("s3 dispatch: engine: {other}");
            ProtocolError::internal("storage engine error")
        }
    }
}

fn not_running(instance_id: &str) -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::AppUnavailable,
        format!("instance {instance_id} is not running on this node"),
    )
}

fn block_on<F: std::future::Future>(f: F) -> Result<F::Output, ProtocolError> {
    let handle =
        tokio::runtime::Handle::try_current().map_err(|_| ProtocolError::internal("no runtime"))?;
    Ok(super::run_sync_handler(|| handle.block_on(f)))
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

fn bucket_info(b: &repo::DbS3Bucket, stats: Option<(u64, u64)>) -> S3BucketInfo {
    S3BucketInfo {
        name: b.bucket.clone(),
        bucket_id: b.bucket_id.clone(),
        owner: b.owner_subject(),
        created_at_ms: b.created_at,
        objects: stats.map(|s| s.0),
        bytes: stats.map(|s| s.1),
        compliance_archive: b.compliance_archive,
        project_id: b.project_id.clone(),
        quota: S3QuotaLimits {
            bytes: b.quota_bytes.and_then(|v| u64::try_from(v).ok()),
            objects: b.quota_objects.and_then(|v| u64::try_from(v).ok()),
        },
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

fn key_of_instance(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
) -> Result<repo::DbS3AccessKey, ProtocolError> {
    repo::s3_key_get(&ctx.state.db, access_key_id)
        .map_err(db_err)?
        .filter(|k| k.instance_id == instance_id)
        .ok_or_else(|| ProtocolError::not_found("no such key"))
}

/// The caller may manage this key: their own (with `s3.keys`), or any key
/// with `s3.admin` too.
fn require_key_owner(
    ctx: &HandlerContext,
    instance_id: &str,
    key: &repo::DbS3AccessKey,
) -> Result<(), ProtocolError> {
    require(ctx, instance_id, "s3.keys")?;
    let me = user_id(ctx)?;
    if key.kind != "service" && key.user_id.as_deref() == Some(me) {
        return Ok(());
    }
    require(ctx, instance_id, "s3.admin")
}

/// The node's settings cipher (the one the instance's lifecycle hooks get).
fn cipher(
    ctx: &HandlerContext,
) -> Result<std::sync::Arc<crate::crypto::SettingsCipher>, ProtocolError> {
    Ok(ctx.state.settings_cipher.clone())
}

// ---- instance on this node ----------------------------------------------------

/// How far back the node status lists new host announcements.
const NEW_HOSTS_WINDOW_MS: i64 = 30 * 24 * 3600 * 1000;

fn node_status(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let node_id = app::local_node_id();
    let settings = app::node_settings(&ctx.state.db, instance_id, &node_id).map_err(db_err)?;
    let run = app::running(instance_id);
    let (unreadable_settings, volume_orphans) = match &run {
        Some(r) => (
            block_on(r.engine.unreadable_settings())?
                .map_err(engine_err)?
                .into_iter()
                .map(|(bucket, reason)| S3UnreadableSettings { bucket, reason })
                .collect(),
            Some(block_on(r.engine.orphans())?.map_err(engine_err)?.len() as u64),
        ),
        None => (Vec::new(), None),
    };
    let since = chrono::Utc::now().timestamp_millis() - NEW_HOSTS_WINDOW_MS;
    // `seen_at` 0: a host known before the announcements were recorded.
    let new_hosts = repo::s3_host_announcements(&ctx.state.db, instance_id, since.max(1))
        .map_err(db_err)?
        .into_iter()
        .map(|(node_id, seen_at_ms)| S3HostAnnouncement {
            node_id,
            seen_at_ms,
        })
        .collect();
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
        new_hosts,
    })
}

fn node_settings_set(
    ctx: &HandlerContext,
    instance_id: &str,
    settings: &tentaflow_protocol::s3::S3NodeSettings,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let me = user_id(ctx)?;
    let node_id = app::local_node_id();
    app::set_node_settings(&ctx.state.db, instance_id, &node_id, settings, me)
        .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    let data_dir =
        crate::addon::fs_sandbox::addon_data_dir(crate::services::org::DEFAULT_ORG_ID, instance_id)
            .map_err(|e| ProtocolError::internal(format!("instance data dir: {e:?}")))?;
    let started = super::run_sync_handler(|| app::start(&ctx.state.db, instance_id, &data_dir));
    let (running, error) = match started {
        Ok(running) => (running, None),
        Err(e) => (false, Some(format!("{e:#}"))),
    };
    Ok(S3Payload::NodeSettingsSetResponse {
        instance_id: instance_id.to_string(),
        running,
        error,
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
    let rows = repo::s3_bucket_list(&ctx.state.db, instance_id).map_err(db_err)?;
    let run = app::running(instance_id);
    let mut buckets = Vec::new();
    for b in rows.iter().filter(|b| all || b.owner_subject() == mine) {
        let stats = match &run {
            Some(r) if b.home_node == app::local_node_id() => {
                block_on(r.engine.bucket_stats(&b.bucket))?
                    .ok()
                    .map(|s| (s.objects, s.bytes))
            }
            _ => None,
        };
        buckets.push(bucket_info(b, stats));
    }
    Ok(S3Payload::BucketListResponse {
        instance_id: instance_id.to_string(),
        buckets,
    })
}

fn bucket_create(
    ctx: &HandlerContext,
    instance_id: &str,
    name: &str,
    owner_access_key_id: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    validate_bucket_name(name)?;
    let (owner_id, tenant) = match owner_access_key_id {
        Some(akid) => {
            let key = key_of_instance(ctx, instance_id, akid)?;
            if key.kind != "service" {
                return Err(ProtocolError::bad_request(
                    "a bucket can be given only to a service key",
                ));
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
    let record =
        block_on(run.engine.create_bucket(name, &principal, false))?.map_err(engine_err)?;
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, &record.name)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::internal("bucket row missing after create"))?;
    Ok(S3Payload::BucketCreateResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket_info(&row, Some((0, 0))),
    })
}

fn bucket_delete(
    ctx: &HandlerContext,
    instance_id: &str,
    name: &str,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    block_on(run.engine.delete_bucket(name))?.map_err(engine_err)?;
    Ok(S3Payload::BucketDeleteResponse {
        instance_id: instance_id.to_string(),
    })
}

// ---- keys ---------------------------------------------------------------------

fn key_list(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.keys")?;
    let all = has(ctx, instance_id, "s3.admin");
    let me = user_id(ctx)?;
    let keys = repo::s3_key_list(&ctx.state.db, instance_id)
        .map_err(db_err)?
        .iter()
        .filter(|k| all || (k.kind != "service" && k.user_id.as_deref() == Some(me)))
        .map(keys::to_info)
        .collect();
    Ok(S3Payload::KeyListResponse {
        instance_id: instance_id.to_string(),
        keys,
    })
}

fn key_create(
    ctx: &HandlerContext,
    instance_id: &str,
    spec: &tentaflow_protocol::s3::S3KeySpec,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.keys")?;
    let me = user_id(ctx)?;
    match spec.kind.as_str() {
        "service" => require(ctx, instance_id, "s3.admin")?,
        "project" => {
            let project = spec.project_id.as_deref().unwrap_or_default();
            let member = crate::s3::platform::project_membership(project, me).map_err(db_err)?;
            if member.is_none() {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::PolicyDenied,
                    "the caller is not an active member of the project",
                ));
            }
        }
        _ => {}
    }
    let cipher = cipher(ctx)?;
    let node = app::local_node_id();
    // The key acts in the caller's organization: the buckets it creates and
    // the same-organization checks (audit S3-6-2 N19, P11) follow it.
    let (row, secret) = keys::create(
        &ctx.state.db,
        &cipher,
        instance_id,
        org_of(ctx)?,
        spec,
        (spec.kind != "service").then_some(me),
        me,
        Some(&node),
    )
    .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    Ok(S3Payload::KeyCreateResponse {
        instance_id: instance_id.to_string(),
        key: keys::to_info(&row),
        secret: tentaflow_protocol::s3::S3Secret(secret.to_string()),
    })
}

fn key_rotate(
    ctx: &HandlerContext,
    instance_id: &str,
    access_key_id: &str,
    overlap_secs: u32,
    revoke_sessions: bool,
) -> Result<S3Payload, ProtocolError> {
    let old = key_of_instance(ctx, instance_id, access_key_id)?;
    require_key_owner(ctx, instance_id, &old)?;
    let me = user_id(ctx)?;
    let cipher = cipher(ctx)?;
    let node = app::local_node_id();
    // A new secret does not end the sessions made with the old one; after a
    // leak they must end too (audit S3-6-2 N14). Revoked first: if the
    // rotation then fails, the sessions are still gone.
    if revoke_sessions {
        app::security::revoke_sessions(&ctx.state.db, instance_id, Some(access_key_id), me, &node)
            .map_err(db_err)?;
    }
    let (row, secret, old_end) =
        keys::rotate(&ctx.state.db, &cipher, &old, overlap_secs, me, Some(&node))
            .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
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
    let mut key = key_of_instance(ctx, instance_id, access_key_id)?;
    require_key_owner(ctx, instance_id, &key)?;
    // The owner may switch a key off; switching one on needs `s3.admin`, so
    // an administrator's disable cannot be undone by the key's owner.
    if active && key.status != "active" {
        require(ctx, instance_id, "s3.admin")?;
    }
    key.status = if active { "active" } else { "inactive" }.to_string();
    key.updated_at = chrono::Utc::now().timestamp_millis();
    let node = app::local_node_id();
    // Sessions of a disabled key are refused while it is off (the parent is
    // looked up on every request); revoking them as well keeps a later
    // enable from bringing them back (audit W5). The revocation goes first:
    // a failure between the two writes then leaves the sessions revoked
    // and the key on, never the key off with its sessions waiting for an
    // enable (audit S3-6-2 W8).
    if !active {
        app::security::revoke_sessions(
            &ctx.state.db,
            instance_id,
            Some(access_key_id),
            user_id(ctx)?,
            &node,
        )
        .map_err(db_err)?;
    }
    repo::s3_key_update(
        &ctx.state.db,
        &key,
        if active {
            "s3.key.enable"
        } else {
            "s3.key.disable"
        },
        &format!("kind={} subject={}", key.kind, key.subject()),
        Some(user_id(ctx)?),
        Some(&node),
    )
    .map_err(db_err)?;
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
    .map_err(db_err)?;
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
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::not_found("no such bucket"))?;
    // `s3.admin` administers the buckets of its own organization; an
    // instance may serve several (audit S3-6-2 N19).
    if has(ctx, instance_id, "s3.admin") && row.org_id == org_of(ctx)? {
        return Ok(row);
    }
    require(ctx, instance_id, "s3.keys")?;
    if row.owner_subject() == format!("user:{}", user_id(ctx)?) {
        Ok(row)
    } else {
        Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only the bucket owner or an s3.admin may change its ACL",
        ))
    }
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

fn acl_list(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    let rows = repository::resource_permissions::list_for_resource(
        &ctx.state.db,
        repo::S3_BUCKET_ACL_TYPE,
        &repo::acl_resource_id(instance_id, bucket),
    )
    .map_err(db_err)?;
    let keys = repo::s3_key_list(&ctx.state.db, instance_id).map_err(db_err)?;
    let grants = rows
        .into_iter()
        .map(|r| {
            let (subject_type, subject_id) = if r.subject_type == "api_key" {
                let akid = keys
                    .iter()
                    .filter(|k| k.api_key_uid.as_deref() == Some(r.subject_id.as_str()))
                    .max_by_key(|k| k.created_at)
                    .map(|k| k.access_key_id.clone())
                    .unwrap_or(r.subject_id.clone());
                ("key".to_string(), akid)
            } else {
                (r.subject_type, r.subject_id)
            };
            S3AclGrant {
                subject_type,
                subject_id,
                action: r.action,
                effect: r.access_level,
            }
        })
        .collect();
    Ok(S3Payload::AclListResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        grants,
    })
}

fn acl_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    grant: &S3AclGrant,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    if !matches!(grant.action.as_str(), "read" | "write" | "admin") {
        return Err(ProtocolError::bad_request(
            "action must be read, write or admin",
        ));
    }
    if !matches!(grant.effect.as_str(), "allow" | "deny") {
        return Err(ProtocolError::bad_request("effect must be allow or deny"));
    }
    let (stype, sid) = acl_subject(ctx, instance_id, &grant.subject_type, &grant.subject_id)?;
    repository::resource_permissions::set_with_action(
        &ctx.state.db,
        repo::S3_BUCKET_ACL_TYPE,
        &repo::acl_resource_id(instance_id, bucket),
        stype,
        &sid,
        &grant.action,
        &grant.effect,
    )
    .map_err(db_err)?;
    repo::bump_s3_generation();
    repository::log_audit(
        &ctx.state.db,
        Some(user_id(ctx)?),
        Some(instance_id),
        "s3.acl.set",
        Some(&format!("s3_bucket:{bucket}")),
        Some(&format!("{stype}:{sid} {} {}", grant.action, grant.effect)),
        None,
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?;
    Ok(S3Payload::AclSetResponse {
        instance_id: instance_id.to_string(),
    })
}

fn acl_clear(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    subject_type: &str,
    subject_id: &str,
    action: &str,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    let (stype, sid) = acl_subject(ctx, instance_id, subject_type, subject_id)?;
    repository::resource_permissions::clear_with_action(
        &ctx.state.db,
        repo::S3_BUCKET_ACL_TYPE,
        &repo::acl_resource_id(instance_id, bucket),
        stype,
        &sid,
        action,
    )
    .map_err(db_err)?;
    repo::bump_s3_generation();
    repository::log_audit(
        &ctx.state.db,
        Some(user_id(ctx)?),
        Some(instance_id),
        "s3.acl.clear",
        Some(&format!("s3_bucket:{bucket}")),
        Some(&format!("{stype}:{sid} {action}")),
        None,
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?;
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
    require(ctx, instance_id, "s3.admin")?;
    // The bucket database is authoritative for the default retention; the
    // core row only mirrors it (a failed mirror update must not let the mark
    // go while a COMPLIANCE default stays).
    if !archive {
        if let Some(run) = app::running(instance_id) {
            match block_on(run.engine.bucket_config(bucket))? {
                Ok(cfg)
                    if cfg.default_retention.is_some_and(|d| {
                        d.mode == tentaflow_s3::store::lock::LockMode::Compliance
                    }) =>
                {
                    return Err(default_is_compliance());
                }
                Ok(_) | Err(tentaflow_s3::Error::NoSuchBucket) => {}
                Err(e) => return Err(engine_err(e)),
            }
        }
    }
    let out = repo::s3_bucket_set_archive(
        &ctx.state.db,
        instance_id,
        bucket,
        archive,
        Some(user_id(ctx)?),
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?;
    match out {
        repo::ArchiveSet::Done(row) => Ok(S3Payload::BucketSetArchiveResponse {
            instance_id: instance_id.to_string(),
            bucket: bucket_info(&row, None),
        }),
        repo::ArchiveSet::NoSuchBucket => Err(ProtocolError::not_found("no such bucket")),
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
    limits: S3QuotaLimits,
    project_id: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    if project_id.is_some_and(|p| p.len() > 128) {
        return Err(ProtocolError::bad_request("invalid project id"));
    }
    // Absent keeps the bucket's project, empty clears it.
    let project = project_id.map(|p| (!p.is_empty()).then_some(p));
    let row = repo::s3_bucket_set_quota(
        &ctx.state.db,
        instance_id,
        bucket,
        limits.bytes,
        limits.objects,
        project,
        Some(user_id(ctx)?),
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?
    .ok_or_else(|| ProtocolError::not_found("no such bucket"))?;
    Ok(S3Payload::BucketQuotaSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket_info(&row, None),
    })
}

/// Usage of a set of buckets on this node (`None` when not running here).
fn usage_of(
    instance_id: &str,
    buckets: &[&repo::DbS3Bucket],
) -> Result<Option<(u64, u64)>, ProtocolError> {
    let Some(run) = app::running(instance_id) else {
        return Ok(None);
    };
    let node = app::local_node_id();
    let mut total = (0u64, 0u64);
    for b in buckets.iter().filter(|b| b.home_node == node) {
        if let Ok((bytes, objects)) = block_on(run.engine.bucket_usage(&b.bucket))? {
            total.0 += bytes;
            total.1 += objects;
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
        used_bytes: used.map(|u| u.0),
        used_objects: used.map(|u| u.1),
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
    for b in rows
        .iter()
        .filter(|b| b.quota_bytes.is_some() || b.quota_objects.is_some())
    {
        let info = bucket_info(b, None);
        quotas.push(quota_info(
            instance_id,
            format!("bucket:{}", b.bucket),
            info.quota,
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
    require(ctx, instance_id, "s3.read")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let cfg = block_on(run.engine.bucket_config(bucket))?.map_err(engine_err)?;
    let pending = block_on(run.engine.pending_event_count(bucket))?.map_err(engine_err)?;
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
    require(ctx, instance_id, "s3.admin")?;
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
    block_on(
        run.engine
            .put_bucket_events(bucket, config, Some(&principal)),
    )?
    .map_err(engine_err)?;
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
    require(ctx, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let now = chrono::Utc::now().timestamp_millis();
    let r = block_on(run.engine.apply_lifecycle(bucket, now))?.map_err(engine_err)?;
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
    )?;
    let S3Payload::BucketCreateResponse { bucket, .. } = created else {
        return Err(ProtocolError::internal("unexpected bucket create reply"));
    };
    match space_setup(ctx, instance_id, spec, &template) {
        Ok(row) => Ok(S3Payload::SpaceCreateResponse {
            instance_id: instance_id.to_string(),
            bucket: bucket_info(&row, bucket.objects.zip(bucket.bytes)),
        }),
        Err(e) => {
            if let Some(run) = app::running(instance_id) {
                if let Ok(Err(err)) = block_on(run.engine.delete_bucket(&spec.name)) {
                    tracing::warn!(
                        "s3 space {}: cleanup after a failed setup: {err}",
                        spec.name
                    );
                }
            }
            Err(e)
        }
    }
}

fn space_setup(
    ctx: &HandlerContext,
    instance_id: &str,
    spec: &S3SpaceSpec,
    template: &tentaflow_protocol::s3::S3SpaceTemplate,
) -> Result<repo::DbS3Bucket, ProtocolError> {
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = caller_principal(ctx)?;
    let e = &run.engine;
    let name = spec.name.as_str();
    if template.versioning {
        block_on(e.put_bucket_versioning(
            name,
            tentaflow_s3::store::lock::Versioning::Enabled,
            Some(&principal),
        ))?
        .map_err(engine_err)?;
    }
    block_on(e.put_bucket_lifecycle(
        name,
        Some(app::templates::lifecycle(template)),
        Some(&principal),
    ))?
    .map_err(engine_err)?;
    block_on(e.put_bucket_tags(name, Some(template.tags.clone()), Some(&principal)))?
        .map_err(engine_err)?;
    let quota = match spec.quota_bytes {
        Some(0) => None,
        Some(q) => Some(q),
        None => template.quota_bytes,
    };
    let row = repo::s3_bucket_set_quota(
        &ctx.state.db,
        instance_id,
        name,
        quota,
        None,
        Some(spec.project_id.as_deref()),
        Some(user_id(ctx)?),
        Some(&app::local_node_id()),
    )
    .map_err(db_err)?
    .ok_or_else(|| ProtocolError::not_found("no such bucket"))?;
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

fn bucket_security_of(run: &app::Running, bucket: &str) -> Result<S3BucketSecurity, ProtocolError> {
    use tentaflow_s3::store::security::{BucketEncryption, PublicAccessBlock};
    let cfg = block_on(run.engine.bucket_config(bucket))?.map_err(engine_err)?;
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
    require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    Ok(S3Payload::BucketSecurityGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, bucket)?,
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
    if mode == "none" {
        // Switching SSE-S3 off for a bucket lowers protection below the
        // instance default: the same bar as the instance security settings
        // (audit D11).
        super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    } else {
        require_bucket_admin(ctx, instance_id, bucket)?;
    }
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = caller_principal(ctx)?;
    block_on(
        run.engine
            .put_bucket_encryption(bucket, setting, Some(&principal)),
    )?
    .map_err(engine_err)?;
    Ok(S3Payload::BucketEncryptionSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, bucket)?,
    })
}

/// Only `s3.admin`: the policy administrators who may always repair a
/// policy that locks everyone out (plan §7.4).
fn bucket_policy_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    policy: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = caller_principal(ctx)?;
    block_on(
        run.engine
            .put_bucket_policy(bucket, policy, Some(&principal)),
    )?
    .map_err(engine_err)?;
    Ok(S3Payload::BucketPolicySetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, bucket)?,
    })
}

fn bucket_public_access_block_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    block: Option<S3PublicAccessBlock>,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let principal = caller_principal(ctx)?;
    block_on(run.engine.put_public_access_block(
        bucket,
        block.map(pab_from_wire),
        Some(&principal),
    ))?
    .map_err(engine_err)?;
    Ok(S3Payload::BucketPublicAccessBlockSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        security: bucket_security_of(&run, bucket)?,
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

fn orphan_to_wire(o: tentaflow_s3::store::OrphanBucket) -> S3VolumeOrphan {
    let record = o.summary.as_ref().and_then(|s| s.record.as_ref());
    S3VolumeOrphan {
        name: record.map(|r| r.name.clone()),
        owner: record.map(|r| r.owner_id.clone()),
        versions: o.summary.as_ref().map(|s| s.versions),
        locked: o.summary.as_ref().map(|s| s.locked),
        uploads_open: o.summary.as_ref().map(|s| s.uploads),
        bucket_id: o.bucket_id,
        database: o.database,
        data: o.data,
        uploads: o.uploads,
        error: o.error,
    }
}

fn volume_orphans(ctx: &HandlerContext, instance_id: &str) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let orphans = block_on(run.engine.orphans())?
        .map_err(engine_err)?
        .into_iter()
        .map(orphan_to_wire)
        .collect();
    Ok(S3Payload::VolumeOrphansResponse {
        instance_id: instance_id.to_string(),
        orphans,
    })
}

/// Registers an orphan again under its own id: its SSE-S3 objects decrypt
/// (the id is part of their data keys' associated data) and its versions,
/// legal holds and retention stay (owner decision P12).
fn volume_orphan_adopt(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket_id: &str,
    name: Option<&str>,
    owner_access_key_id: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    super::app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let orphan = block_on(run.engine.orphans())?
        .map_err(engine_err)?
        .into_iter()
        .find(|o| o.bucket_id == bucket_id)
        .ok_or_else(|| ProtocolError::not_found("no such bucket on the volume"))?;
    let recorded = orphan.summary.as_ref().and_then(|s| s.record.clone());
    let name = match (name, &recorded) {
        (Some(n), _) => n.to_string(),
        (None, Some(r)) => r.name.clone(),
        (None, None) => {
            return Err(ProtocolError::bad_request(
                "the bucket's database records no name: give one",
            ))
        }
    };
    validate_bucket_name(&name)?;
    let (owner_id, tenant) = match owner_access_key_id {
        Some(akid) => {
            let key = key_of_instance(ctx, instance_id, akid)?;
            if key.kind != "service" {
                return Err(ProtocolError::bad_request(
                    "a bucket can be given only to a service key",
                ));
            }
            (key.subject(), key.org_id)
        }
        None => match &recorded {
            Some(r) => (
                r.owner_id.clone(),
                r.tenant
                    .clone()
                    .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string()),
            ),
            None => (format!("user:{}", user_id(ctx)?), org_of(ctx)?.to_string()),
        },
    };
    if tenant != org_of(ctx)? {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "the bucket belongs to another organization",
        ));
    }
    let record = tentaflow_s3::BucketRecord {
        name,
        bucket_id: bucket_id.to_string(),
        owner_id,
        created_ms: recorded
            .as_ref()
            .map_or_else(|| chrono::Utc::now().timestamp_millis(), |r| r.created_ms),
        compliance_archive: recorded.as_ref().is_some_and(|r| r.compliance_archive),
        tenant: Some(tenant),
    };
    let principal = caller_principal(ctx)?;
    let record =
        block_on(run.engine.adopt_orphan(record, Some(&principal)))?.map_err(engine_err)?;
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, &record.name)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::internal("bucket row missing after registration"))?;
    Ok(S3Payload::VolumeOrphanAdoptResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket_info(&row, None),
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
    block_on(run.engine.purge_orphan(bucket_id))?.map_err(engine_err)?;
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
    let root = std::path::Path::new(&settings.volume_path);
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
    let data_dir =
        crate::addon::fs_sandbox::addon_data_dir(crate::services::org::DEFAULT_ORG_ID, instance_id)
            .map_err(|e| ProtocolError::internal(format!("instance data dir: {e:?}")))?;
    let (running, error) =
        match super::run_sync_handler(|| app::start(&ctx.state.db, instance_id, &data_dir)) {
            Ok(running) => (running, None),
            Err(e) => (false, Some(format!("{e:#}"))),
        };
    Ok(S3Payload::VolumeClaimResponse {
        instance_id: instance_id.to_string(),
        previous_instance_id: held.instance_id,
        running,
        error,
    })
}

/// The organization administrator of the caller's organization.
fn require_org_admin(ctx: &HandlerContext) -> Result<&str, ProtocolError> {
    if !ctx.org_context.as_ref().is_some_and(|o| o.has("org.admin")) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "org Admin role required",
        ));
    }
    org_of(ctx)
}

/// A removed instance of the caller's organization whose keys this node
/// holds; the keys of one whose organization is not known here are not
/// handed to anyone.
fn removed_instance(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<repo::DbS3RemovedInstance, ProtocolError> {
    let org = require_org_admin(ctx)?;
    repo::s3_removed_instance_list(&ctx.state.db)
        .map_err(db_err)?
        .into_iter()
        .find(|r| r.instance_id == instance_id && r.org_id.as_deref() == Some(org))
        .ok_or_else(|| ProtocolError::not_found("no keys of such a removed instance"))
}

fn removed_instance_keys_list(ctx: &HandlerContext) -> Result<S3Payload, ProtocolError> {
    let org = require_org_admin(ctx)?;
    let instances = repo::s3_removed_instance_list(&ctx.state.db)
        .map_err(db_err)?
        .into_iter()
        .filter(|r| r.org_id.as_deref() == Some(org))
        .map(|r| S3RemovedInstanceKeys {
            instance_id: r.instance_id,
            removed_at_ms: r.removed_at,
            keys: r
                .keys
                .into_iter()
                .map(|k| S3InstanceKeyInfo {
                    current: k.retired_at.is_none(),
                    kind: k.kind,
                    key_id: k.key_id,
                    created_at_ms: k.created_at,
                    retired_at_ms: k.retired_at,
                    data_keys_here: None,
                })
                .collect(),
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

fn removed_instance_keys_purge(
    ctx: &HandlerContext,
    instance_id: &str,
    confirm: &str,
) -> Result<S3Payload, ProtocolError> {
    removed_instance(ctx, instance_id)?;
    confirmed(confirm, instance_id, "the instance id")?;
    let purged = repo::s3_removed_instance_purge(
        &ctx.state.db,
        instance_id,
        Some(user_id(ctx)?),
        Some(&app::local_node_id()),
    )
    .map_err(|e| ProtocolError::bad_request(format!("{e:#}")))?;
    Ok(S3Payload::RemovedInstanceKeysPurgeResponse {
        instance_id: instance_id.to_string(),
        purged: purged as u64,
    })
}

/// Bundle errors are the caller's (a wrong passphrase, a damaged bundle, a
/// key that differs from the one held); their text never carries key bytes.
fn bundle_err(e: anyhow::Error) -> ProtocolError {
    ProtocolError::bad_request(format!("{e:#}"))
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
    let reply = match payload {
        P::NodeStatusRequest { instance_id } => node_status(ctx, instance_id)?,
        P::NodeSettingsSetRequest {
            instance_id,
            settings,
        } => node_settings_set(ctx, instance_id, settings)?,
        P::AccessLogVerifyRequest { instance_id } => access_log_verify(ctx, instance_id)?,
        P::BucketListRequest { instance_id } => bucket_list(ctx, instance_id)?,
        P::BucketCreateRequest {
            instance_id,
            name,
            owner_access_key_id,
        } => bucket_create(ctx, instance_id, name, owner_access_key_id.as_deref())?,
        P::BucketDeleteRequest { instance_id, name } => bucket_delete(ctx, instance_id, name)?,
        P::KeyListRequest { instance_id } => key_list(ctx, instance_id)?,
        P::KeyCreateRequest { instance_id, spec } => key_create(ctx, instance_id, spec)?,
        P::KeyRotateRequest {
            instance_id,
            access_key_id,
            overlap_secs,
            revoke_sessions,
        } => key_rotate(
            ctx,
            instance_id,
            access_key_id,
            *overlap_secs,
            *revoke_sessions,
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
        } => bucket_policy_set(ctx, instance_id, bucket, policy.as_deref())?,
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
        } => volume_orphan_adopt(
            ctx,
            instance_id,
            bucket_id,
            name.as_deref(),
            owner_access_key_id.as_deref(),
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
        P::NodeStatusResponse { .. }
        | P::NodeSettingsSetResponse { .. }
        | P::AccessLogVerifyResponse { .. }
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
        | P::RemovedInstanceKeysPurgeResponse { .. } => {
            return Err(ProtocolError::bad_request(
                "that variant is a reply, not a request",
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

s3_handler_entry!("S3NodeStatusRequest", "tentaflow_ws_handler_s3_node_status");
s3_handler_entry!(
    "S3NodeSettingsSetRequest",
    "tentaflow_ws_handler_s3_node_settings_set"
);
s3_handler_entry!(
    "S3AccessLogVerifyRequest",
    "tentaflow_ws_handler_s3_access_log_verify"
);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::app_gate::test_support;
    use crate::dispatch::state::AppState;
    use crate::services::rbac::OrgContext;
    use std::sync::Arc;
    use tentaflow_protocol::s3::S3Secret;
    use tentaflow_protocol::SessionAuth;

    fn ctx(state: &Arc<AppState>, user_id: &str, org_admin: bool) -> HandlerContext {
        let mut permissions = std::collections::HashSet::new();
        if org_admin {
            permissions.insert("org.admin".to_string());
        }
        HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: [7u8; 16],
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: state.clone(),
            org_context: Some(OrgContext {
                user_id: user_id.to_string(),
                org_id: "org-1".to_string(),
                role_id: "role-1".to_string(),
                permissions,
            }),
        }
    }

    /// An instance with one user holding `s3.admin`.
    fn instance() -> (Arc<AppState>, String, String) {
        let state = AppState::for_test();
        let inst = test_support::install_app_instance(&state, PACKAGE_ID, "a", &[]);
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
            bucket_policy_set(&holder, &inst, "b1", Some("{}")).unwrap_err(),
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

    fn new_user(state: &Arc<AppState>, inst: &str, name: &str, perms: &[&str]) -> String {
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
            },
            expires_at_ms: None,
        };
        let S3Payload::KeyCreateResponse { key, .. } = key_create(c, inst, &spec).unwrap() else {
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
        key_rotate(&owner_c, &inst, &mine, 0, true).unwrap();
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
        // Past the gate: the instance does not run here, the next check.
        assert_eq!(
            bucket_public_access_block_set(&c, &inst, "ours", block)
                .unwrap_err()
                .code,
            ProtocolErrorCode::AppUnavailable
        );
        let grant = S3AclGrant {
            subject_type: "user".into(),
            subject_id: "u-x".into(),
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
}
