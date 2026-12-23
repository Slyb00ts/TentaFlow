// =============================================================================
// File: dispatch/s3/settings.rs - the settings of a bucket in the console
//       (S3-7): versions, the deletion lock, the automatic cleanup, web pages
//       (CORS), tags, what files are described with, how they are named, and
//       who may use the bucket.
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

use std::sync::Arc;

use tentaflow_protocol::s3::{
    S3BucketAccess, S3BucketConfig, S3CleanupRule, S3CorsRule, S3DefaultRetention, S3Field,
    S3NamePart, S3NameRules, S3Pair, S3SubjectName, S3TransferRules,
};
use tentaflow_s3::store::cors::{CorsConfig, CorsRule};
use tentaflow_s3::store::fields;
use tentaflow_s3::store::lifecycle::{
    AndFilter, Expiration, LifecycleConfig, LifecycleRule, NoncurrentExpiration, RuleFilter,
};
use tentaflow_s3::store::lock::{BucketConfig, DefaultRetention, LockMode, Versioning};
use tentaflow_s3::store::meta::{self, ConfigChange};
use tentaflow_s3::store::naming::{NamePart, NameRules};
use tentaflow_s3::store::Engine;

use super::objects::{audit, refuse, subject_name};
use super::search::{field_from_wire, field_to_wire};
use super::*;

/// Tags the platform gives a bucket (its template and zone).
const SYSTEM_TAG: &str = "tentaflow:";

/// What each answer carries: the settings as the bucket keeps them now.
fn config_of(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &repo::DbS3Bucket,
) -> Result<S3BucketConfig, ProtocolError> {
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    // Read again: a change may have come since.
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, &bucket.bucket)
        .map_err(db_err)?
        .filter(|b| b.bucket_id == bucket.bucket_id)
        .ok_or_else(|| refuse("no_such_bucket", []))?;
    let cfg = on_bucket(&row, run.engine.bucket_config(&row.bucket))?;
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
        cleanup_revision: meta::revision(&cfg.lifecycle),
        cors_revision: meta::revision(&cfg.cors),
        tags_revision: meta::revision(&cfg.tags),
        fields: cfg.fields().iter().map(field_to_wire).collect(),
        fields_revision: meta::revision(&cfg.fields),
        transfer: S3TransferRules {
            checksum_required: cfg.transfer().checksum_required,
            refuse_same_content: cfg.transfer().refuse_same_content,
        },
        transfer_revision: meta::revision(&cfg.transfer),
        naming: cfg.naming.as_ref().map(naming_to_wire).unwrap_or_default(),
        naming_revision: meta::revision(&cfg.naming),
        keeping: cfg.keeping.as_ref().map(super::keeping::to_wire),
        keeping_revision: meta::revision(&cfg.keeping),
    }
}

