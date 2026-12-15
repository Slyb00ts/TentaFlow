//! Bucket lifecycle (plan §6.6): rules, their validation and evaluation.
//! The executor is `Engine::apply_lifecycle`; every removal it asks for goes
//! through the writer's single lock check (`ensure_removable`), never around it.

use serde::{Deserialize, Serialize};

use super::lock::{Tags, DAY_MS};
use crate::error::{Error, Result};

pub const MAX_RULES: usize = 1000;
const MAX_ID: usize = 255;
const MAX_NEWER_NONCURRENT: u32 = 100;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleConfig {
    pub rules: Vec<LifecycleRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleRule {
    pub id: String,
    pub enabled: bool,
    /// The rule-level `Prefix` (the older form). Kept apart from `filter`, so
    /// GetBucketLifecycleConfiguration returns the shape that was put.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<RuleFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiration: Option<Expiration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noncurrent: Option<NoncurrentExpiration>,
    /// `AbortIncompleteMultipartUpload.DaysAfterInitiation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort_mpu_days: Option<u32>,
}

/// `Filter` as it was sent: at most one member; `and` holds combinations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_gt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_lt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub and: Option<AndFilter>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Tags,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_gt: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_lt: Option<u64>,
}

/// Expiration of current versions: exactly one member.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expiration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
    /// Midnight UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_object_delete_marker: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoncurrentExpiration {
    pub days: u32,
    /// Keep this many newest noncurrent versions regardless of age.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_versions: Option<u32>,
}

/// The effective conditions of a rule, from either form of its filter.
#[derive(Debug, Default)]
struct Conditions<'a> {
    prefix: &'a str,
    tags: Vec<&'a (String, String)>,
    size_gt: Option<u64>,
    size_lt: Option<u64>,
}

/// The midnight UTC at or after `ms`. S3 rounds every lifecycle due time up
/// to the next midnight, so objects of one day go together.
pub fn ceil_midnight(ms: i64) -> i64 {
    if ms.rem_euclid(DAY_MS) == 0 {
        ms
    } else {
        (ms.div_euclid(DAY_MS) + 1) * DAY_MS
    }
}

/// The last midnight UTC at or before `ms`.
pub fn floor_midnight(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS) * DAY_MS
}

/// Due time of something `days` after `since_ms` (rounded as S3 does).
pub fn due_after(since_ms: i64, days: u32) -> i64 {
    ceil_midnight(since_ms.saturating_add(i64::from(days) * DAY_MS))
}

/// Latest start time `t` with `due_after(t, days) <= now`: everything that
/// started at or before it is due.
pub fn started_by(now_ms: i64, days: u32) -> i64 {
    floor_midnight(now_ms).saturating_sub(i64::from(days) * DAY_MS)
}

fn invalid_arg(m: &str) -> Error {
    Error::InvalidArgument(m.into())
}

fn invalid_req(m: &str) -> Error {
    Error::InvalidRequest(m.into())
}

