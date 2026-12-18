//! Bucket and session policies (plan §7.4): a subset of IAM policy JSON,
//! checked in full when stored (an unknown element, operator or key refuses
//! the policy rather than being ignored) and evaluated on every request.
//!
//! Supported: `Version`, `Id`, `Statement` (one or a list) with `Sid`,
//! `Effect`, `Principal` (`*`, `{"AWS": "*"}` or `{"AWS": [ARN, ...]}`, bucket
//! policies only), `Action`/`NotAction` and `Resource`/`NotResource` with `*`
//! and `?`, and `Condition` with the operators of [`Op`] (each also with the
//! `IfExists` suffix) over the keys of [`Key`].
//!
//! Principals are named `arn:aws:iam::<org>:user/<login>`,
//! `arn:aws:iam::<org>:group/<name>`, `arn:aws:iam::<org>:key/<akid>` (and
//! `arn:aws:iam::<account>:root`); the host lists the names of a caller in
//! `Principal::policy_ids`.
//!
//! A statement that cannot match what its author meant is refused when the
//! policy is stored (400 MalformedPolicy), because a Deny that silently
//! matches nothing fails open: an action that is no S3 IAM action (and a
//! pattern that matches none), a principal with a wildcard or of another
//! shape, a resource outside the bucket the policy is set on, a JSON key
//! given twice, a Deny whose actions act only on objects while its resources
//! name only the bucket (or the reverse). The host binds every `user/` and
//! `group/` principal to the immutable id of that account or group when the
//! policy is stored (`Platform::bind_principals`) and refuses a principal it
//! does not know: a renamed group keeps its Deny, and a name created later
//! never inherits an Allow (audit S3-6-2 N9).
//!
//! Evaluation: an explicit Deny of any matching statement wins, otherwise an
//! Allow of a matching statement allows, otherwise the policy says nothing.

use std::net::IpAddr;
use std::sync::Arc;

use serde_json::Value;

/// Largest bucket policy (AWS: 20 KB).
pub const MAX_BUCKET_POLICY: usize = 20 * 1024;
/// Largest session policy of an STS session.
pub const MAX_SESSION_POLICY: usize = 8 * 1024;
/// Longest pattern or condition value: an object ARN is at most
/// `arn:aws:s3:::` + 63 + `/` + 1024 characters. Together with
/// [`MAX_WILDCARDS`] it bounds the cost of matching (plan RS8).
const MAX_PATTERN: usize = 1200;
const MAX_WILDCARDS: usize = 16;

/// The IAM actions of Amazon S3 (AWS service authorization reference) that a
/// policy may name. A pattern must match at least one of them.
const S3_ACTIONS: &[&str] = &[
    "AbortMultipartUpload",
    "BypassGovernanceRetention",
    "CreateAccessPoint",
    "CreateBucket",
    "CreateJob",
    "CreateSession",
    "DeleteAccessPoint",
    "DeleteAccessPointPolicy",
    "DeleteBucket",
    "DeleteBucketOwnershipControls",
    "DeleteBucketPolicy",
    "DeleteBucketWebsite",
    "DeleteJobTagging",
    "DeleteObject",
    "DeleteObjectTagging",
    "DeleteObjectVersion",
    "DeleteObjectVersionTagging",
    "DescribeJob",
    "GetAccelerateConfiguration",
    "GetAccessPoint",
    "GetAccessPointPolicy",
    "GetAccessPointPolicyStatus",
    "GetAccountPublicAccessBlock",
    "GetAnalyticsConfiguration",
    "GetBucketAcl",
    "GetBucketCORS",
    "GetBucketLocation",
    "GetBucketLogging",
    "GetBucketNotification",
    "GetBucketObjectLockConfiguration",
    "GetBucketOwnershipControls",
    "GetBucketPolicy",
    "GetBucketPolicyStatus",
    "GetBucketPublicAccessBlock",
    "GetBucketRequestPayment",
    "GetBucketTagging",
    "GetBucketVersioning",
    "GetBucketWebsite",
    "GetEncryptionConfiguration",
    "GetIntelligentTieringConfiguration",
    "GetInventoryConfiguration",
    "GetJobTagging",
    "GetLifecycleConfiguration",
    "GetMetricsConfiguration",
    "GetObject",
    "GetObjectAcl",
    "GetObjectAttributes",
    "GetObjectLegalHold",
    "GetObjectRetention",
    "GetObjectTagging",
    "GetObjectTorrent",
    "GetObjectVersion",
    "GetObjectVersionAcl",
    "GetObjectVersionAttributes",
    "GetObjectVersionForReplication",
    "GetObjectVersionTagging",
    "GetObjectVersionTorrent",
    "GetReplicationConfiguration",
    "InitiateReplication",
    "ListAccessPoints",
    "ListAllMyBuckets",
    "ListBucket",
    "ListBucketMultipartUploads",
    "ListBucketVersions",
    "ListJobs",
    "ListMultipartUploadParts",
    "ListTagsForResource",
    "ObjectOwnerOverrideToBucketOwner",
    "PutAccelerateConfiguration",
    "PutAccessPointPolicy",
    "PutAccessPointPublicAccessBlock",
    "PutAccountPublicAccessBlock",
    "PutAnalyticsConfiguration",
    "PutBucketAcl",
    "PutBucketCORS",
    "PutBucketLogging",
    "PutBucketNotification",
    "PutBucketObjectLockConfiguration",
    "PutBucketOwnershipControls",
    "PutBucketPolicy",
    "PutBucketPublicAccessBlock",
    "PutBucketRequestPayment",
    "PutBucketTagging",
    "PutBucketVersioning",
    "PutBucketWebsite",
    "PutEncryptionConfiguration",
    "PutIntelligentTieringConfiguration",
    "PutInventoryConfiguration",
    "PutJobTagging",
    "PutLifecycleConfiguration",
    "PutMetricsConfiguration",
    "PutObject",
    "PutObjectAcl",
    "PutObjectLegalHold",
    "PutObjectRetention",
    "PutObjectTagging",
    "PutObjectVersionAcl",
    "PutObjectVersionTagging",
    "PutReplicationConfiguration",
    "ReplicateDelete",
    "ReplicateObject",
    "ReplicateTags",
    "RestoreObject",
    "TagResource",
    "UntagResource",
    "UpdateJobPriority",
    "UpdateJobStatus",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Principals {
    Any,
    Arns(Vec<String>),
}

/// `Action` or `NotAction` (patterns lower-cased: actions are not case
/// sensitive), `Resource` or `NotResource`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Patterns {
    negated: bool,
    list: Vec<String>,
}

impl Patterns {
    fn matches(&self, value: &str, fold_case: bool) -> bool {
        let v = if fold_case {
            value.to_ascii_lowercase()
        } else {
            value.to_string()
        };
        let hit = self.list.iter().any(|p| glob(p, &v));
        hit != self.negated
    }
}

/// Condition operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    StringEquals,
    StringNotEquals,
    StringEqualsIgnoreCase,
    StringNotEqualsIgnoreCase,
    StringLike,
    StringNotLike,
    NumericEquals,
    NumericNotEquals,
    NumericLessThan,
    NumericLessThanEquals,
    NumericGreaterThan,
    NumericGreaterThanEquals,
    DateEquals,
    DateNotEquals,
    DateLessThan,
    DateLessThanEquals,
    DateGreaterThan,
    DateGreaterThanEquals,
    Bool,
    IpAddress,
    NotIpAddress,
    Null,
}

impl Op {
    fn parse(s: &str) -> Option<Self> {
        use Op::*;
        Some(match s {
            "StringEquals" => StringEquals,
            "StringNotEquals" => StringNotEquals,
            "StringEqualsIgnoreCase" => StringEqualsIgnoreCase,
            "StringNotEqualsIgnoreCase" => StringNotEqualsIgnoreCase,
            "StringLike" => StringLike,
            "StringNotLike" => StringNotLike,
            "NumericEquals" => NumericEquals,
            "NumericNotEquals" => NumericNotEquals,
            "NumericLessThan" => NumericLessThan,
            "NumericLessThanEquals" => NumericLessThanEquals,
            "NumericGreaterThan" => NumericGreaterThan,
            "NumericGreaterThanEquals" => NumericGreaterThanEquals,
            "DateEquals" => DateEquals,
            "DateNotEquals" => DateNotEquals,
            "DateLessThan" => DateLessThan,
            "DateLessThanEquals" => DateLessThanEquals,
            "DateGreaterThan" => DateGreaterThan,
            "DateGreaterThanEquals" => DateGreaterThanEquals,
            "Bool" => Bool,
            "IpAddress" => IpAddress,
            "NotIpAddress" => NotIpAddress,
            "Null" => Null,
            _ => return None,
        })
    }