pub(super) fn naming_to_wire(n: &NameRules) -> S3NameRules {
    let part = |p: &NamePart| S3NamePart {
        label: p.label.clone(),
        values: p.values.clone(),
    };
    S3NameRules {
        enabled: n.enabled,
        parts: n.parts.iter().map(part).collect(),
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

/// Saves one part of the bucket the caller administers; the engine runs here.
fn save<F>(
    ctx: &HandlerContext,
    instance_id: &str,
    row: &repo::DbS3Bucket,
    change: impl FnOnce(Arc<Engine>, tentaflow_s3::Principal) -> F,
) -> Result<S3BucketConfig, ProtocolError>
where
    F: std::future::Future<Output = tentaflow_s3::Result<BucketConfig>>,
{
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    on_bucket(row, change(run.engine.clone(), caller_principal(ctx)?))?;
    config_of(ctx, instance_id, row)
}

/// [`save`] for a part that has a revision. `seen` is the one the person
/// changes; by now it may be another, saved by somebody else meanwhile.
pub(super) fn save_seen(
    ctx: &HandlerContext,
    instance_id: &str,
    row: &repo::DbS3Bucket,
    change: ConfigChange,
    seen: Option<&str>,
    changed: &str,
) -> Result<S3BucketConfig, ProtocolError> {
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let who = caller_principal(ctx)?;
    let seen = seen.map(str::to_string);
    let name = row.bucket.as_str();
    let saved = run.engine.change_config(name, change, seen, Some(&who));
    let saved = tentaflow_s3::authz::on_bucket(name, &row.bucket_id, saved);
    block_on(saved)?.map_err(|e| match e {
        tentaflow_s3::Error::PreconditionFailed => refuse(changed, []),
        e => engine_err(e),
    })?;
    config_of(ctx, instance_id, row)
}

pub(super) fn config_get(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    Ok(S3Payload::BucketConfigGetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config: config_of(ctx, instance_id, &row)?,
    })
}

pub(super) fn versioning_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    enabled: bool,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let now = config_of(ctx, instance_id, &row)?;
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
        save(ctx, instance_id, &row, |e, who| async move {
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
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let now = config_of(ctx, instance_id, &row)?;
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
    let config = save(ctx, instance_id, &row, |e, who| async move {
        e.put_object_lock_config(bucket, wanted, Some(&who)).await
    })?;
    Ok(answer(config))
}

pub(super) fn cleanup_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    rules: &[S3CleanupRule],
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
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
    let change = ConfigChange::Lifecycle(config);
    let config = save_seen(ctx, instance_id, &row, change, seen, "cleanup_changed")?;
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
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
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
    let change = ConfigChange::Cors(config);
    let config = save_seen(ctx, instance_id, &row, change, seen, "cors_changed")?;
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
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    if let Some(i) = tags.iter().position(|t| t.name.starts_with(SYSTEM_TAG)) {
        return Err(invalid_at("tags", i));
    }
    let mut all = pairs(&config_of(ctx, instance_id, &row)?.system_tags);
    all.extend(pairs(tags));
    tentaflow_s3::store::lock::validate_bucket_tags(&all)
        .map_err(|e| invalid_by_engine("tags", e))?;
    let all = (!all.is_empty()).then_some(all);
    let change = ConfigChange::Tags(all);
    let config = save_seen(ctx, instance_id, &row, change, seen, "tags_changed")?;
    Ok(S3Payload::BucketTagsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

pub(super) fn fields_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    fields: &[S3Field],
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let read = fields.iter().enumerate();
    let fields = read
        .map(|(i, f)| field_from_wire(f).ok_or_else(|| invalid_at("fields", i)))
        .collect::<Result<Vec<_>, _>>()?;
    fields::validate(&fields).map_err(|e| invalid_by_engine("fields", e))?;
    let names: Vec<_> = fields.iter().map(|f| f.name.clone()).collect();
    let change = ConfigChange::Fields(Some(fields));
    let config = save_seen(ctx, instance_id, &row, change, seen, "fields_changed")?;
    // The fields stay on the volume, so the entry of the other settings
    // (`s3.bucket.update`) does not speak of them.
    let details = serde_json::json!({ "fields": names });
    audit(ctx, instance_id, bucket, None, "s3.bucket.fields", details)?;
    Ok(S3Payload::BucketFieldsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        config,
    })
}

pub(super) fn naming_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    naming: &S3NameRules,
    seen: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let row = require_bucket_admin(ctx, instance_id, bucket)?;
    let part = |p: &S3NamePart| NamePart {
        label: p.label.clone(),
        values: p.values.clone(),
    };
    let rules = NameRules {
        enabled: naming.enabled,
        parts: naming.parts.iter().map(part).collect(),
    };
    rules
        .validate()
        .map_err(|e| invalid_by_engine("naming", e))?;
    let change = ConfigChange::Naming(Some(rules));
    let config = save_seen(ctx, instance_id, &row, change, seen, "naming_changed")?;
    Ok(S3Payload::BucketNamingSetResponse {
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
    /// Whom the policy names, each with what it meant when it was written.
    in_policy: Vec<(String, String)>,
}

impl Access {
    fn read(
        ctx: &HandlerContext,
        run: &app::Running,
        instance_id: &str,
        row: &repo::DbS3Bucket,
    ) -> Result<Self, ProtocolError> {
        let cfg = on_bucket(row, run.engine.bucket_config(&row.bucket))?;
        Ok(Self {
            rows: repo::s3_acl_rows(&ctx.state.db, instance_id, &row.bucket_id).map_err(db_err)?,
            policy_is_public: cfg.policy.as_ref().is_some_and(|p| p.parsed.is_public()),
            in_policy: cfg
                .policy
                .iter()
                .flat_map(|p| named_in(&p.parsed))
                .collect(),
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
        let grants = acl_grants(ctx, instance_id, &self.rows)?;
        // Everybody once: with a row in the list or not, and by every name
        // the policy has for them.
        let mut who: BTreeMap<(&str, &str), (bool, Vec<String>)> = BTreeMap::new();
        for g in &grants {
            who.entry((&g.subject_type, &g.subject_id)).or_default().0 = true;
        }
        for (arn, means) in &self.in_policy {
            if let Some(subject) = subject_of(means) {
                who.entry(subject).or_default().1.push(arn.clone());
            }
        }
        let people = People::of_org(ctx)?;
        let names = who
            .into_iter()
            .map(|((subject_type, subject_id), (listed, in_policy))| {
                Ok(S3SubjectName {
                    in_policy,
                    ..people.name(ctx, instance_id, subject_type, subject_id, listed)?
                })
            })
            .collect::<Result<_, ProtocolError>>()?;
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

/// Whom a policy names, each with what the name meant when it was written.
fn named_in(policy: &tentaflow_s3::policy::Policy) -> Vec<(String, String)> {
    let bound = policy.bindings();
    let named = policy.named_principals().into_iter();
    named
        .map(|(arn, _)| {
            let means = bound.get(arn).map_or(arn, String::as_str);
            (arn.to_string(), means.to_string())
        })
        .collect()
}

/// The person, group or key a bound principal means.
fn subject_of(means: &str) -> Option<(&'static str, &str)> {
    let (_, who) = means.strip_prefix("arn:aws:iam::")?.split_once(':')?;
    let (kind, id) = who.split_once('/')?;
    match kind {
        "user-id" => Some(("user", id)),
        "group-id" => Some(("group", id)),
        "key" => Some(("key", id)),
        _ => None,
    }
}

/// The people and groups of the caller's organization. Of others only what
/// an access list already says is told.
struct People<'a> {
    org: &'a str,
    /// Id -> name, login.
    users: BTreeMap<String, (String, String)>,
    /// Id -> name, how many of the people are in it.
    groups: BTreeMap<String, (String, u64)>,
}

impl<'a> People<'a> {
    fn of_org(ctx: &'a HandlerContext) -> Result<Self, ProtocolError> {
        let org = org_of(ctx)?;
        let users = repository::list_org_user_names(&ctx.state.db, org).map_err(db_err)?;
        let groups = repository::list_org_groups(&ctx.state.db, org).map_err(db_err)?;
        Ok(Self {
            org,
            users: users
                .into_iter()
                .map(|(id, name, login)| {
                    let unnamed = name.trim().is_empty();
                    (id, (if unnamed { login.clone() } else { name }, login))
                })
                .collect(),
            groups: groups
                .into_iter()
                .map(|g| (g.id, (g.name, g.member_count.max(0) as u64)))
                .collect(),
        })
    }

    fn arn(&self, kind: &str, name: &str) -> String {
        format!("arn:aws:iam::{}:{kind}/{name}", self.org)
    }

    fn user(&self, id: &str) -> Option<S3SubjectName> {
        let (name, login) = self.users.get(id)?;
        Some(S3SubjectName {
            subject_type: "user".into(),
            subject_id: id.to_string(),
            name: name.clone(),
            arn: self.arn("user", login),
            login: login.clone(),
            ..Default::default()
        })
    }

    fn group(&self, id: &str) -> Option<S3SubjectName> {
        let (name, members) = self.groups.get(id)?;
        Some(S3SubjectName {
            subject_type: "group".into(),
            subject_id: id.to_string(),
            name: name.clone(),
            members: Some(*members),
            arn: self.arn("group", name),
            ..Default::default()
        })
    }

    /// Somebody the bucket's access speaks of; `listed` in the access list,
    /// where they are called by their name whoever they are.
    fn name(
        &self,
        ctx: &HandlerContext,
        instance_id: &str,
        subject_type: &str,
        subject_id: &str,
        listed: bool,
    ) -> Result<S3SubjectName, ProtocolError> {
        let db = &ctx.state.db;
        let ours = match subject_type {
            "user" => self.user(subject_id),
            "group" => self.group(subject_id),
            _ => key_of_instance(ctx, instance_id, subject_id)
                .ok()
                .filter(|k| k.org_id == self.org)
                .map(|k| S3SubjectName {
                    subject_type: "key".into(),
                    subject_id: subject_id.to_string(),
                    arn: self.arn("key", &k.access_key_id),
                    name: k.name,
                    ..Default::default()
                }),
        };
        if let Some(ours) = ours {
            return Ok(ours);
        }
        let mut other = S3SubjectName {
            subject_type: subject_type.to_string(),
            subject_id: subject_id.to_string(),
            ..Default::default()
        };
        match subject_type {
            "user" => {
                // An account that is switched off is still one of ours.
                let role = crate::services::org::repo::get_user_role_in_org;
                let ours = role(db, subject_id, self.org)
                    .map_err(|e| db_err(e.into()))?
                    .is_some();
                if ours || listed {
                    let name = subject_name(ctx, instance_id, &format!("user:{subject_id}"))?;
                    other.name = name.unwrap_or_default();
                }
                if ours {
                    let account =
                        repository::get_user_account_by_id(db, subject_id).map_err(db_err)?;
                    other.login = account.map(|u| u.username).unwrap_or_default();
                    other.arn = self.arn("user", &other.login);
                }
            }
            "group" => {
                if let Some(g) = repository::get_group_by_id(db, subject_id).map_err(db_err)? {
                    other.members = Some(0);
                    if listed {
                        other.name = g.name;
                    }
                }
            }
            _ => {}
        }
        Ok(other)
    }
}

/// Most people and groups in one answer.
const MAX_FOUND: usize = 20;
/// Fewer letters would list half of the organization.
const MIN_FIND: usize = 2;

/// People and groups to give access to, for whoever may give it: an
/// administrator of some bucket.
pub(super) fn subject_find(
    ctx: &HandlerContext,
    instance_id: &str,
    text: &str,
) -> Result<S3Payload, ProtocolError> {
    if !has(ctx, instance_id, "s3.admin") {
        require(ctx, instance_id, "s3.keys")?;
        let mut may = false;
        for b in rights::org_buckets(ctx, instance_id)? {
            may = may || administers(ctx, instance_id, &b)?;
        }
        if !may {
            return Err(refuse("not_administrator", []));
        }
    }
    let text = text.trim().to_lowercase();
    if text.chars().count() < MIN_FIND {
        return Err(refuse("invalid", [("field", "text".to_string())]));
    }
    let people = People::of_org(ctx)?;
    let users = people.users.keys().filter_map(|id| people.user(id));
    let groups = people.groups.keys().filter_map(|id| people.group(id));
    let mut found: Vec<((bool, String), S3SubjectName)> = users
        .chain(groups)
        .filter_map(|s| {
            let (name, login) = (s.name.to_lowercase(), s.login.to_lowercase());
            let begins = login.starts_with(&text)
                || name.starts_with(&text)
                || name.split_whitespace().any(|word| word.starts_with(&text));
            let there = begins || name.contains(&text) || login.contains(&text);
            there.then_some(((!begins, name), s))
        })
        .collect();
    found.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(S3Payload::SubjectFindResponse {
        instance_id: instance_id.to_string(),
        more: found.len() > MAX_FOUND,
        subjects: found.into_iter().take(MAX_FOUND).map(|(_, s)| s).collect(),
    })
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
            if !in_organization(ctx, &row.org_id, &new.subject_type, &new.subject_id)? {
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
        on_bucket(
            &row,
            run.engine
                .replace_bucket_policy(bucket, before.policy.as_deref(), policy, Some(&who)),
        )?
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
                let back = on_bucket(
                    &row,
                    run.engine.replace_bucket_policy(
                        bucket,
                        policy,
                        before.policy.as_deref(),
                        Some(&who),
                    ),
                );
                if let Err(e) = back {
                    tracing::error!("s3 {bucket}: the policy was not taken back: {}", e.message);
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
