// =============================================================================
// File: dispatch/s3/settings.rs - the settings of a bucket in the console
//       (S3-7): versions, the deletion lock, the automatic cleanup, web pages
//       (CORS), tags, and who may use the bucket.
//
//       The bucket's home node runs them, for whoever administers the bucket
//       (`require_bucket_admin`). Each part is saved by itself with the same
//       engine call as its S3 request, which keeps the rules of S3 and leaves
//       the audit entry.
//
//       Who may use a bucket is one thing to a person and two to the server:
//       the access list in the core database and the policy in the bucket's.
//       They are read together under one `revision` and saved together. Both
//       writes compare what is there with what was read, so a change somebody
//       made in between is never lost; when the second write finds one, the
//       first is taken back.
// =============================================================================

use std::collections::BTreeSet;
use std::sync::Arc;

use tentaflow_protocol::s3::{
    S3BucketAccess, S3BucketConfig, S3CleanupRule, S3CorsRule, S3DefaultRetention, S3Pair,
    S3SubjectName,
};
use tentaflow_s3::store::cors::{CorsConfig, CorsRule};
use tentaflow_s3::store::lifecycle::{
    AndFilter, Expiration, LifecycleConfig, LifecycleRule, NoncurrentExpiration, RuleFilter,
};
use tentaflow_s3::store::lock::{BucketConfig, DefaultRetention, LockMode, Versioning};
use tentaflow_s3::store::Engine;

use super::objects::{refuse, subject_name};
use super::*;

/// Tags the platform gives a bucket (its template and zone).
const SYSTEM_TAG: &str = "tentaflow:";

/// What each answer carries: the settings as the bucket keeps them now.
pub(super) fn config_of(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3BucketConfig, ProtocolError> {
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket)
        .map_err(db_err)?
        .ok_or_else(|| refuse("no_such_bucket", []))?;
    let cfg = block_on(run.engine.bucket_config(bucket))?.map_err(engine_err)?;
    Ok(to_wire(&cfg, row.compliance_archive))
}

fn to_wire(cfg: &BucketConfig, compliance_archive: bool) -> S3BucketConfig {
    let pair = |(name, value): &(String, String)| S3Pair {
        name: name.clone(),
        value: value.clone(),
    };
    let (system_tags, tags) = cfg
        .tags
        .iter()
        .flatten()
        .map(pair)
        .partition(|t: &S3Pair| t.name.starts_with(SYSTEM_TAG));
    S3BucketConfig {
        versioning: cfg.versioning.as_str().to_string(),
        object_lock: cfg.object_lock,
        default_retention: cfg.default_retention.map(|d| S3DefaultRetention {
            mode: d.mode.as_str().to_string(),
            days: d.days,
            years: d.years,
        }),
        compliance_archive,
        cleanup: cfg
            .lifecycle
            .iter()
            .flat_map(|l| &l.rules)
            .map(rule_to_wire)
            .collect(),
        cors: cfg
            .cors
            .iter()
            .flat_map(|c| &c.rules)
            .map(|r| S3CorsRule {
                id: r.id.clone(),
                origins: r.allowed_origins.clone(),
                methods: r.allowed_methods.clone(),
                allowed_headers: r.allowed_headers.clone(),
                expose_headers: r.expose_headers.clone(),
                max_age_secs: r.max_age_secs,
            })
            .collect(),
        tags,
        system_tags,
    }
}

fn rule_to_wire(r: &LifecycleRule) -> S3CleanupRule {
    let filter = r.filter.clone().unwrap_or_default();
    let and = filter.and.unwrap_or_default();
    let expiration = r.expiration.clone().unwrap_or_default();
    S3CleanupRule {
        id: r.id.clone(),
        enabled: r.enabled,
        prefix: r
            .prefix
            .clone()
            .or(filter.prefix)
            .or(and.prefix)
            .unwrap_or_default(),
        tags: filter
            .tag
            .into_iter()
            .chain(and.tags)
            .map(|(name, value)| S3Pair { name, value })
            .collect(),
        larger_than: filter.size_gt.or(and.size_gt),
        smaller_than: filter.size_lt.or(and.size_lt),
        expire_days: expiration.days,
        expire_date_ms: expiration.date_ms,
        expire_delete_markers: expiration.expired_object_delete_marker == Some(true),
        noncurrent_days: r.noncurrent.as_ref().map(|n| n.days),
        noncurrent_keep: r.noncurrent.as_ref().and_then(|n| n.newer_versions),
        abort_uploads_days: r.abort_mpu_days,
    }
}