    /// A negated operator holds when no value matches, also for a missing key.
    fn negated(self) -> bool {
        matches!(
            self,
            Op::StringNotEquals
                | Op::StringNotEqualsIgnoreCase
                | Op::StringNotLike
                | Op::NumericNotEquals
                | Op::DateNotEquals
                | Op::NotIpAddress
        )
    }
}

/// Condition keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    SourceIp,
    SecureTransport,
    CurrentTime,
    EpochTime,
    /// `s3:prefix`, `s3:delimiter`, `s3:max-keys` of a listing.
    Prefix,
    Delimiter,
    MaxKeys,
    /// `s3:versionid` (the `versionId` of the request).
    VersionId,
    /// `s3:x-amz-...`: that request header (lower-case name).
    Header(&'static str),
    /// `s3:ExistingObjectTag/<key>`: a tag of the object the request acts on.
    ExistingObjectTag(String),
    /// `s3:RequestObjectTag/<key>`: a tag the request sets (`x-amz-tagging`).
    RequestObjectTag(String),
}

const HEADER_KEYS: &[&str] = &[
    "x-amz-server-side-encryption",
    "x-amz-server-side-encryption-customer-algorithm",
    "x-amz-copy-source",
    "x-amz-metadata-directive",
    "x-amz-acl",
];

impl Key {
    fn parse(s: &str) -> Option<Self> {
        let lower = s.to_ascii_lowercase();
        if lower.starts_with("s3:existingobjecttag/") {
            let k = &s["s3:ExistingObjectTag/".len()..];
            return (!k.is_empty()).then(|| Key::ExistingObjectTag(k.to_string()));
        }
        if lower.starts_with("s3:requestobjecttag/") {
            let k = &s["s3:RequestObjectTag/".len()..];
            return (!k.is_empty()).then(|| Key::RequestObjectTag(k.to_string()));
        }
        Some(match lower.as_str() {
            "aws:sourceip" => Key::SourceIp,
            "aws:securetransport" => Key::SecureTransport,
            "aws:currenttime" => Key::CurrentTime,
            "aws:epochtime" => Key::EpochTime,
            "s3:prefix" => Key::Prefix,
            "s3:delimiter" => Key::Delimiter,
            "s3:max-keys" => Key::MaxKeys,
            "s3:versionid" => Key::VersionId,
            other => {
                let h = other.strip_prefix("s3:")?;
                Key::Header(HEADER_KEYS.iter().find(|k| **k == h)?)
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Condition {
    op: Op,
    if_exists: bool,
    key: Key,
    values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Statement {
    effect: Effect,
    /// `None` in a session policy (it has no principal).
    principals: Option<Principals>,
    actions: Patterns,
    resources: Patterns,
    conditions: Vec<Condition>,
}

/// A parsed, validated policy.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    statements: Vec<Statement>,
    /// Principal ARN as written -> the id the caller's
    /// `Principal::policy_ids` carry for it (see [`Policy::bind`]).
    bindings: std::collections::BTreeMap<String, String>,
}

/// A principal ARN that names a mutable name (a login or a group) and so
/// must be bound to an id before the policy is used.
pub fn needs_binding(arn: &str) -> bool {
    arn.strip_prefix("arn:aws:iam::")
        .and_then(|r| r.split_once(':'))
        .is_some_and(|(_, who)| who.starts_with("user/") || who.starts_with("group/"))
}

/// What kind of policy a document is checked as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind<'a> {
    /// A bucket policy set on this bucket: every statement names a principal
    /// and every resource can match the bucket or its objects.
    Bucket(&'a str),
    /// A bucket policy read back from the bucket's database: it was checked
    /// against its bucket when it was stored.
    StoredBucket,
    /// The session policy of an STS session: no principals.
    Session,
}

impl Kind<'_> {
    fn is_bucket(self) -> bool {
        !matches!(self, Kind::Session)
    }
}

/// Request facts the conditions read.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub source_ip: Option<IpAddr>,
    pub secure_transport: Option<bool>,
    pub now_ms: i64,
    pub prefix: Option<String>,
    pub delimiter: Option<String>,
    pub max_keys: Option<String>,
    pub version_id: Option<String>,
    /// Request headers named by `Key::Header` (lower-case names).
    pub headers: Vec<(String, String)>,
    /// Tags of the object acted on, when the policy asks for them.
    pub existing_tags: Option<Vec<(String, String)>>,
    pub request_tags: Option<Vec<(String, String)>>,
}

impl Facts {
    fn get(&self, key: &Key) -> Option<Vec<String>> {
        match key {
            Key::SourceIp => self.source_ip.map(|ip| vec![ip.to_string()]),
            Key::SecureTransport => self.secure_transport.map(|b| vec![b.to_string()]),
            Key::CurrentTime => Some(vec![format_time(self.now_ms)]),
            Key::EpochTime => Some(vec![(self.now_ms / 1000).to_string()]),
            Key::Prefix => self.prefix.clone().map(|v| vec![v]),
            Key::Delimiter => self.delimiter.clone().map(|v| vec![v]),
            Key::MaxKeys => self.max_keys.clone().map(|v| vec![v]),
            Key::VersionId => self.version_id.clone().map(|v| vec![v]),
            Key::Header(h) => {
                let v: Vec<String> = self
                    .headers
                    .iter()
                    .filter(|(n, _)| n == h)
                    .map(|(_, v)| v.clone())
                    .collect();
                (!v.is_empty()).then_some(v)
            }
            Key::ExistingObjectTag(k) => tag_value(self.existing_tags.as_deref(), k),
            Key::RequestObjectTag(k) => tag_value(self.request_tags.as_deref(), k),
        }
    }
}

fn tag_value(tags: Option<&[(String, String)]>, k: &str) -> Option<Vec<String>> {
    tags?
        .iter()
        .find(|(t, _)| t == k)
        .map(|(_, v)| vec![v.clone()])
}

/// One authorization question to a policy.
pub struct Request<'a> {
    /// The caller's names (`Principal::policy_ids`); empty for anonymous.
    pub principal_ids: &'a [String],
    pub anonymous: bool,
    /// IAM action, e.g. `s3:GetObject`.
    pub action: &'a str,
    /// `arn:aws:s3:::bucket` or `arn:aws:s3:::bucket/key`.
    pub resource: &'a str,
    pub facts: &'a Facts,
    /// RestrictPublicBuckets: Allow statements open to everyone grant
    /// nothing (their Deny still counts).
    pub ignore_public_allow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// A matching statement denies: nothing else counts.
    Deny,
    Allow,
    /// No statement matches.
    NotApplicable,
}

/// A stored policy: the document exactly as given (GetBucketPolicy returns
/// it byte for byte) and its parsed form.
#[derive(Debug, Clone)]
pub struct StoredPolicy {
    pub text: String,
    pub parsed: Arc<Policy>,
}

impl PartialEq for StoredPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for StoredPolicy {}

impl StoredPolicy {
    pub fn parse(text: &str, kind: Kind<'_>) -> Result<Self, String> {
        Ok(Self {
            text: text.to_string(),
            parsed: Arc::new(Policy::parse(text, kind)?),
        })
    }

    /// A parsed policy with the ids its principals were bound to.
    pub fn bound(
        text: &str,
        kind: Kind<'_>,
        bindings: std::collections::BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Ok(Self {
            text: text.to_string(),
            parsed: Arc::new(Policy::parse(text, kind)?.bind(bindings)?),
        })
    }
}

/// Walks a JSON document and fails on an object that repeats a key.
struct NoDuplicateKeys;

impl<'de> serde::Deserialize<'de> for NoDuplicateKeys {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(NoDuplicateKeysVisitor)
    }
}

struct NoDuplicateKeysVisitor;

impl<'de> serde::de::Visitor<'de> for NoDuplicateKeysVisitor {
    type Value = NoDuplicateKeys;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Ok(NoDuplicateKeys)
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Ok(NoDuplicateKeys)
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Ok(NoDuplicateKeys)
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Ok(NoDuplicateKeys)
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Ok(NoDuplicateKeys)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(NoDuplicateKeys)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<NoDuplicateKeys>()?.is_some() {}
        Ok(NoDuplicateKeys)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut seen = std::collections::HashSet::new();
        while let Some(k) = map.next_key::<String>()? {
            if !seen.insert(k.clone()) {
                return Err(serde::de::Error::custom(format!(
                    "the key {k:?} is given twice"
                )));
            }
            map.next_value::<NoDuplicateKeys>()?;
        }
        Ok(NoDuplicateKeys)
    }
}

