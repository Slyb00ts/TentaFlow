//! Versioning state, Object Lock and tags of buckets and object versions
//! (plan §6.5). Types and validation only: whether a version may go away is
//! decided in exactly one place, `meta::writer::ensure_removable`, inside the
//! transaction that would remove it.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

pub const DAY_MS: i64 = 86_400_000;
/// A retention year is 365 days (S3 does not define leap handling).
pub const YEAR_MS: i64 = 365 * DAY_MS;
/// Upper bound of a default retention (S3 rejects longer ones too).
pub const MAX_DEFAULT_DAYS: u32 = 36_500;
pub const MAX_DEFAULT_YEARS: u32 = 100;

pub const MAX_OBJECT_TAGS: usize = 10;
pub const MAX_BUCKET_TAGS: usize = 50;
const MAX_TAG_KEY: usize = 128;
const MAX_TAG_VALUE: usize = 256;

/// Versioning state of a bucket. `Off` = never enabled; once enabled a bucket
/// can only be suspended, never turned off again (as in S3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Versioning {
    #[default]
    Off,
    Enabled,
    Suspended,
}

impl Versioning {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Enabled => "enabled",
            Self::Suspended => "suspended",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Self::Off),
            "enabled" => Some(Self::Enabled),
            "suspended" => Some(Self::Suspended),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LockMode {
    #[serde(rename = "GOVERNANCE")]
    Governance,
    #[serde(rename = "COMPLIANCE")]
    Compliance,
}

impl LockMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Governance => "GOVERNANCE",
            Self::Compliance => "COMPLIANCE",
        }
    }

    /// Exact upper-case names only (S3 answers MalformedXML for `governance`).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "GOVERNANCE" => Some(Self::Governance),
            "COMPLIANCE" => Some(Self::Compliance),
            _ => None,
        }
    }
}

/// Retention of one object version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retention {
    pub mode: LockMode,
    pub until_ms: i64,
}

impl Retention {
    pub fn active(&self, now_ms: i64) -> bool {
        self.until_ms > now_ms
    }
}

/// Default retention of an Object Lock bucket: exactly one of days or years.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultRetention {
    pub mode: LockMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub years: Option<u32>,
}

impl DefaultRetention {
    /// Checks the S3 rules for a default retention (S3 codes as s3-tests expect).
    pub fn new(mode: LockMode, days: Option<i64>, years: Option<i64>) -> Result<Self> {
        let in_range = |v: i64, max: u32| -> Result<u32> {
            if v <= 0 || v > i64::from(max) {
                return Err(Error::InvalidRetentionPeriod(
                    "Default retention period must be a positive integer value".into(),
                ));
            }
            Ok(v as u32)
        };
        match (days, years) {
            (Some(_), Some(_)) | (None, None) => Err(Error::MalformedXml(
                "Default retention needs exactly one of Days or Years".into(),
            )),
            (Some(d), None) => Ok(Self {
                mode,
                days: Some(in_range(d, MAX_DEFAULT_DAYS)?),
                years: None,
            }),
            (None, Some(y)) => Ok(Self {
                mode,
                days: None,
                years: Some(in_range(y, MAX_DEFAULT_YEARS)?),
            }),
        }
    }

    pub fn retention_from(&self, now_ms: i64) -> Retention {
        let span = match (self.days, self.years) {
            (Some(d), _) => i64::from(d) * DAY_MS,
            (_, Some(y)) => i64::from(y) * YEAR_MS,
            _ => 0,
        };
        Retention {
            mode: self.mode,
            until_ms: now_ms.saturating_add(span),
        }
    }
}

/// Bucket settings kept in the bucket database, next to the versions they
/// govern, so the writer applies them in the same transaction as the data.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BucketConfig {
    pub versioning: Versioning,
    pub object_lock: bool,
    pub default_retention: Option<DefaultRetention>,
    /// `None` = no tag set (GetBucketTagging answers NoSuchTagSet).
    pub tags: Option<Tags>,
    pub lifecycle: Option<super::lifecycle::LifecycleConfig>,
    pub cors: Option<super::cors::CorsConfig>,
    pub events: Option<super::events::EventsConfig>,
    /// Default encryption; `None` = the instance default (SSE-S3, P5).
    pub encryption: Option<super::security::BucketEncryption>,
    /// Bucket policy (plan §7.4), validated when stored.
    pub policy: Option<crate::policy::StoredPolicy>,
    pub public_access_block: Option<super::security::PublicAccessBlock>,
    /// What the files are described with; `None` = [`super::fields::standard`].
    pub fields: Option<Vec<super::fields::Field>>,
    /// What it asks of those who send files; `None` = nothing.
    pub transfer: Option<super::transfer::TransferRules>,
    /// How the files are named; `None` = in any way.
    pub naming: Option<super::naming::NameRules>,
    /// How long the files stay; `None` = as the lifecycle rules say.
    pub keeping: Option<super::keeping::Keeping>,
}