fn rule_from_wire(r: &S3CleanupRule) -> LifecycleRule {
    let prefix = Some(r.prefix.clone()).filter(|p| !p.is_empty());
    let tags: Vec<(String, String)> = pairs(&r.tags);
    let conditions = usize::from(prefix.is_some())
        + tags.len()
        + usize::from(r.larger_than.is_some())
        + usize::from(r.smaller_than.is_some());
    // S3 takes one condition as it is and more of them in an `And`.
    let filter = if conditions > 1 {
        RuleFilter {
            and: Some(AndFilter {
                prefix,
                tags,
                size_gt: r.larger_than,
                size_lt: r.smaller_than,
            }),
            ..Default::default()
        }
    } else {
        RuleFilter {
            prefix,
            tag: tags.into_iter().next(),
            size_gt: r.larger_than,
            size_lt: r.smaller_than,
            and: None,
        }
    };
    let expires = r.expire_days.is_some() || r.expire_date_ms.is_some() || r.expire_delete_markers;
    LifecycleRule {
        id: r.id.clone(),
        enabled: r.enabled,
        prefix: None,
        filter: Some(filter),
        expiration: expires.then(|| Expiration {
            days: r.expire_days,
            date_ms: r.expire_date_ms,
            expired_object_delete_marker: r.expire_delete_markers.then_some(true),
        }),
        noncurrent: r.noncurrent_days.map(|days| NoncurrentExpiration {
            days,
            newer_versions: r.noncurrent_keep,
        }),
        abort_mpu_days: r.abort_uploads_days,
    }
}

fn pairs(tags: &[S3Pair]) -> Vec<(String, String)> {
    tags.iter()
        .map(|t| (t.name.clone(), t.value.clone()))
        .collect()
}

/// A field the screen shows the refusal next to; `at` = the rule's position.
fn invalid_at(field: &str, at: usize) -> ProtocolError {
    refuse(
        "invalid",
        [("field", field.to_string()), ("index", at.to_string())],
    )
}

/// The engine's refusal of a whole list, with its own words for the log.
fn invalid_by_engine(field: &str, e: tentaflow_s3::Error) -> ProtocolError {
    let mut out = refuse("invalid", [("field", field.to_string())]);
    out.message = format!("s3: {field}: {e}");
    out
}

/// Saves one part: the caller administers the bucket, the engine runs here.
fn save<F>(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    change: impl FnOnce(Arc<Engine>, tentaflow_s3::Principal) -> F,
) -> Result<S3BucketConfig, ProtocolError>
where
    F: std::future::Future<Output = tentaflow_s3::Result<BucketConfig>>,
{
    require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    block_on(change(run.engine.clone(), caller_principal(ctx)?))?.map_err(engine_err)?;
    config_of(ctx, instance_id, bucket)
}

pub(super) fn config_get(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    Ok(S3Payload::BucketConfigGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config: config_of(ctx, instance_id, bucket)?,
    })
}