fn strings(v: &Value, what: &str) -> Result<Vec<String>, String> {
    let one = |v: &Value| -> Result<String, String> {
        match v {
            Value::String(s) => Ok(s.clone()),
            Value::Bool(b) => Ok(b.to_string()),
            Value::Number(n) => Ok(n.to_string()),
            _ => Err(format!("{what} must be a string or a list of strings")),
        }
    };
    match v {
        Value::Array(a) if !a.is_empty() => a.iter().map(one).collect(),
        Value::Array(_) => Err(format!("{what} must not be empty")),
        other => Ok(vec![one(other)?]),
    }
}

/// A pattern a statement may hold: bounded in length and wildcards.
fn check_pattern(what: &str, p: &str) -> Result<(), String> {
    if p.is_empty() || p.len() > MAX_PATTERN {
        return Err(format!(
            "{what} {p:?} is empty or longer than {MAX_PATTERN} characters"
        ));
    }
    if p.matches('*').count() > MAX_WILDCARDS {
        return Err(format!(
            "{what} {p:?} has more than {MAX_WILDCARDS} wildcards"
        ));
    }
    Ok(())
}

/// `*`, `s3:*` or a pattern matching at least one S3 IAM action
/// (`s3:DeleteObjects` is no IAM action: DeleteObjects needs `s3:DeleteObject`).
fn check_action(a: &str) -> Result<(), String> {
    check_pattern("action", a)?;
    if a == "*" {
        return Ok(());
    }
    let lower = a.to_ascii_lowercase();
    let known = lower.strip_prefix("s3:").is_some_and(|name| {
        S3_ACTIONS
            .iter()
            .any(|known| glob(name, &known.to_ascii_lowercase()))
    });
    if known {
        Ok(())
    } else {
        Err(format!("{a:?} is not an S3 action"))
    }
}

/// `*`, or `arn:aws:s3:::<bucket>[/<key>]`. In a bucket policy the bucket
/// part must be able to match the bucket the policy is set on: a resource of
/// another bucket (a typo, a copied policy) would make the statement match
/// nothing.
fn check_resource(r: &str, kind: Kind<'_>) -> Result<(), String> {
    check_pattern("resource", r)?;
    if r == "*" {
        return Ok(());
    }
    let rest = r
        .strip_prefix("arn:aws:s3:::")
        .filter(|rest| !rest.is_empty())
        .ok_or_else(|| format!("resource {r:?} is not an S3 ARN (arn:aws:s3:::bucket/key)"))?;
    if let Kind::Bucket(bucket) = kind {
        let bucket_part = rest.split('/').next().unwrap_or(rest);
        if !glob(bucket_part, bucket) {
            return Err(format!(
                "resource {r:?} does not name the bucket {bucket:?} or its objects"
            ));
        }
    }
    Ok(())
}

/// `arn:aws:iam::<account>:root` or `arn:aws:iam::<account>:(user|group|key)/<name>`,
/// without wildcards (principals are compared as written, never as patterns).
fn check_principal_arn(p: &str) -> Result<(), String> {
    let bad = || {
        format!(
            "invalid principal {p:?} (arn:aws:iam::<org>:user/<login>, :group/<name>, \
             :key/<access key> or :root, without wildcards)"
        )
    };
    if p.len() > 2048 || p.contains(['*', '?']) {
        return Err(bad());
    }
    let rest = p.strip_prefix("arn:aws:iam::").ok_or_else(bad)?;
    let (account, resource) = rest.split_once(':').ok_or_else(bad)?;
    if !account
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(bad());
    }
    if resource == "root" {
        return Ok(());
    }
    let (kind, name) = resource.split_once('/').ok_or_else(bad)?;
    if matches!(kind, "user" | "group" | "key") && !name.is_empty() && !name.contains(':') {
        Ok(())
    } else {
        Err(bad())
    }
}

fn parse_principal(v: &Value) -> Result<Principals, String> {
    match v {
        Value::String(s) if s == "*" => Ok(Principals::Any),
        Value::Object(m) => {
            let mut arns = Vec::new();
            for (k, v) in m {
                if k != "AWS" {
                    return Err(format!("unsupported principal type {k:?} (only AWS)"));
                }
                for p in strings(v, "Principal.AWS")? {
                    if p == "*" {
                        return Ok(Principals::Any);
                    }
                    check_principal_arn(&p)?;
                    arns.push(p);
                }
            }
            if arns.is_empty() {
                return Err("Principal names no one".into());
            }
            Ok(Principals::Arns(arns))
        }
        _ => Err("Principal must be \"*\" or {\"AWS\": ...}".into()),
    }
}

fn check_value(op: Op, v: &str) -> Result<(), String> {
    let bad = || Err(format!("value {v:?} does not fit the operator {op:?}"));
    match op {
        Op::NumericEquals
        | Op::NumericNotEquals
        | Op::NumericLessThan
        | Op::NumericLessThanEquals
        | Op::NumericGreaterThan
        | Op::NumericGreaterThanEquals => v.parse::<f64>().map(|_| ()).or_else(|_| bad()),
        Op::DateEquals
        | Op::DateNotEquals
        | Op::DateLessThan
        | Op::DateLessThanEquals
        | Op::DateGreaterThan
        | Op::DateGreaterThanEquals => parse_time(v).map(|_| ()).ok_or(()).or_else(|_| bad()),
        Op::Bool | Op::Null => match v.to_ascii_lowercase().as_str() {
            "true" | "false" => Ok(()),
            _ => bad(),
        },
        Op::IpAddress | Op::NotIpAddress => parse_cidr(v).map(|_| ()).ok_or(()).or_else(|_| bad()),
        _ => Ok(()),
    }
}

fn parse_conditions(v: &Value) -> Result<Vec<Condition>, String> {
    let Value::Object(ops) = v else {
        return Err("Condition must be an object".into());
    };
    let mut out = Vec::new();
    for (name, block) in ops {
        let (base, if_exists) = match name.strip_suffix("IfExists") {
            Some(b) => (b, true),
            None => (name.as_str(), false),
        };
        let op =
            Op::parse(base).ok_or_else(|| format!("unsupported condition operator {name:?}"))?;
        if if_exists && op == Op::Null {
            return Err("NullIfExists is not a valid operator".into());
        }
        let Value::Object(keys) = block else {
            return Err(format!("condition {name:?} must be an object"));
        };
        if keys.is_empty() {
            return Err(format!("condition {name:?} has no keys"));
        }
        for (k, vals) in keys {
            let key = Key::parse(k).ok_or_else(|| format!("unsupported condition key {k:?}"))?;
            let values = strings(vals, k)?;
            for v in &values {
                check_pattern("condition value", v)?;
                check_value(op, v)?;
            }
            out.push(Condition {
                op,
                if_exists,
                key,
                values,
            });
        }
    }
    Ok(out)
}

