//! Lifecycle and CORS configurations between s3s DTOs and the engine's
//! types. GET returns the rules in the shape they were put (rule-level
//! `Prefix` stays apart from `Filter`).

use s3s::dto::*;
use s3s::{S3Error, S3ErrorCode, S3Result};

use super::convert::{ms, ts};
use crate::store::cors::{CorsConfig, CorsRule};
use crate::store::lifecycle::{
    AndFilter, Expiration, LifecycleConfig, LifecycleRule, NoncurrentExpiration, RuleFilter,
};
use crate::store::volume::random_hex;

fn malformed(m: &str) -> S3Error {
    S3Error::with_message(S3ErrorCode::MalformedXML, m.to_string())
}

fn invalid_arg(m: &str) -> S3Error {
    S3Error::with_message(S3ErrorCode::InvalidArgument, m.to_string())
}

fn days(v: i32, what: &str) -> S3Result<u32> {
    u32::try_from(v).map_err(|_| invalid_arg(&format!("'{what}' must be a positive integer")))
}

fn size(v: i64) -> S3Result<u64> {
    u64::try_from(v).map_err(|_| invalid_arg("Object size must be a non-negative integer"))
}

fn tag_pair(t: &Tag) -> S3Result<(String, String)> {
    match (&t.key, &t.value) {
        (Some(k), Some(v)) => Ok((k.clone(), v.clone())),
        _ => Err(malformed("Tag needs Key and Value")),
    }
}

fn filter_from(f: &LifecycleRuleFilter) -> S3Result<RuleFilter> {
    let and = match &f.and {
        None => None,
        Some(a) => Some(AndFilter {
            prefix: a.prefix.clone(),
            tags: a
                .tags
                .iter()
                .flatten()
                .map(tag_pair)
                .collect::<S3Result<_>>()?,
            size_gt: a.object_size_greater_than.map(size).transpose()?,
            size_lt: a.object_size_less_than.map(size).transpose()?,
        }),
    };
    Ok(RuleFilter {
        prefix: f.prefix.clone(),
        tag: f.tag.as_ref().map(tag_pair).transpose()?,
        size_gt: f.object_size_greater_than.map(size).transpose()?,
        size_lt: f.object_size_less_than.map(size).transpose()?,
        and,
    })
}

fn rule_from(r: &s3s::dto::LifecycleRule) -> S3Result<LifecycleRule> {
    let enabled = match r.status.as_str() {
        ExpirationStatus::ENABLED => true,
        ExpirationStatus::DISABLED => false,
        _ => return Err(malformed("Status must be Enabled or Disabled")),
    };
    // Plan §6.6: one storage class, so no transitions.
    if r.transitions.as_ref().is_some_and(|t| !t.is_empty())
        || r.noncurrent_version_transitions
            .as_ref()
            .is_some_and(|t| !t.is_empty())
    {
        return Err(S3Error::with_message(
            S3ErrorCode::InvalidRequest,
            "Transition actions are not supported: the server has a single storage class.",
        ));
    }
    let expiration = match &r.expiration {
        None => None,
        Some(e) => Some(Expiration {
            days: e.days.map(|d| days(d, "Days")).transpose()?,
            date_ms: e.date.as_ref().map(ms),
            expired_object_delete_marker: e.expired_object_delete_marker,
        }),
    };
    let noncurrent = match &r.noncurrent_version_expiration {
        None => None,
        Some(n) => Some(NoncurrentExpiration {
            days: days(
                n.noncurrent_days
                    .ok_or_else(|| malformed("NoncurrentVersionExpiration needs NoncurrentDays"))?,
                "NoncurrentDays",
            )?,
            newer_versions: n
                .newer_noncurrent_versions
                .map(|v| days(v, "NewerNoncurrentVersions"))
                .transpose()?,
        }),
    };
    let abort_mpu_days = match &r.abort_incomplete_multipart_upload {
        None => None,
        Some(a) => Some(days(
            a.days_after_initiation.ok_or_else(|| {
                malformed("AbortIncompleteMultipartUpload needs DaysAfterInitiation")
            })?,
            "DaysAfterInitiation",
        )?),
    };
    Ok(LifecycleRule {
        // S3 names a rule without an id itself.
        id: r.id.clone().unwrap_or_else(|| random_hex(16)),
        enabled,
        prefix: r.prefix.clone(),
        filter: r.filter.as_ref().map(filter_from).transpose()?,
        expiration,
        noncurrent,
        abort_mpu_days,
    })
}