impl LifecycleRule {
    fn conditions(&self) -> Conditions<'_> {
        if let Some(p) = &self.prefix {
            return Conditions {
                prefix: p,
                ..Default::default()
            };
        }
        let Some(f) = &self.filter else {
            return Conditions::default();
        };
        if let Some(a) = &f.and {
            return Conditions {
                prefix: a.prefix.as_deref().unwrap_or(""),
                tags: a.tags.iter().collect(),
                size_gt: a.size_gt,
                size_lt: a.size_lt,
            };
        }
        Conditions {
            prefix: f.prefix.as_deref().unwrap_or(""),
            tags: f.tag.iter().collect(),
            size_gt: f.size_gt,
            size_lt: f.size_lt,
        }
    }

    /// Key prefix the rule applies to (empty = the whole bucket).
    pub fn key_prefix(&self) -> &str {
        self.conditions().prefix
    }

    /// Whether an object version is in the rule's scope. Every tag of the
    /// filter must be on the version; size bounds are exclusive.
    pub fn matches(&self, key: &str, tags: &Tags, size: u64) -> bool {
        let c = self.conditions();
        key.starts_with(c.prefix)
            && c.tags.iter().all(|t| tags.contains(t))
            && c.size_gt.is_none_or(|g| size > g)
            && c.size_lt.is_none_or(|l| size < l)
    }

    fn has_tag_filter(&self) -> bool {
        !self.conditions().tags.is_empty()
    }

    fn has_size_filter(&self) -> bool {
        let c = self.conditions();
        c.size_gt.is_some() || c.size_lt.is_some()
    }

    /// When the current version written at `last_modified_ms` expires under
    /// this rule; `None` = the rule does not expire current versions.
    pub fn current_due(&self, last_modified_ms: i64) -> Option<i64> {
        let e = self.expiration.as_ref()?;
        match (e.days, e.date_ms) {
            (Some(d), _) => Some(due_after(last_modified_ms, d)),
            (None, Some(date)) => Some(date),
            _ => None,
        }
    }

    pub fn expires_markers(&self) -> bool {
        self.expiration
            .as_ref()
            .is_some_and(|e| e.expired_object_delete_marker == Some(true))
    }

    fn validate(&self) -> Result<()> {
        if self.id.is_empty() || self.id.len() > MAX_ID {
            return Err(invalid_arg(
                "ID length should not exceed allowed limit of 255",
            ));
        }
        if self.prefix.is_some() && self.filter.is_some() {
            return Err(Error::MalformedXml(
                "a rule takes either Prefix or Filter, not both".into(),
            ));
        }
        if let Some(f) = &self.filter {
            let members = [
                f.prefix.is_some(),
                f.tag.is_some(),
                f.size_gt.is_some(),
                f.size_lt.is_some(),
                f.and.is_some(),
            ];
            if members.iter().filter(|m| **m).count() > 1 {
                return Err(Error::MalformedXml(
                    "Filter takes one member; use And to combine conditions".into(),
                ));
            }
            if let Some(a) = &f.and {
                let mut seen = std::collections::HashSet::new();
                if !a.tags.iter().all(|(k, _)| seen.insert(k.as_str())) {
                    return Err(invalid_req("Duplicate Tag Keys are not allowed."));
                }
            }
        }
        let c = self.conditions();
        if let (Some(g), Some(l)) = (c.size_gt, c.size_lt) {
            if g >= l {
                return Err(invalid_arg(
                    "ObjectSizeGreaterThan must be less than ObjectSizeLessThan",
                ));
            }
        }
        if self.expiration.is_none() && self.noncurrent.is_none() && self.abort_mpu_days.is_none() {
            return Err(invalid_req(
                "At least one action needs to be specified in a rule",
            ));
        }
        if let Some(e) = &self.expiration {
            let set = [
                e.days.is_some(),
                e.date_ms.is_some(),
                e.expired_object_delete_marker.is_some(),
            ];
            if set.iter().filter(|m| **m).count() != 1 {
                return Err(Error::MalformedXml(
                    "Expiration takes exactly one of Days, Date or ExpiredObjectDeleteMarker"
                        .into(),
                ));
            }
            if e.days == Some(0) {
                return Err(invalid_arg(
                    "'Days' for Expiration action must be a positive integer",
                ));
            }
            if e.date_ms.is_some_and(|d| d.rem_euclid(DAY_MS) != 0) {
                return Err(invalid_arg("'Date' must be at midnight GMT"));
            }
            if e.expired_object_delete_marker.is_some() && self.has_tag_filter() {
                return Err(invalid_req(
                    "ExpiredObjectDeleteMarker cannot be specified with object tags",
                ));
            }
        }
        if let Some(n) = &self.noncurrent {
            if n.days == 0 {
                return Err(invalid_arg(
                    "'NoncurrentDays' for NoncurrentVersionExpiration action must be a positive integer",
                ));
            }
            if n.newer_versions
                .is_some_and(|v| v == 0 || v > MAX_NEWER_NONCURRENT)
            {
                return Err(invalid_arg(
                    "'NewerNoncurrentVersions' must be an integer between 1 and 100",
                ));
            }
        }
        if let Some(d) = self.abort_mpu_days {
            if d == 0 {
                return Err(invalid_arg(
                    "'DaysAfterInitiation' for AbortIncompleteMultipartUpload action must be a positive integer",
                ));
            }
            if self.has_tag_filter() || self.has_size_filter() {
                return Err(invalid_req(
                    "AbortIncompleteMultipartUpload cannot be specified with object tags or size",
                ));
            }
        }
        Ok(())
    }
}

impl LifecycleConfig {
    /// The S3 rules for a configuration (codes as s3-tests expects them).
    pub fn validate(&self) -> Result<()> {
        if self.rules.is_empty() || self.rules.len() > MAX_RULES {
            return Err(Error::MalformedXml(
                "a lifecycle configuration holds 1 to 1000 rules".into(),
            ));
        }
        let mut ids = std::collections::HashSet::new();
        for r in &self.rules {
            r.validate()?;
            if !ids.insert(r.id.as_str()) {
                return Err(invalid_arg("Rule ID must be unique"));
            }
        }
        Ok(())
    }

    /// The earliest expiration of a current version among the enabled rules
    /// that cover it: (due time, rule id), for `x-amz-expiration`.
    pub fn expiration_of(
        &self,
        key: &str,
        tags: &Tags,
        size: u64,
        last_modified_ms: i64,
    ) -> Option<(i64, &str)> {
        self.rules
            .iter()
            .filter(|r| r.enabled && r.matches(key, tags, size))
            .filter_map(|r| r.current_due(last_modified_ms).map(|d| (d, r.id.as_str())))
            .min_by_key(|(d, _)| *d)
    }
}

/// What one lifecycle pass over a bucket did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LifecycleReport {
    /// Current versions expired (removed, or a delete marker added).
    pub expired: u64,
    /// Noncurrent versions removed for good.
    pub noncurrent: u64,
    /// Expired object delete markers removed.
    pub markers: u64,
    /// Incomplete multipart uploads aborted.
    pub aborted: u64,
    /// Bytes of the removed versions and aborted parts.
    pub bytes: u64,
    /// Due versions kept by a retention or a legal hold.
    pub kept_locked: u64,
    /// The pass stopped early because the access log could take no more
    /// records; the next pass continues.
    pub interrupted: bool,
}

impl LifecycleReport {
    pub fn is_empty(&self) -> bool {
        self.expired == 0
            && self.noncurrent == 0
            && self.markers == 0
            && self.aborted == 0
            && self.kept_locked == 0
            && !self.interrupted
    }
}