/// The IAM actions that act on an object (resource `arn:aws:s3:::b/key`);
/// the other actions of [`S3_ACTIONS`] act on a bucket or the account.
const OBJECT_ACTIONS: &[&str] = &[
    "AbortMultipartUpload",
    "BypassGovernanceRetention",
    "DeleteObject",
    "DeleteObjectTagging",
    "DeleteObjectVersion",
    "DeleteObjectVersionTagging",
    "GetObject",
    "GetObjectAcl",
    "GetObjectAttributes",
    "GetObjectLegalHold",
    "GetObjectRetention",
    "GetObjectTagging",
    "GetObjectTorrent",
    "GetObjectVersion",
    "GetObjectVersionAcl",
    "GetObjectVersionAttributes",
    "GetObjectVersionForReplication",
    "GetObjectVersionTagging",
    "GetObjectVersionTorrent",
    "InitiateReplication",
    "ListMultipartUploadParts",
    "ObjectOwnerOverrideToBucketOwner",
    "PutObject",
    "PutObjectAcl",
    "PutObjectLegalHold",
    "PutObjectRetention",
    "PutObjectTagging",
    "PutObjectVersionAcl",
    "PutObjectVersionTagging",
    "ReplicateDelete",
    "ReplicateObject",
    "ReplicateTags",
    "RestoreObject",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Object,
    Bucket,
    Both,
}

/// What the actions a pattern matches act on.
fn action_reach(pattern: &str) -> Reach {
    let p = pattern.to_ascii_lowercase();
    let (mut object, mut bucket) = (false, false);
    for a in S3_ACTIONS {
        if glob(&p, &format!("s3:{}", a.to_ascii_lowercase())) {
            if OBJECT_ACTIONS.contains(a) {
                object = true;
            } else {
                bucket = true;
            }
        }
    }
    match (object, bucket) {
        (true, false) => Reach::Object,
        (false, true) => Reach::Bucket,
        _ => Reach::Both,
    }
}

/// What a resource pattern can name: `.../key` only objects, a bucket name
/// without wildcards only the bucket.
fn resource_reach(r: &str) -> Reach {
    match r.strip_prefix("arn:aws:s3:::") {
        Some(rest) if rest.contains('/') => Reach::Object,
        Some(rest) if !rest.contains(['*', '?']) => Reach::Bucket,
        _ => Reach::Both,
    }
}

/// A Deny whose actions all act on objects while its resources all name the
/// bucket itself (or the reverse) matches no request: it would fail open
/// silently, so the policy is refused (audit S3-6-2 N15). `NotAction` and
/// `NotResource` reach everything else and are not judged here.
fn check_deny_reach(st: &Statement) -> Result<(), String> {
    if st.actions.negated || st.resources.negated {
        return Ok(());
    }
    let one = |it: &mut dyn Iterator<Item = Reach>| {
        let mut all = it.collect::<Vec<_>>();
        all.dedup();
        match all.as_slice() {
            [r] => *r,
            _ => Reach::Both,
        }
    };
    let actions = one(&mut st.actions.list.iter().map(|a| action_reach(a)));
    let resources = one(&mut st.resources.list.iter().map(|r| resource_reach(r)));
    match (actions, resources) {
        (Reach::Object, Reach::Bucket) => Err(
            "a Deny of object actions on the bucket itself matches nothing (use arn:aws:s3:::bucket/*)"
                .into(),
        ),
        (Reach::Bucket, Reach::Object) => Err(
            "a Deny of bucket actions on objects matches nothing (use arn:aws:s3:::bucket)".into(),
        ),
        _ => Ok(()),
    }
}

fn parse_statement(v: &Value, kind: Kind<'_>) -> Result<Statement, String> {
    let Value::Object(m) = v else {
        return Err("each statement must be an object".into());
    };
    for k in m.keys() {
        if !matches!(
            k.as_str(),
            "Sid"
                | "Effect"
                | "Principal"
                | "Action"
                | "NotAction"
                | "Resource"
                | "NotResource"
                | "Condition"
        ) {
            return Err(format!("unsupported statement element {k:?}"));
        }
    }
    if let Some(sid) = m.get("Sid") {
        if !sid.is_string() {
            return Err("Sid must be a string".into());
        }
    }
    let effect = match m.get("Effect").and_then(Value::as_str) {
        Some("Allow") => Effect::Allow,
        Some("Deny") => Effect::Deny,
        _ => return Err("Effect must be Allow or Deny".into()),
    };
    let principals = match (kind.is_bucket(), m.get("Principal")) {
        (true, Some(p)) => Some(parse_principal(p)?),
        (true, None) => return Err("a bucket policy statement needs a Principal".into()),
        (false, None) => None,
        (false, Some(_)) => return Err("a session policy has no Principal".into()),
    };
    let actions = match (m.get("Action"), m.get("NotAction")) {
        (Some(a), None) => (false, a),
        (None, Some(a)) => (true, a),
        _ => return Err("a statement needs exactly one of Action and NotAction".into()),
    };
    let list = strings(actions.1, "Action")?;
    for a in &list {
        check_action(a)?;
    }
    let actions = Patterns {
        negated: actions.0,
        list: list.iter().map(|a| a.to_ascii_lowercase()).collect(),
    };
    let resources = match (m.get("Resource"), m.get("NotResource")) {
        (Some(r), None) => (false, r),
        (None, Some(r)) => (true, r),
        _ => return Err("a statement needs exactly one of Resource and NotResource".into()),
    };
    let list = strings(resources.1, "Resource")?;
    for r in &list {
        check_resource(r, kind)?;
    }
    let resources = Patterns {
        negated: resources.0,
        list,
    };
    let conditions = match m.get("Condition") {
        Some(c) => parse_conditions(c)?,
        None => Vec::new(),
    };
    Ok(Statement {
        effect,
        principals,
        actions,
        resources,
        conditions,
    })
}

impl Policy {
    /// Parses and validates a document; the error says what is wrong.
    pub fn parse(text: &str, kind: Kind<'_>) -> Result<Self, String> {
        let max = if kind.is_bucket() {
            MAX_BUCKET_POLICY
        } else {
            MAX_SESSION_POLICY
        };
        if text.len() > max {
            return Err(format!("the policy is larger than {max} bytes"));
        }
        // serde_json keeps the last of two equal keys, so `{"Effect":"Deny",
        // ..., "Effect":"Allow"}` would read as Allow while GetBucketPolicy
        // shows the Deny first.
        serde_json::from_str::<NoDuplicateKeys>(text)
            .map_err(|e| format!("the policy is not valid JSON: {e}"))?;
        let v: Value =
            serde_json::from_str(text).map_err(|e| format!("the policy is not valid JSON: {e}"))?;
        let Value::Object(m) = &v else {
            return Err("the policy must be a JSON object".into());
        };
        for k in m.keys() {
            if !matches!(k.as_str(), "Version" | "Id" | "Statement") {
                return Err(format!("unsupported policy element {k:?}"));
            }
        }
        match m.get("Version").map(|v| v.as_str()) {
            None | Some(Some("2012-10-17")) | Some(Some("2008-10-17")) => {}
            _ => return Err("Version must be 2012-10-17 or 2008-10-17".into()),
        }
        let statements = match m.get("Statement") {
            Some(Value::Array(a)) if !a.is_empty() => a
                .iter()
                .map(|s| parse_statement(s, kind))
                .collect::<Result<Vec<_>, _>>()?,
            Some(s @ Value::Object(_)) => vec![parse_statement(s, kind)?],
            _ => return Err("the policy needs at least one Statement".into()),
        };
        for st in statements.iter().filter(|st| st.effect == Effect::Deny) {
            check_deny_reach(st)?;
        }
        Ok(Self {
            statements,
            bindings: Default::default(),
        })
    }

    /// Attaches the ids the host bound the principals to. Every `user/` and
    /// `group/` principal needs one: an unbound name would be compared as
    /// text and a Deny naming it would miss the caller.
    pub fn bind(
        mut self,
        bindings: std::collections::BTreeMap<String, String>,
    ) -> Result<Self, String> {
        for (arn, _) in self.named_principals() {
            if needs_binding(arn) && !bindings.contains_key(arn) {
                return Err(format!("the principal {arn:?} is not bound to an id"));
            }
        }
        self.bindings = bindings;
        Ok(self)
    }