pub(super) fn lifecycle_from_dto(
    c: Option<BucketLifecycleConfiguration>,
) -> S3Result<LifecycleConfig> {
    let c = c.ok_or_else(|| malformed("LifecycleConfiguration is missing"))?;
    Ok(LifecycleConfig {
        rules: c.rules.iter().map(rule_from).collect::<S3Result<_>>()?,
    })
}

fn tag_dto((k, v): &(String, String)) -> Tag {
    Tag {
        key: Some(k.clone()),
        value: Some(v.clone()),
    }
}

fn filter_dto(f: &RuleFilter) -> LifecycleRuleFilter {
    LifecycleRuleFilter {
        and: f.and.as_ref().map(|a| LifecycleRuleAndOperator {
            prefix: a.prefix.clone(),
            tags: (!a.tags.is_empty()).then(|| a.tags.iter().map(tag_dto).collect()),
            object_size_greater_than: a.size_gt.map(|v| v as i64),
            object_size_less_than: a.size_lt.map(|v| v as i64),
        }),
        prefix: f.prefix.clone(),
        tag: f.tag.as_ref().map(tag_dto),
        object_size_greater_than: f.size_gt.map(|v| v as i64),
        object_size_less_than: f.size_lt.map(|v| v as i64),
    }
}

pub(super) fn lifecycle_to_dto(c: &LifecycleConfig) -> Vec<s3s::dto::LifecycleRule> {
    c.rules
        .iter()
        .map(|r| s3s::dto::LifecycleRule {
            id: Some(r.id.clone()),
            status: ExpirationStatus::from_static(if r.enabled {
                ExpirationStatus::ENABLED
            } else {
                ExpirationStatus::DISABLED
            }),
            prefix: r.prefix.clone(),
            filter: r.filter.as_ref().map(filter_dto),
            expiration: r.expiration.as_ref().map(|e| LifecycleExpiration {
                days: e.days.map(|d| d as i32),
                date: e.date_ms.map(ts),
                expired_object_delete_marker: e.expired_object_delete_marker,
            }),
            noncurrent_version_expiration: r.noncurrent.as_ref().map(|n| {
                NoncurrentVersionExpiration {
                    noncurrent_days: Some(n.days as i32),
                    newer_noncurrent_versions: n.newer_versions.map(|v| v as i32),
                }
            }),
            abort_incomplete_multipart_upload: r.abort_mpu_days.map(|d| {
                AbortIncompleteMultipartUpload {
                    days_after_initiation: Some(d as i32),
                }
            }),
            noncurrent_version_transitions: None,
            transitions: None,
        })
        .collect()
}

pub(super) fn cors_from_dto(c: &CORSConfiguration) -> CorsConfig {
    CorsConfig {
        rules: c
            .cors_rules
            .iter()
            .map(|r| CorsRule {
                id: r.id.clone(),
                allowed_origins: r.allowed_origins.clone(),
                allowed_methods: r.allowed_methods.clone(),
                allowed_headers: r.allowed_headers.clone().unwrap_or_default(),
                expose_headers: r.expose_headers.clone().unwrap_or_default(),
                max_age_secs: r.max_age_seconds,
            })
            .collect(),
    }
}

pub(super) fn cors_to_dto(c: &CorsConfig) -> Vec<CORSRule> {
    c.rules
        .iter()
        .map(|r| CORSRule {
            id: r.id.clone(),
            allowed_origins: r.allowed_origins.clone(),
            allowed_methods: r.allowed_methods.clone(),
            allowed_headers: (!r.allowed_headers.is_empty()).then(|| r.allowed_headers.clone()),
            expose_headers: (!r.expose_headers.is_empty()).then(|| r.expose_headers.clone()),
            max_age_seconds: r.max_age_secs,
        })
        .collect()
}

/// `x-amz-expiration: expiry-date="<HTTP date>", rule-id="<id>"`.
pub(super) fn expiration_header(e: Option<(i64, String)>) -> Option<String> {
    let (due, id) = e?;
    let date = super::http_date(&ts(due))?;
    Some(format!("expiry-date=\"{date}\", rule-id=\"{id}\""))
}