pub(super) fn versioning_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    enabled: bool,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    let now = config_of(ctx, instance_id, bucket)?;
    if !enabled && now.object_lock {
        return Err(refuse("lock_needs_versions", []));
    }
    let state = if enabled {
        Versioning::Enabled
    } else {
        Versioning::Suspended
    };
    // A bucket that never kept versions stays that way.
    let config = if !enabled && now.versioning == Versioning::Off.as_str() {
        now
    } else {
        save(ctx, instance_id, bucket, |e, who| async move {
            e.put_bucket_versioning(bucket, state, Some(&who)).await
        })?
    };
    Ok(S3Payload::BucketVersioningSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

pub(super) fn default_retention(d: &S3DefaultRetention) -> Result<DefaultRetention, ProtocolError> {
    let field = |f: &str| refuse("invalid", [("field", f.to_string())]);
    let mode = LockMode::parse(&d.mode).ok_or_else(|| field("mode"))?;
    DefaultRetention::new(mode, d.days.map(i64::from), d.years.map(i64::from))
        .map_err(|e| invalid_by_engine("default_retention", e))
}

pub(super) fn lock_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    object_lock: bool,
    default: Option<&S3DefaultRetention>,
    confirm: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    let now = config_of(ctx, instance_id, bucket)?;
    let answer = |config| S3Payload::BucketLockSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    };
    if !object_lock {
        if now.object_lock {
            return Err(refuse("lock_stays", []));
        }
        if default.is_some() {
            return Err(refuse("lock_off", []));
        }
        return Ok(answer(now));
    }
    if !now.object_lock && now.versioning != Versioning::Enabled.as_str() {
        return Err(refuse("versions_off", []));
    }
    let wanted = default.map(default_retention).transpose()?;
    // Nobody shortens it afterwards, not even an administrator: the same bar
    // as the mark of an archive (plan decision P4).
    if wanted.is_some_and(|d| d.mode == LockMode::Compliance)
        && default != now.default_retention.as_ref()
    {
        if !now.compliance_archive {
            return Err(refuse("archive_only", []));
        }
        if confirm != Some(bucket) {
            return Err(refuse(
                "confirm_required",
                [("expected", bucket.to_string())],
            ));
        }
    }
    let config = save(ctx, instance_id, bucket, |e, who| async move {
        e.put_object_lock_config(bucket, wanted, Some(&who)).await
    })?;
    Ok(answer(config))
}