    pub fn bindings(&self) -> &std::collections::BTreeMap<String, String> {
        &self.bindings
    }

    /// An Allow open to everyone (`Principal: "*"`): refused while public
    /// access is blocked (plan §7.4).
    pub fn is_public(&self) -> bool {
        self.statements
            .iter()
            .any(|s| s.effect == Effect::Allow && s.principals == Some(Principals::Any))
    }

    /// Every principal ARN the statements name, with whether a Deny names
    /// it (the host refuses any principal of a Deny it does not know, and a
    /// `user/` or `group/` name of either effect).
    pub fn named_principals(&self) -> Vec<(&str, bool)> {
        let mut out: Vec<(&str, bool)> = Vec::new();
        for st in &self.statements {
            let Some(Principals::Arns(a)) = &st.principals else {
                continue;
            };
            for arn in a {
                let deny = st.effect == Effect::Deny;
                match out.iter_mut().find(|(x, _)| *x == arn.as_str()) {
                    Some(e) => e.1 |= deny,
                    None => out.push((arn.as_str(), deny)),
                }
            }
        }
        out
    }

    /// The keys of `bucket` the statements tell apart: the patterns of their
    /// resources and of their `s3:prefix` conditions. Where none of them
    /// matches, the policy treats every key alike.
    pub fn key_patterns(&self, bucket: &str) -> std::collections::BTreeSet<String> {
        let below = format!("arn:aws:s3:::{bucket}/");
        let mut out = std::collections::BTreeSet::new();
        for s in &self.statements {
            for r in &s.resources.list {
                out.extend(r.strip_prefix(&below).map(str::to_string));
            }
            for c in s.conditions.iter().filter(|c| c.key == Key::Prefix) {
                out.extend(c.values.iter().cloned());
            }
        }
        out.retain(|p| !p.is_empty() && p != "*");
        out
    }

    /// Some condition reads the tags of the object acted on.
    pub fn needs_existing_tags(&self) -> bool {
        self.statements.iter().any(|s| {
            s.conditions
                .iter()
                .any(|c| matches!(c.key, Key::ExistingObjectTag(_)))
        })
    }

    pub fn evaluate(&self, req: &Request<'_>) -> Decision {
        let mut allowed = false;
        for s in &self.statements {
            if !statement_matches(s, &self.bindings, req) {
                continue;
            }
            match s.effect {
                Effect::Deny => return Decision::Deny,
                Effect::Allow => allowed = true,
            }
        }
        if allowed {
            Decision::Allow
        } else {
            Decision::NotApplicable
        }
    }
}

fn statement_matches(
    s: &Statement,
    bindings: &std::collections::BTreeMap<String, String>,
    req: &Request<'_>,
) -> bool {
    if req.ignore_public_allow && s.effect == Effect::Allow && s.principals == Some(Principals::Any)
    {
        return false;
    }
    let principal_ok = match &s.principals {
        None => true,
        Some(Principals::Any) => true,
        Some(Principals::Arns(arns)) => {
            !req.anonymous
                && arns.iter().any(|a| {
                    let want = bindings.get(a).unwrap_or(a);
                    req.principal_ids.iter().any(|p| p == want)
                })
        }
    };
    principal_ok
        && s.actions.matches(req.action, true)
        && s.resources.matches(req.resource, false)
        && s.conditions.iter().all(|c| condition_holds(c, req.facts))
}

fn condition_holds(c: &Condition, facts: &Facts) -> bool {
    let got = facts.get(&c.key);
    if c.op == Op::Null {
        let want_absent = c
            .values
            .first()
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        return got.is_none() == want_absent;
    }
    let Some(got) = got else {
        return c.if_exists || c.op.negated();
    };
    let any = got
        .iter()
        .any(|g| c.values.iter().any(|v| value_matches(c.op, g, v)));
    if c.op.negated() {
        !any
    } else {
        any
    }
}

/// Does request value `g` match policy value `v` under `op` (for a negated
/// operator: under its positive form)?
fn value_matches(op: Op, g: &str, v: &str) -> bool {
    use Op::*;
    match op {
        StringEquals | StringNotEquals => g == v,
        StringEqualsIgnoreCase | StringNotEqualsIgnoreCase => g.eq_ignore_ascii_case(v),
        StringLike | StringNotLike => glob(v, g),
        NumericEquals
        | NumericNotEquals
        | NumericLessThan
        | NumericLessThanEquals
        | NumericGreaterThan
        | NumericGreaterThanEquals => {
            let (Ok(a), Ok(b)) = (g.parse::<f64>(), v.parse::<f64>()) else {
                return false;
            };
            match op {
                NumericEquals | NumericNotEquals => a == b,
                NumericLessThan => a < b,
                NumericLessThanEquals => a <= b,
                NumericGreaterThan => a > b,
                _ => a >= b,
            }
        }
        DateEquals
        | DateNotEquals
        | DateLessThan
        | DateLessThanEquals
        | DateGreaterThan
        | DateGreaterThanEquals => {
            let (Some(a), Some(b)) = (parse_time(g), parse_time(v)) else {
                return false;
            };
            match op {
                DateEquals | DateNotEquals => a == b,
                DateLessThan => a < b,
                DateLessThanEquals => a <= b,
                DateGreaterThan => a > b,
                _ => a >= b,
            }
        }
        Bool => g.eq_ignore_ascii_case(v),
        IpAddress | NotIpAddress => match (g.parse::<IpAddr>(), parse_cidr(v)) {
            (Ok(ip), Some(net)) => net.contains(ip),
            _ => false,
        },
        Null => false,
    }
}

