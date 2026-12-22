// =============================================================================
// File: s3/quota.rs - quotas of the instance and of projects (plan §6.7, S3-5).
//
//       A bucket's own quota lives in its `s3_buckets` row (`quota_bytes`,
//       `quota_objects`, `project_id`); the instance's and each project's in
//       the instance's replicated `addon_config` (`__s3_quota/instance`,
//       `__s3_quota/project/<id>`), so every node of the instance sees the
//       same limits without a schema change. The engine sums the usage of the
//       buckets each quota covers on this node and reserves concurrent
//       writes (`tentaflow_s3::store::quota`).
// =============================================================================

use anyhow::{bail, Context, Result};
use tentaflow_protocol::s3::S3QuotaLimits;
use tentaflow_s3::store::quota::QuotaLimits;

use crate::db::repository::{self, s3 as repo};
use crate::db::DbPool;

const PREFIX: &str = "__s3_quota/";
pub const INSTANCE_SCOPE: &str = "instance";
pub const PROJECT_SCOPE_PREFIX: &str = "project:";

fn key_of(scope: &str) -> Result<String> {
    if scope == INSTANCE_SCOPE {
        return Ok(format!("{PREFIX}instance"));
    }
    match scope.strip_prefix(PROJECT_SCOPE_PREFIX) {
        Some(p) if !p.is_empty() && p.len() <= 128 && !p.contains('/') => {
            Ok(format!("{PREFIX}project/{p}"))
        }
        _ => bail!("scope must be `instance` or `project:<id>`"),
    }
}

pub fn to_engine(l: S3QuotaLimits) -> QuotaLimits {
    QuotaLimits {
        bytes: l.bytes,
        objects: l.objects,
    }
}

pub fn to_wire(l: QuotaLimits) -> S3QuotaLimits {
    S3QuotaLimits {
        bytes: l.bytes,
        objects: l.objects,
    }
}

/// Every instance and project quota: (scope, limits).
pub fn list(db: &DbPool, instance_id: &str) -> Result<Vec<(String, QuotaLimits)>> {
    let rows = repository::list_addon_config_prefixed(db, instance_id, PREFIX)?;
    let mut out = Vec::new();
    for (rest, value, _) in rows {
        let scope = if rest == "instance" {
            INSTANCE_SCOPE.to_string()
        } else if let Some(p) = rest.strip_prefix("project/") {
            format!("{PROJECT_SCOPE_PREFIX}{p}")
        } else {
            continue;
        };
        let limits: QuotaLimits = serde_json::from_str(&value).context("stored S3 quota")?;
        out.push((scope, limits));
    }
    Ok(out)
}

/// Sets (or, with no limit, removes) the quota of the instance or a project,
/// with audit `s3.quota.set`.
pub fn set(
    db: &DbPool,
    instance_id: &str,
    scope: &str,
    limits: QuotaLimits,
    actor_user_id: &str,
    node_id: &str,
) -> Result<()> {
    let key = key_of(scope)?;
    if limits.is_unlimited() {
        repository::delete_addon_config_value(db, instance_id, &key)?;
    } else {
        let value = serde_json::to_string(&limits)?;
        repository::upsert_addon_config_value(
            db,
            instance_id,
            &key,
            &value,
            false,
            Some(actor_user_id),
        )?;
    }
    repository::log_audit(
        db,
        Some(actor_user_id),
        Some(instance_id),
        "s3.quota.set",
        Some(&format!("s3_instance:{instance_id}")),
        Some(
            &serde_json::json!({ "scope": scope, "bytes": limits.bytes, "objects": limits.objects })
                .to_string(),
        ),
        None,
        Some(node_id),
    )?;
    repo::bump_s3_generation();
    Ok(())
}