pub(super) fn cleanup_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    rules: &[S3CleanupRule],
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    let mut names = BTreeSet::new();
    for (i, r) in rules.iter().enumerate() {
        if r.id.trim().is_empty() || r.id.len() > 255 || !names.insert(r.id.as_str()) {
            return Err(invalid_at("id", i));
        }
        for (field, days) in [
            ("expire_days", r.expire_days),
            ("noncurrent_days", r.noncurrent_days),
            ("abort_uploads_days", r.abort_uploads_days),
        ] {
            if days == Some(0) {
                return Err(invalid_at(field, i));
            }
        }
        if r.noncurrent_keep.is_some() && r.noncurrent_days.is_none() {
            return Err(invalid_at("noncurrent_days", i));
        }
        let removes = r.expire_days.is_some()
            || r.expire_date_ms.is_some()
            || r.expire_delete_markers
            || r.noncurrent_days.is_some()
            || r.abort_uploads_days.is_some();
        if !removes {
            return Err(invalid_at("rule", i));
        }
    }
    let config = LifecycleConfig {
        rules: rules.iter().map(rule_from_wire).collect(),
    };
    let config = if rules.is_empty() {
        None
    } else {
        config
            .validate()
            .map_err(|e| invalid_by_engine("rules", e))?;
        Some(config)
    };
    let config = save(ctx, instance_id, bucket, |e, who| async move {
        e.put_bucket_lifecycle(bucket, config, Some(&who)).await
    })?;
    Ok(S3Payload::BucketCleanupSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

pub(super) fn cors_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    rules: &[S3CorsRule],
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    for (i, r) in rules.iter().enumerate() {
        let page = |o: &String| {
            o == "*"
                || ["https://", "http://"].iter().any(|s| {
                    o.strip_prefix(s)
                        .is_some_and(|h| !h.is_empty() && !h.contains(['/', ' ']))
                })
        };
        if r.origins.is_empty() || !r.origins.iter().all(page) {
            return Err(invalid_at("origins", i));
        }
        if r.methods.is_empty() {
            return Err(invalid_at("methods", i));
        }
        if r.max_age_secs.is_some_and(|s| s < 0) {
            return Err(invalid_at("max_age_secs", i));
        }
    }
    let config = CorsConfig {
        rules: rules
            .iter()
            .map(|r| CorsRule {
                id: r.id.clone().filter(|i| !i.is_empty()),
                allowed_origins: r.origins.clone(),
                allowed_methods: r.methods.clone(),
                allowed_headers: r.allowed_headers.clone(),
                expose_headers: r.expose_headers.clone(),
                max_age_secs: r.max_age_secs,
            })
            .collect(),
    };
    let config = if rules.is_empty() {
        None
    } else {
        config
            .validate()
            .map_err(|e| invalid_by_engine("rules", e))?;
        Some(config)
    };
    let config = save(ctx, instance_id, bucket, |e, who| async move {
        e.put_bucket_cors(bucket, config, Some(&who)).await
    })?;
    Ok(S3Payload::BucketCorsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

pub(super) fn tags_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    tags: &[S3Pair],
) -> Result<S3Payload, ProtocolError> {
    require_bucket_admin(ctx, instance_id, bucket)?;
    if let Some(i) = tags.iter().position(|t| t.name.starts_with(SYSTEM_TAG)) {
        return Err(invalid_at("tags", i));
    }
    let mut all = pairs(&config_of(ctx, instance_id, bucket)?.system_tags);
    all.extend(pairs(tags));
    tentaflow_s3::store::lock::validate_bucket_tags(&all)
        .map_err(|e| invalid_by_engine("tags", e))?;
    let all = (!all.is_empty()).then_some(all);
    let config = save(ctx, instance_id, bucket, |e, who| async move {
        e.put_bucket_tags(bucket, all, Some(&who)).await
    })?;
    Ok(S3Payload::BucketTagsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

// ---- who may use the bucket -----------------------------------------------------

/// The state of both parts, as one name.
fn revision(rows: &BTreeSet<repo::AclRow>, policy: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut part = |s: &str| {
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    };
    for r in rows {
        part(&r.subject_type);
        part(&r.subject_id);
        part(&r.action);
        part(&r.effect);
    }
    part(if policy.is_some() { "policy" } else { "none" });
    part(policy.unwrap_or_default());
    hex::encode(&h.finalize()[..16])
}

/// Both parts as they are now.
struct Access {
    rows: BTreeSet<repo::AclRow>,
    policy: Option<String>,
    policy_is_public: bool,
}

impl Access {
    fn read(
        ctx: &HandlerContext,
        run: &app::Running,
        instance_id: &str,
        row: &repo::DbS3Bucket,
    ) -> Result<Self, ProtocolError> {
        let cfg = block_on(run.engine.bucket_config(&row.bucket))?.map_err(engine_err)?;
        Ok(Self {
            rows: repo::s3_acl_rows(&ctx.state.db, instance_id, &row.bucket_id).map_err(db_err)?,
            policy_is_public: cfg.policy.as_ref().is_some_and(|p| p.parsed.is_public()),
            policy: cfg.policy.map(|p| p.text),
        })
    }

    fn revision(&self) -> String {
        revision(&self.rows, self.policy.as_deref())
    }

    fn to_wire(
        &self,
        ctx: &HandlerContext,
        instance_id: &str,
        row: &repo::DbS3Bucket,
    ) -> Result<S3BucketAccess, ProtocolError> {
        let db = &ctx.state.db;
        let grants = acl_grants(ctx, instance_id, &self.rows)?;
        let who: BTreeSet<(&str, &str)> = grants
            .iter()
            .map(|g| (g.subject_type.as_str(), g.subject_id.as_str()))
            .collect();
        let mut names = Vec::new();
        for (subject_type, subject_id) in who {
            let (name, members) = match subject_type {
                "group" => match repository::get_group_by_id(db, subject_id).map_err(db_err)? {
                    Some(g) => {
                        let m = repository::list_group_members(db, subject_id).map_err(db_err)?;
                        (Some(g.name), Some(m.len() as u64))
                    }
                    None => (None, None),
                },
                "user" => (
                    subject_name(ctx, instance_id, &format!("user:{subject_id}"))?,
                    None,
                ),
                _ => (
                    repo::s3_key_get(db, subject_id)
                        .map_err(db_err)?
                        .map(|k| k.name),
                    None,
                ),
            };
            names.push(S3SubjectName {
                subject_type: subject_type.to_string(),
                subject_id: subject_id.to_string(),
                name: name.unwrap_or_default(),
                members,
            });
        }
        Ok(S3BucketAccess {
            revision: self.revision(),
            owner: row.owner_subject(),
            owner_name: subject_name(ctx, instance_id, &row.owner_subject())?,
            names,
            grants,
            policy: self.policy.clone(),
            policy_is_public: self.policy_is_public,
        })
    }
}

pub(super) fn access_get(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let access = Access::read(ctx, &run, instance_id, &row)?.to_wire(ctx, instance_id, &row)?;
    Ok(S3Payload::BucketAccessGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        access,
    })
}

pub(super) fn access_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    read_revision: &str,
    grants: &[S3AclGrant],
    policy: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let before = Access::read(ctx, &run, instance_id, &row)?;
    let changed = || refuse("access_changed", []);
    if before.revision() != read_revision {
        return Err(changed());
    }
    let mut after = BTreeSet::new();
    for (i, g) in grants.iter().enumerate() {
        // A program whose last key is gone is shown by its identity.
        let gone = |r: &repo::AclRow| r.subject_type == "api_key" && r.subject_id == g.subject_id;
        let (subject_type, subject_id) =
            match acl_subject(ctx, instance_id, &g.subject_type, &g.subject_id) {
                Ok(s) => s,
                Err(_) if g.subject_type == "key" && before.rows.iter().any(gone) => {
                    ("api_key", g.subject_id.clone())
                }
                Err(_) => return Err(invalid_at("subject", i)),
            };
        let new = repo::AclRow {
            subject_type: subject_type.to_string(),
            subject_id,
            action: g.action.clone(),
            effect: g.effect.clone(),
        };
        if !before.rows.contains(&new) {
            check_grant(g).map_err(|_| invalid_at("grant", i))?;
            if !subject_exists(ctx, &new)? {
                return Err(invalid_at("subject", i));
            }
        }
        // One entry for each person and action: the other would be lost.
        let same = |r: &repo::AclRow| {
            (&r.subject_type, &r.subject_id, &r.action)
                == (&new.subject_type, &new.subject_id, &new.action)
        };
        if after.iter().any(same) {
            return Err(invalid_at("grant", i));
        }
        after.insert(new);
    }
    let who = caller_principal(ctx)?;
    let policy_changes = policy != before.policy.as_deref();
    if policy_changes {
        // As `BucketPolicySet`: only those who may always repair a policy
        // that locks everybody out (plan 7.4).
        require(ctx, instance_id, "s3.admin")?;
        block_on(run.engine.replace_bucket_policy(
            bucket,
            before.policy.as_deref(),
            policy,
            Some(&who),
        ))?
        .map_err(engine_err)?
        .ok_or_else(changed)?;
    }
    if before.rows != after {
        let saved = repo::s3_acl_replace(
            &ctx.state.db,
            instance_id,
            &row,
            &before.rows,
            &after,
            user_id(ctx)?,
            &app::local_node_id(),
        )
        .map_err(db_err);
        if !matches!(saved, Ok(true)) {
            if policy_changes {
                // Back to what it was, unless somebody has changed it since.
                let back = block_on(run.engine.replace_bucket_policy(
                    bucket,
                    policy,
                    before.policy.as_deref(),
                    Some(&who),
                ))?;
                if let Err(e) = back {
                    tracing::error!("s3 {bucket}: the policy was not taken back: {e}");
                }
            }
            return Err(saved.err().unwrap_or_else(changed));
        }
    }
    let access = Access::read(ctx, &run, instance_id, &row)?.to_wire(ctx, instance_id, &row)?;
    Ok(S3Payload::BucketAccessSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        access,
    })
}

/// A right is given only to somebody who is there (a key was looked up when
/// its identity was).
fn subject_exists(ctx: &HandlerContext, r: &repo::AclRow) -> Result<bool, ProtocolError> {
    let db = &ctx.state.db;
    Ok(match r.subject_type.as_str() {
        "user" => repository::get_user_account_by_id(db, &r.subject_id)
            .map_err(db_err)?
            .is_some(),
        "group" => repository::get_group_by_id(db, &r.subject_id)
            .map_err(db_err)?
            .is_some(),
        _ => true,
    })
}