/// `*` (any run) and `?` (one character) wildcards.
pub fn glob(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let v: Vec<char> = value.chars().collect();
    let (mut pi, mut vi) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, vi));
            pi += 1;
        } else if let Some((sp, sv)) = star {
            pi = sp + 1;
            vi = sv + 1;
            star = Some((sp, sv + 1));
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Milliseconds since the epoch of an ISO 8601 / RFC 3339 time or of epoch
/// seconds.
fn parse_time(s: &str) -> Option<i64> {
    if let Ok(secs) = s.parse::<i64>() {
        return secs.checked_mul(1000);
    }
    if let Ok(t) = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339) {
        return Some((t.unix_timestamp_nanos() / 1_000_000) as i64);
    }
    // A date alone, as IAM accepts it.
    let mut parts = s.splitn(3, '-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let month = time::Month::try_from(m.parse::<u8>().ok()?).ok()?;
    let date = time::Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()?;
    Some(date.midnight().assume_utc().unix_timestamp() * 1000)
}

fn format_time(ms: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

/// An address or a network, as in `aws:SourceIp`.
#[derive(Debug, Clone, Copy)]
pub struct Cidr {
    net: IpAddr,
    bits: u8,
}

impl Cidr {
    pub fn contains(&self, ip: IpAddr) -> bool {
        // An IPv4 client seen on an IPv6 socket arrives mapped.
        let ip = match ip {
            IpAddr::V6(v6) if self.net.is_ipv4() => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            IpAddr::V4(v4) if self.net.is_ipv6() => IpAddr::V6(v4.to_ipv6_mapped()),
            other => other,
        };
        match (self.net, ip) {
            (IpAddr::V4(n), IpAddr::V4(i)) => {
                let mask = if self.bits == 0 {
                    0
                } else {
                    u32::MAX << (32 - self.bits)
                };
                u32::from(n) & mask == u32::from(i) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(i)) => {
                let mask = if self.bits == 0 {
                    0
                } else {
                    u128::MAX << (128 - self.bits)
                };
                u128::from(n) & mask == u128::from(i) & mask
            }
            _ => false,
        }
    }
}

pub fn parse_cidr(s: &str) -> Option<Cidr> {
    let (addr, bits) = match s.split_once('/') {
        Some((a, b)) => (a, Some(b.parse::<u8>().ok()?)),
        None => (s, None),
    };
    let net: IpAddr = addr.parse().ok()?;
    let max = if net.is_ipv4() { 32 } else { 128 };
    let bits = bits.unwrap_or(max);
    (bits <= max).then_some(Cidr { net, bits })
}

/// The IAM action of an S3 operation (s3s name) and whether it acts on an
/// object. `version`: the request names a version (`versionId`).
pub fn iam_action(op: &str, version: bool) -> String {
    let a = match op {
        "GetObject" | "HeadObject" if version => "s3:GetObjectVersion",
        "GetObject" | "HeadObject" => "s3:GetObject",
        "GetObjectAttributes" if version => "s3:GetObjectVersionAttributes",
        "GetObjectAttributes" => "s3:GetObjectAttributes",
        "PutObject"
        | "CreateMultipartUpload"
        | "UploadPart"
        | "CompleteMultipartUpload"
        | "CopyObject"
        | "UploadPartCopy"
        | "PostObject" => "s3:PutObject",
        "AbortMultipartUpload" => "s3:AbortMultipartUpload",
        "ListParts" => "s3:ListMultipartUploadParts",
        "ListMultipartUploads" => "s3:ListBucketMultipartUploads",
        "ListObjects" | "ListObjectsV2" | "HeadBucket" => "s3:ListBucket",
        "ListObjectVersions" => "s3:ListBucketVersions",
        "ListBuckets" => "s3:ListAllMyBuckets",
        "DeleteObject" if version => "s3:DeleteObjectVersion",
        "DeleteObject" | "DeleteObjects" => "s3:DeleteObject",
        "GetObjectTagging" if version => "s3:GetObjectVersionTagging",
        "GetObjectTagging" => "s3:GetObjectTagging",
        "PutObjectTagging" if version => "s3:PutObjectVersionTagging",
        "PutObjectTagging" => "s3:PutObjectTagging",
        "DeleteObjectTagging" if version => "s3:DeleteObjectVersionTagging",
        "DeleteObjectTagging" => "s3:DeleteObjectTagging",
        "GetObjectAcl" if version => "s3:GetObjectVersionAcl",
        "GetObjectAcl" => "s3:GetObjectAcl",
        "PutObjectAcl" if version => "s3:PutObjectVersionAcl",
        "PutObjectAcl" => "s3:PutObjectAcl",
        "GetBucketCors" => "s3:GetBucketCORS",
        "PutBucketCors" | "DeleteBucketCors" => "s3:PutBucketCORS",
        "GetBucketLifecycleConfiguration" => "s3:GetLifecycleConfiguration",
        "PutBucketLifecycleConfiguration" | "DeleteBucketLifecycle" => {
            "s3:PutLifecycleConfiguration"
        }
        "GetBucketEncryption" => "s3:GetEncryptionConfiguration",
        "PutBucketEncryption" | "DeleteBucketEncryption" => "s3:PutEncryptionConfiguration",
        "GetPublicAccessBlock" => "s3:GetBucketPublicAccessBlock",
        "PutPublicAccessBlock" | "DeletePublicAccessBlock" => "s3:PutBucketPublicAccessBlock",
        "GetObjectLockConfiguration" => "s3:GetBucketObjectLockConfiguration",
        "PutObjectLockConfiguration" => "s3:PutBucketObjectLockConfiguration",
        "DeleteBucketTagging" => "s3:PutBucketTagging",
        "DeleteBucketPolicy" => "s3:DeleteBucketPolicy",
        "GetBucketAccelerateConfiguration" => "s3:GetAccelerateConfiguration",
        "PutBucketAccelerateConfiguration" => "s3:PutAccelerateConfiguration",
        "GetBucketNotificationConfiguration" => "s3:GetBucketNotification",
        "PutBucketNotificationConfiguration" => "s3:PutBucketNotification",
        "GetBucketReplication" => "s3:GetReplicationConfiguration",
        "PutBucketReplication" | "DeleteBucketReplication" => "s3:PutReplicationConfiguration",
        // Removing a legal hold is its own operation in TentaFlow (owner
        // decision P11) but the same IAM action: a Deny of
        // s3:PutObjectLegalHold keeps covering it.
        "RemoveObjectLegalHold" => "s3:PutObjectLegalHold",
        other => return format!("s3:{other}"),
    };
    a.to_string()
}

/// The resource ARN of a request.
pub fn resource_arn(bucket: Option<&str>, key: Option<&str>) -> String {
    match (bucket, key) {
        (Some(b), Some(k)) => format!("arn:aws:s3:::{b}/{k}"),
        (Some(b), None) => format!("arn:aws:s3:::{b}"),
        _ => "arn:aws:s3:::*".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(text: &str) -> Policy {
        Policy::parse(text, Kind::Bucket("b")).unwrap()
    }

    fn ask(p: &Policy, who: &[&str], action: &str, resource: &str, facts: &Facts) -> Decision {
        let ids: Vec<String> = who.iter().map(|s| s.to_string()).collect();
        p.evaluate(&Request {
            principal_ids: &ids,
            anonymous: who.is_empty(),
            action,
            resource,
            facts,
            ignore_public_allow: false,
        })
    }

    /// Unknown elements, operators, keys and malformed values refuse the
    /// whole policy at save time (plan §7.4: never silently accepted).
    #[test]
    fn validation_refuses_what_it_does_not_understand() {
        let ok = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}]}"#;
        assert!(Policy::parse(ok, Kind::Bucket("b")).is_ok());
        for bad in [
            r#"{"Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*","Condition":{"StringFoo":{"s3:prefix":"a"}}}]}"#,
            r#"{"Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*","Condition":{"StringEquals":{"aws:Referer":"a"}}}]}"#,
            r#"{"Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*","Condition":{"IpAddress":{"aws:SourceIp":"not-an-ip"}}}]}"#,
            r#"{"Statement":[{"Effect":"Allow","Principal":"*","Action":"iam:CreateUser","Resource":"arn:aws:s3:::b/*"}]}"#,
            r#"{"Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:sqs:::q"}]}"#,
            r#"{"Statement":[{"Effect":"Maybe","Principal":"*","Action":"s3:GetObject","Resource":"*"}]}"#,
            r#"{"Statement":[{"Effect":"Allow","Action":"s3:GetObject","Resource":"*"}]}"#,
            r#"{"Statement":[{"Effect":"Allow","NotPrincipal":"*","Action":"s3:GetObject","Resource":"*"}]}"#,
            r#"{"Statement":[{"Effect":"Allow","Principal":{"Service":"x"},"Action":"s3:GetObject","Resource":"*"}]}"#,
            r#"{"Version":"2020-01-01","Statement":[{"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"*"}]}"#,
            r#"{"Statement":[]}"#,
            r#"not json"#,
        ] {
            assert!(Policy::parse(bad, Kind::Bucket("b")).is_err(), "{bad}");
        }
        // A session policy has no principal.
        assert!(Policy::parse(ok, Kind::Session).is_err());
    }

    /// Audit S3-6 W1, D7, D9: a statement whose action, principal or
    /// resource can match nothing the author meant fails open (a Deny that
    /// denies no one), so it refuses the whole policy.
    #[test]
    fn a_statement_that_would_match_nothing_refuses_the_policy() {
        let doc = |principal: &str, action: &str, resource: &str| {
            format!(
                r#"{{"Statement":[{{"Effect":"Deny","Principal":{principal},"Action":{action},"Resource":{resource}}}]}}"#
            )
        };
        let bucket = Kind::Bucket("wyniki");
        for (principal, action, resource) in [
            // No IAM action: DeleteObjects needs s3:DeleteObject.
            (
                r#""*""#,
                r#"["s3:DeleteObject","s3:DeleteObjects"]"#,
                r#""arn:aws:s3:::wyniki/*""#,
            ),
            (r#""*""#, r#""s3:GetObjects""#, r#""arn:aws:s3:::wyniki/*""#),
            (
                r#""*""#,
                r#""s3:Get*Objects""#,
                r#""arn:aws:s3:::wyniki/*""#,
            ),
            // Principals are names, never patterns.
            (
                r#"{"AWS":"arn:aws:iam::org-lab:user/*"}"#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:::wyniki/*""#,
            ),
            (
                r#"{"AWS":"arn:aws:iam::org-lab:role/x"}"#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:::wyniki/*""#,
            ),
            (
                r#"{"AWS":"123456789012"}"#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:::wyniki/*""#,
            ),
            // Another bucket (or a typo of this one).
            (
                r#""*""#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:::wynik/*""#,
            ),
            (
                r#""*""#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:::inny-kubelek/*""#,
            ),
            (
                r#""*""#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:eu-1:123:wyniki/*""#,
            ),
            // Matching cost is bounded.
            (
                r#""*""#,
                r#""s3:DeleteObject""#,
                r#""arn:aws:s3:::wyniki/*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a*a""#,
            ),
            // Audit S3-6-2 N15: object actions on the bucket itself, bucket
            // actions on its objects.
            (r#""*""#, r#""s3:DeleteObject""#, r#""arn:aws:s3:::wyniki""#),
            (
                r#""*""#,
                r#"["s3:GetObject","s3:PutObject*"]"#,
                r#"["arn:aws:s3:::wyniki"]"#,
            ),
            (r#""*""#, r#""s3:ListBucket""#, r#""arn:aws:s3:::wyniki/*""#),
        ] {
            let text = doc(principal, action, resource);
            assert!(Policy::parse(&text, bucket).is_err(), "{text}");
        }
        // What s3-tests and the platforms send stays valid.
        for (principal, action, resource) in [
            (
                r#"{"AWS":"arn:aws:iam::org-lab:user/ann"}"#,
                r#""s3:Get*""#,
                r#""arn:aws:s3:::wyniki/*""#,
            ),
            (
                r#"{"AWS":["arn:aws:iam::s3tenant1:root","arn:aws:iam:::user/alt"]}"#,
                r#""s3:*""#,
                r#"["arn:aws:s3:::*","arn:aws:s3:::*/*"]"#,
            ),
            (r#"{"AWS":"*"}"#, r#""*""#, r#""arn:aws:s3:::wyn*""#),
            // Mixed actions or resources reach something.
            (r#""*""#, r#""s3:*""#, r#""arn:aws:s3:::wyniki""#),
            (
                r#""*""#,
                r#"["s3:GetObject","s3:ListBucket"]"#,
                r#"["arn:aws:s3:::wyniki","arn:aws:s3:::wyniki/*"]"#,
            ),
            (r#""*""#, r#""s3:DeleteObject""#, r#""arn:aws:s3:::wyn*""#),
        ] {
            let text = doc(principal, action, resource);
            assert!(Policy::parse(&text, bucket).is_ok(), "{text}");
        }
        // The resource check needs the bucket; a stored policy and a session
        // policy name any bucket.
        let other = doc(r#""*""#, r#""s3:GetObject""#, r#""arn:aws:s3:::other/*""#);
        assert!(Policy::parse(&other, Kind::StoredBucket).is_ok());
        // A key given twice: serde would keep the last one (Allow).
        let twice = r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:GetObject","Resource":"*","Effect":"Allow"}]}"#;
        assert!(Policy::parse(twice, bucket).is_err());
        let p = Policy::parse(
            r#"{"Statement":[{"Effect":"Deny","Principal":{"AWS":["arn:aws:iam::o:user/a","arn:aws:iam::o:group/g"]},"Action":"s3:*","Resource":"*"},
                             {"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::o:user/b"},"Action":"s3:*","Resource":"*"}]}"#,
            bucket,
        )
        .unwrap();
        assert_eq!(
            p.named_principals(),
            [
                ("arn:aws:iam::o:user/a", true),
                ("arn:aws:iam::o:group/g", true),
                ("arn:aws:iam::o:user/b", false)
            ]
        );
    }

    /// Audit S3-6-2 N9: principals compare by the ids they were bound to
    /// when the policy was stored, so a renamed group keeps its Deny and a
    /// user created later under a name the policy allows gets nothing. A
    /// login or group name left unbound refuses the policy.
    #[test]
    fn principals_match_by_the_ids_they_were_bound_to() {
        let text = r#"{"Statement":[
            {"Effect":"Deny","Principal":{"AWS":"arn:aws:iam::o:group/rezydenci"},"Action":"s3:DeleteObject","Resource":"arn:aws:s3:::b/*"},
            {"Effect":"Allow","Principal":{"AWS":["arn:aws:iam::o:user/ann","arn:aws:iam::o:key/AK1"]},"Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*"}]}"#;
        let bindings: std::collections::BTreeMap<String, String> = [
            (
                "arn:aws:iam::o:group/rezydenci",
                "arn:aws:iam::o:group-id/g-1",
            ),
            ("arn:aws:iam::o:user/ann", "arn:aws:iam::o:user-id/u-1"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let p = Policy::parse(text, Kind::Bucket("b"))
            .unwrap()
            .bind(bindings.clone())
            .unwrap();
        let none = Facts::default();
        // A member of the group, whatever the group is called now.
        assert_eq!(
            ask(
                &p,
                &["arn:aws:iam::o:group-id/g-1"],
                "s3:DeleteObject",
                "arn:aws:s3:::b/x",
                &none
            ),
            Decision::Deny
        );
        // The old name as text no longer matches anyone; another group
        // created under the name has another id.
        assert_eq!(
            ask(
                &p,
                &["arn:aws:iam::o:group-id/g-2"],
                "s3:DeleteObject",
                "arn:aws:s3:::b/x",
                &none
            ),
            Decision::NotApplicable
        );
        assert_eq!(
            ask(
                &p,
                &["arn:aws:iam::o:user-id/u-1"],
                "s3:GetObject",
                "arn:aws:s3:::b/x",
                &none
            ),
            Decision::Allow
        );
        assert_eq!(
            ask(
                &p,
                &["arn:aws:iam::o:user-id/u-9"],
                "s3:GetObject",
                "arn:aws:s3:::b/x",
                &none
            ),
            Decision::NotApplicable
        );
        // Access keys are ids already.
        assert_eq!(
            ask(
                &p,
                &["arn:aws:iam::o:key/AK1"],
                "s3:GetObject",
                "arn:aws:s3:::b/x",
                &none
            ),
            Decision::Allow
        );
        // Unbound names refuse the policy.
        let mut partial = bindings;
        partial.remove("arn:aws:iam::o:user/ann");
        assert!(Policy::parse(text, Kind::Bucket("b"))
            .unwrap()
            .bind(partial)
            .is_err());
    }

    /// Audit S3-6-2 N15: every operation the service authorizes maps to an
    /// IAM action a policy may name, so a Deny with the documented name
    /// covers it.
    #[test]
    fn every_served_operation_has_a_known_iam_action() {
        for op in [
            "AbortMultipartUpload",
            "CompleteMultipartUpload",
            "CopyObject",
            "CreateBucket",
            "CreateMultipartUpload",
            "DeleteBucket",
            "DeleteBucketCors",
            "DeleteBucketEncryption",
            "DeleteBucketLifecycle",
            "DeleteBucketPolicy",
            "DeleteBucketTagging",
            "DeleteObject",
            "DeleteObjectTagging",
            "DeleteObjects",
            "DeletePublicAccessBlock",
            "GetBucketAccelerateConfiguration",
            "GetBucketAcl",
            "GetBucketCors",
            "GetBucketEncryption",
            "GetBucketLifecycleConfiguration",
            "GetBucketLocation",
            "GetBucketLogging",
            "GetBucketNotificationConfiguration",
            "GetBucketOwnershipControls",
            "GetBucketPolicy",
            "GetBucketPolicyStatus",
            "GetBucketReplication",
            "GetBucketRequestPayment",
            "GetBucketTagging",
            "GetBucketVersioning",
            "GetBucketWebsite",
            "GetObject",
            "GetObjectAcl",
            "GetObjectAttributes",
            "GetObjectLegalHold",
            "GetObjectLockConfiguration",
            "GetObjectRetention",
            "GetObjectTagging",
            "GetPublicAccessBlock",
            "HeadBucket",
            "HeadObject",
            "ListBuckets",
            "ListMultipartUploads",
            "ListObjectVersions",
            "ListObjects",
            "ListObjectsV2",
            "ListParts",
            "PutBucketAcl",
            "PutBucketCors",
            "PutBucketEncryption",
            "PutBucketLifecycleConfiguration",
            "PutBucketPolicy",
            "PutBucketTagging",
            "PutBucketVersioning",
            "PutObject",
            "PutObjectAcl",
            "PutObjectLegalHold",
            "RemoveObjectLegalHold",
            "PutObjectLockConfiguration",
            "PutObjectRetention",
            "PutObjectTagging",
            "PutPublicAccessBlock",
            "UploadPart",
            "UploadPartCopy",
            "BypassGovernanceRetention",
        ] {
            for version in [false, true] {
                let a = iam_action(op, version);
                let name = a.strip_prefix("s3:").unwrap();
                assert!(S3_ACTIONS.contains(&name), "{op} -> {a}");
            }
        }
        assert_eq!(
            iam_action("GetBucketReplication", false),
            "s3:GetReplicationConfiguration"
        );
        assert_eq!(
            iam_action("RemoveObjectLegalHold", false),
            "s3:PutObjectLegalHold"
        );
    }

    #[test]
    fn explicit_deny_wins_and_principals_actions_resources_match() {
        let p = bucket(
            r#"{"Version":"2012-10-17","Statement":[
              {"Effect":"Allow","Principal":{"AWS":["arn:aws:iam::org:user/ann","arn:aws:iam::org:group/analysts"]},
               "Action":["s3:Get*","s3:ListBucket"],"Resource":["arn:aws:s3:::b","arn:aws:s3:::b/gold/*"]},
              {"Effect":"Deny","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/gold/secret*"},
              {"Effect":"Allow","Principal":"*","NotAction":"s3:Delete*","NotResource":"arn:aws:s3:::b/private/*"}
            ]}"#,
        );
        let f = Facts::default();
        let ann = ["arn:aws:iam::org:user/ann"];
        let grp = [
            "arn:aws:iam::org:user/bob",
            "arn:aws:iam::org:group/analysts",
        ];
        assert_eq!(
            ask(&p, &ann, "s3:GetObject", "arn:aws:s3:::b/gold/x", &f),
            Decision::Allow
        );
        assert_eq!(
            ask(&p, &grp, "s3:GETOBJECT", "arn:aws:s3:::b/gold/x", &f),
            Decision::Allow
        );
        assert_eq!(
            ask(&p, &ann, "s3:GetObject", "arn:aws:s3:::b/gold/secret1", &f),
            Decision::Deny
        );
        // Statement 3 allows everyone everything but deletes outside private/.
        assert_eq!(
            ask(&p, &[], "s3:PutObject", "arn:aws:s3:::b/x", &f),
            Decision::Allow
        );
        assert_eq!(
            ask(&p, &[], "s3:DeleteObject", "arn:aws:s3:::b/x", &f),
            Decision::NotApplicable
        );
        assert_eq!(
            ask(&p, &[], "s3:PutObject", "arn:aws:s3:::b/private/x", &f),
            Decision::NotApplicable
        );
        assert!(p.is_public());
        // RestrictPublicBuckets: the public Allow grants nothing, the public
        // Deny and the named Allow still count.
        let restricted = |who: &[&str], action: &str, resource: &str| {
            let ids: Vec<String> = who.iter().map(|s| s.to_string()).collect();
            p.evaluate(&Request {
                principal_ids: &ids,
                anonymous: who.is_empty(),
                action,
                resource,
                facts: &f,
                ignore_public_allow: true,
            })
        };
        assert_eq!(
            restricted(&[], "s3:PutObject", "arn:aws:s3:::b/x"),
            Decision::NotApplicable
        );
        assert_eq!(
            restricted(&ann, "s3:GetObject", "arn:aws:s3:::b/gold/x"),
            Decision::Allow
        );
        assert_eq!(
            restricted(&ann, "s3:GetObject", "arn:aws:s3:::b/gold/secret"),
            Decision::Deny
        );
    }

    #[test]
    fn conditions_follow_iam_semantics() {
        let p = bucket(
            r#"{"Statement":[
              {"Effect":"Allow","Principal":"*","Action":"s3:ListBucket","Resource":"arn:aws:s3:::b",
               "Condition":{"StringLike":{"s3:prefix":["t1/*","t1"]},"IpAddress":{"aws:SourceIp":"10.0.0.0/8"},
                            "Bool":{"aws:SecureTransport":"true"},"NumericLessThanEquals":{"s3:max-keys":"100"}}},
              {"Effect":"Deny","Principal":"*","Action":"s3:PutObject","Resource":"arn:aws:s3:::b/*",
               "Condition":{"Null":{"s3:x-amz-server-side-encryption":"true"}}},
              {"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/*",
               "Condition":{"StringEquals":{"s3:ExistingObjectTag/class":"public"},
                            "DateLessThan":{"aws:CurrentTime":"2100-01-01T00:00:00Z"},
                            "StringNotEqualsIfExists":{"s3:versionid":"bad"}}}
            ]}"#,
        );
        let list = Facts {
            source_ip: Some("10.1.2.3".parse().unwrap()),
            secure_transport: Some(true),
            prefix: Some("t1/data".into()),
            max_keys: Some("50".into()),
            now_ms: 1_800_000_000_000,
            ..Default::default()
        };
        assert_eq!(
            ask(&p, &[], "s3:ListBucket", "arn:aws:s3:::b", &list),
            Decision::Allow
        );
        let outside = Facts {
            source_ip: Some("192.168.1.1".parse().unwrap()),
            ..list.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:ListBucket", "arn:aws:s3:::b", &outside),
            Decision::NotApplicable
        );
        let other_prefix = Facts {
            prefix: Some("t2/".into()),
            ..list.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:ListBucket", "arn:aws:s3:::b", &other_prefix),
            Decision::NotApplicable
        );
        // A missing key fails a positive operator.
        let no_prefix = Facts {
            prefix: None,
            ..list.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:ListBucket", "arn:aws:s3:::b", &no_prefix),
            Decision::NotApplicable
        );
        let plain_http = Facts {
            secure_transport: Some(false),
            ..list.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:ListBucket", "arn:aws:s3:::b", &plain_http),
            Decision::NotApplicable
        );
        let many = Facts {
            max_keys: Some("1000".into()),
            ..list.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:ListBucket", "arn:aws:s3:::b", &many),
            Decision::NotApplicable
        );

        let unencrypted = Facts::default();
        assert_eq!(
            ask(&p, &[], "s3:PutObject", "arn:aws:s3:::b/k", &unencrypted),
            Decision::Deny
        );
        let encrypted = Facts {
            headers: vec![("x-amz-server-side-encryption".into(), "AES256".into())],
            ..Default::default()
        };
        assert_eq!(
            ask(&p, &[], "s3:PutObject", "arn:aws:s3:::b/k", &encrypted),
            Decision::NotApplicable
        );

        let tagged = Facts {
            existing_tags: Some(vec![("class".into(), "public".into())]),
            now_ms: 1_800_000_000_000,
            ..Default::default()
        };
        assert_eq!(
            ask(&p, &[], "s3:GetObject", "arn:aws:s3:::b/k", &tagged),
            Decision::Allow
        );
        let bad_version = Facts {
            version_id: Some("bad".into()),
            ..tagged.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:GetObject", "arn:aws:s3:::b/k", &bad_version),
            Decision::NotApplicable
        );
        let later = Facts {
            now_ms: 4_200_000_000_000,
            ..tagged.clone()
        };
        assert_eq!(
            ask(&p, &[], "s3:GetObject", "arn:aws:s3:::b/k", &later),
            Decision::NotApplicable
        );
        let untagged = Facts {
            now_ms: 1_800_000_000_000,
            ..Default::default()
        };
        assert_eq!(
            ask(&p, &[], "s3:GetObject", "arn:aws:s3:::b/k", &untagged),
            Decision::NotApplicable
        );
        assert!(p.needs_existing_tags());
    }

    #[test]
    fn wildcards() {
        assert!(glob("a*b?c", "axxbyc"));
        assert!(glob("*", ""));
        assert!(glob("arn:aws:s3:::b/*", "arn:aws:s3:::b/"));
        assert!(!glob("arn:aws:s3:::b/*", "arn:aws:s3:::b"));
        assert!(!glob("a?c", "ac"));
        assert!(glob("t1/*", "t1/x/y"));
    }
}