impl BucketConfig {
    pub fn fields(&self) -> Vec<super::fields::Field> {
        self.fields.clone().unwrap_or_else(super::fields::standard)
    }

    /// What a person sets about a file: the fields and how long it stays.
    pub fn settable(&self) -> Vec<super::fields::Field> {
        let mut all = self.fields();
        all.push(super::keeping::own_field());
        all
    }

    pub fn transfer(&self) -> super::transfer::TransferRules {
        self.transfer.unwrap_or_default()
    }

    /// Whether a file that comes may be called `key`.
    pub fn check_name(&self, key: &str) -> crate::error::Result<()> {
        self.naming.as_ref().map_or(Ok(()), |n| n.check(key))
    }

    /// Whether a file may come with this metadata.
    pub fn check_meta(&self, meta: &super::meta::ObjectMeta) -> crate::error::Result<()> {
        match self.keeping {
            Some(_) => super::keeping::check_own(&meta.user_meta),
            None => Ok(()),
        }
    }
}

/// Object Lock settings a write asks for (`x-amz-object-lock-*` headers of
/// PUT, CreateMultipartUpload and Copy). An empty request takes the bucket's
/// default retention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LockRequest {
    pub retention: Option<Retention>,
    pub legal_hold: Option<bool>,
}

impl LockRequest {
    pub fn is_empty(&self) -> bool {
        self.retention.is_none() && self.legal_hold.is_none()
    }

    pub fn wants_compliance(&self) -> bool {
        self.retention
            .is_some_and(|r| r.mode == LockMode::Compliance)
    }
}

/// Tags in the order they were given (keys unique).
pub type Tags = Vec<(String, String)>;

fn validate_tags(tags: &Tags, max: usize) -> Result<()> {
    if tags.len() > max {
        return Err(Error::InvalidTag(format!(
            "Object tags cannot be greater than {max}"
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for (k, v) in tags {
        if k.is_empty() || k.chars().count() > MAX_TAG_KEY {
            return Err(Error::InvalidTag(
                "The TagKey you have provided is invalid".into(),
            ));
        }
        if v.chars().count() > MAX_TAG_VALUE {
            return Err(Error::InvalidTag(
                "The TagValue you have provided is invalid".into(),
            ));
        }
        if k.starts_with("aws:") {
            return Err(Error::InvalidTag(
                "Your TagKey cannot be prefixed with aws:".into(),
            ));
        }
        if !seen.insert(k.as_str()) {
            return Err(Error::InvalidTag(
                "Cannot provide multiple Tags with the same key".into(),
            ));
        }
    }
    Ok(())
}

pub fn validate_object_tags(tags: &Tags) -> Result<()> {
    validate_tags(tags, MAX_OBJECT_TAGS)
}

pub fn validate_bucket_tags(tags: &Tags) -> Result<()> {
    validate_tags(tags, MAX_BUCKET_TAGS)
}

/// `x-amz-tagging`: URL query encoding (`k1=v1&k2=v2`).
pub fn parse_tagging_header(s: &str) -> Result<Tags> {
    let mut tags = Tags::new();
    for pair in s.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        tags.push((percent_decode(k)?, percent_decode(v)?));
    }
    validate_object_tags(&tags)?;
    Ok(tags)
}

/// Form decoding of one tag key or value: `+` is a space, `%XX` a byte.
fn percent_decode(s: &str) -> Result<String> {
    let bad = || Error::InvalidTag("The tag header is not valid URL encoding".into());
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = b.get(i + 1..i + 3).ok_or_else(bad)?;
                let hex = std::str::from_utf8(hex).map_err(|_| bad())?;
                out.push(u8::from_str_radix(hex, 16).map_err(|_| bad())?);
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| bad())
}

/// Lock state of a version from its three columns. Anything that is not a
/// well-formed lock is an error, never "no lock": callers that would remove
/// the version must refuse (plan §6.5, RS7).
pub fn lock_from_columns(
    mode: Option<String>,
    until_ms: Option<i64>,
    legal_hold: i64,
) -> std::result::Result<(Option<Retention>, bool), String> {
    let hold = match legal_hold {
        0 => false,
        1 => true,
        v => return Err(format!("legal_hold = {v}")),
    };
    let retention = match (mode, until_ms) {
        (None, None) => None,
        (Some(m), Some(until_ms)) => Some(Retention {
            mode: LockMode::parse(&m).ok_or_else(|| format!("lock_mode = {m:?}"))?,
            until_ms,
        }),
        (m, u) => return Err(format!("lock_mode = {m:?} with lock_until_ms = {u:?}")),
    };
    Ok((retention, hold))
}
