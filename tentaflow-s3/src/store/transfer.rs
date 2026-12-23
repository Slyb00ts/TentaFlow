//! Whether a file arrived as its sender has it: the checksum the sender gave,
//! its comparison with what was stored, the journal of those comparisons, and
//! files that are sent a second time.
//!
//! Every write compares what the standard headers say (`x-amz-checksum-*`,
//! `Content-MD5`). A bucket may ask for more ([`TransferRules`]): then a file
//! without a checksum is refused, every comparison is written down, and two
//! more headers count, which any S3 program can send with a file of any size:
//! `x-amz-meta-source-id` (what the file is called where it comes from) and
//! `x-amz-meta-source-sha256` (its SHA-256 there, in hex).

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use super::checksum::{self, ChecksumAlgorithm};
use super::meta::{ObjectMeta, ObjectRecord};
use crate::error::{Error, Result};

pub const SOURCE_ID: &str = "source-id";
pub const SOURCE_SHA256: &str = "source-sha256";

/// Longest id of a source file, in bytes.
const MAX_SOURCE_ID: usize = 1024;
/// So much of a claimed checksum is written down: it is the sender's text.
const MAX_CLAIM: usize = 128;
/// Of an empty file. Programs keep such as folders, any number of them.
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// What a bucket asks of those who send files to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TransferRules {
    /// A file without a checksum of its sender is refused, every comparison
    /// is written down, and a source file is kept once.
    pub checksum_required: bool,
    /// A file is refused when the bucket has one of the same content.
    pub refuse_same_content: bool,
}

/// What a sender says about the file it sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    pub id: Option<String>,
    /// Hex, lower case.
    pub sha256: Option<String>,
}

/// The id of the source file, as a version keeps it.
pub(super) fn source_id(meta: &ObjectMeta) -> Option<&str> {
    said(meta, SOURCE_ID).filter(|id| id.len() <= MAX_SOURCE_ID)
}

fn said<'a>(meta: &'a ObjectMeta, name: &str) -> Option<&'a str> {
    let found = meta.user_meta.iter().find(|(n, _)| n == name);
    found.map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
}

impl TransferRules {
    /// What `meta` says about the source, in a bucket that goes by it.
    pub fn source(&self, meta: &ObjectMeta) -> Result<Source> {
        if !self.checksum_required {
            return Ok(Source::default());
        }
        if said(meta, SOURCE_ID).is_some_and(|id| id.len() > MAX_SOURCE_ID) {
            return Err(Error::InvalidArgument(format!(
                "x-amz-meta-{SOURCE_ID} is longer than {MAX_SOURCE_ID} bytes"
            )));
        }
        let sha256 = said(meta, SOURCE_SHA256).map(str::to_ascii_lowercase);
        if let Some(sum) = &sha256 {
            if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::InvalidDigest(format!(
                    "x-amz-meta-{SOURCE_SHA256} is a SHA-256 of 64 hexadecimal digits"
                )));
            }
        }
        Ok(Source {
            id: source_id(meta).map(str::to_string),
            sha256,
        })
    }
}

/// One comparison: what the sender gave and what the data has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub algorithm: &'static str,
    pub claimed: String,
    /// `None`: the claim could not be a value of this algorithm, so the data
    /// was not read.
    pub computed: Option<String>,
}

pub const MD5: &str = "MD5";

impl Checked {
    /// `same`: the sender's value is the one of the data. Otherwise the file
    /// is refused.
    pub fn settle(self, same: bool) -> Result<Self> {
        if same {
            Ok(self)
        } else {
            Err(Error::ChecksumMismatch(Box::new(self)))
        }
    }

    /// Compares an `x-amz-checksum-*` value.
    pub fn header(alg: ChecksumAlgorithm, claimed: &str, raw: &[u8]) -> Result<Self> {
        let value = checksum::unb64(claimed);
        let same = value.as_deref() == Some(raw);
        Self {
            algorithm: alg.as_str(),
            claimed: match value.filter(|v| v.len() == alg.raw_len()) {
                Some(v) => shown(alg, &v),
                None => clipped(claimed),
            },
            computed: Some(shown(alg, raw)),
        }
        .settle(same)
    }

    /// A value that cannot be a checksum of its algorithm.
    pub fn malformed(alg: ChecksumAlgorithm, claimed: &str) -> Error {
        Error::ChecksumMismatch(Box::new(Self {
            algorithm: alg.as_str(),
            claimed: clipped(claimed),
            computed: None,
        }))
    }

    /// Compares two hex values.
    pub fn hex(algorithm: &'static str, claimed: &str, computed: &str) -> Result<Self> {
        Self {
            algorithm,
            claimed: claimed.to_string(),
            computed: Some(computed.to_string()),
        }
        .settle(claimed == computed)
    }

    pub fn sha256(claimed: &str, computed: &str) -> Result<Self> {
        Self::hex(ChecksumAlgorithm::Sha256.as_str(), claimed, computed)
    }
}

/// As people compare them: a digest in hex, like `sha256sum` prints it, a CRC
/// as its header carries it.
fn shown(alg: ChecksumAlgorithm, raw: &[u8]) -> String {
    if alg.is_crc() {
        checksum::b64(raw)
    } else {
        hex::encode(raw)
    }
}

fn clipped(text: &str) -> String {
    text.chars().take(MAX_CLAIM).collect()
}

/// A file the bucket has, for the answer to who sends it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub key: String,
    pub version_id: String,
    pub etag: String,
}

/// The current file that makes another one with this content a repeat: of
/// the same source file, or any of that content when the bucket refuses
/// those. The same source file with another content is a new version of it.
pub(super) fn repeated(
    c: &Connection,
    rules: &TransferRules,
    source_id: Option<&str>,
    sha256: Option<&str>,
) -> Result<Option<Stored>> {
    let Some(sha256) = sha256 else {
        return Ok(None);
    };
    let find = |cond: &str, values: &[&str]| {
        c.prepare_cached(&format!(
            "SELECT key, version_id, etag FROM versions \
             WHERE {cond} AND is_latest = 1 AND is_delete_marker = 0 LIMIT 1"
        ))?
        .query_row(rusqlite::params_from_iter(values), |r| {
            Ok(Stored {
                key: r.get(0)?,
                version_id: r.get(1)?,
                etag: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            })
        })
        .optional()
        .map_err(Error::from)
    };
    if let (true, Some(id)) = (rules.checksum_required, source_id) {
        let same_file = find("sha256 = ?1 AND source_id = ?2", &[sha256, id])?;
        if same_file.is_some() {
            return Ok(same_file);
        }
    }
    if rules.refuse_same_content && sha256 != EMPTY {
        return find("sha256 = ?1", &[sha256]);
    }
    Ok(None)
}

/// What a stored version says about its content, compared with a copy just
/// made of it. `None`: it says nothing the copy was computed with.
pub(super) fn copied(
    src: &ObjectRecord,
    sha256: Option<&str>,
    checksum: Option<&(ChecksumAlgorithm, Vec<u8>)>,
    md5: &[u8; 16],
) -> Result<Option<Checked>> {
    if let (Some(was), Some(is)) = (&src.sha256, sha256) {
        return Checked::sha256(was, is).map(Some);
    }
    let whole = src
        .checksum
        .as_ref()
        .filter(|c| c.checksum_type == checksum::ChecksumType::FullObject.as_str());
    if let (Some(was), Some((alg, raw))) = (whole, checksum) {
        if was.algorithm == alg.as_str() {
            return Checked::header(*alg, &was.value, raw).map(Some);
        }
    }
    let customer = |s: &super::sse::SseRecord| s.mode == super::sse::SseMode::Customer;
    if src.is_multipart() || src.sse.as_ref().is_some_and(customer) {
        return Ok(None);
    }
    Checked::hex(MD5, &src.etag, &checksum::md5_hex(md5)).map(Some)
}

// --------------------------------------------------------------- journal

/// How a file somebody sent was received.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Stored: it is what the sender has.
    Match,
    /// Refused: it is not.
    Mismatch,
    /// Refused: the sender gave no checksum.
    Missing,
    /// Refused: the bucket has it already.
    Repeated,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Mismatch => "mismatch",
            Self::Missing => "missing",
            Self::Repeated => "repeated",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Match, Self::Mismatch, Self::Missing, Self::Repeated]
            .into_iter()
            .find(|o| o.as_str() == s)
    }
}

/// One line of the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    /// Increasing within the bucket; 0 before it is written.
    pub id: i64,
    pub time_ms: i64,
    /// Under what name it was sent.
    pub key: String,
    pub size: Option<u64>,
    pub outcome: Outcome,
    pub algorithm: Option<String>,
    pub claimed: Option<String>,
    /// Of a mismatch only: otherwise it is the claimed one.
    pub computed: Option<String>,
    pub source_id: Option<String>,
    /// Who sent it (`Principal::owner_id`).
    pub actor: Option<String>,
    /// The part of a multipart upload that was refused.
    pub part: Option<u32>,
    /// The version stored, or the one that is there already.
    pub version_id: Option<String>,
    /// Under what name the file is there already.
    pub stored_as: Option<String>,
}

/// How long the journal keeps its lines.
pub(super) const KEPT_MS: i64 = 5 * 366 * 86_400_000;

pub(super) fn write(c: &Connection, t: &Transfer) -> Result<()> {
    c.prepare_cached(
        "INSERT INTO transfers (time_ms, key, size, outcome, algorithm, claimed, computed, \
         source_id, actor, part, version_id, stored_as) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?
    .execute(params![
        t.time_ms,
        t.key,
        t.size.map(|s| s as i64),
        t.outcome.as_str(),
        t.algorithm,
        t.claimed,
        t.computed,
        t.source_id,
        t.actor,
        t.part,
        t.version_id,
        t.stored_as,
    ])?;
    Ok(())
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Transfer> {
    let outcome: String = r.get(4)?;
    Ok(Transfer {
        id: r.get(0)?,
        time_ms: r.get(1)?,
        key: r.get(2)?,
        size: r.get::<_, Option<i64>>(3)?.map(|s| s as u64),
        outcome: Outcome::parse(&outcome).ok_or_else(|| {
            let what = format!("unknown outcome {outcome:?}");
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, what.into())
        })?,
        algorithm: r.get(5)?,
        claimed: r.get(6)?,
        computed: r.get(7)?,
        source_id: r.get(8)?,
        actor: r.get(9)?,
        part: r.get(10)?,
        version_id: r.get(11)?,
        stored_as: r.get(12)?,
    })
}

/// As in the index `transfers_refused`.
const REFUSED: &str = "outcome IN ('mismatch', 'missing')";

pub(super) fn damaged_since(c: &Connection, time_ms: i64) -> Result<u64> {
    let sql = format!(
        "SELECT count(*) FROM transfers WHERE {REFUSED} AND outcome = 'mismatch' AND time_ms >= ?1"
    );
    let n: i64 = c.prepare_cached(&sql)?.query_row([time_ms], |r| r.get(0))?;
    Ok(n as u64)
}

/// Which lines of the journal, the newest first.
#[derive(Debug, Clone, Default)]
pub struct Lines {
    /// Part of the name or of the source's id, in any case.
    pub text: Option<String>,
    /// Only files that were refused as damaged or without a checksum.
    pub refused: bool,
    /// Older than this one.
    pub before: Option<i64>,
    pub limit: usize,
}

/// A file being put together of its parts and compared right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checking {
    pub key: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub lines: Vec<Transfer>,
    /// Go on with this as `before`, also when there are fewer lines than
    /// asked for; `None` = this is all.
    pub next: Option<i64>,
    /// On the first page only.
    pub checking: Vec<Checking>,
}

/// So many lines are read for one page: a word that is in few names would go
/// through the lines of five years at once otherwise.
pub(super) const READ_AT_ONCE: usize = 200_000;

pub(super) fn page(c: &Connection, q: &Lines) -> Result<Page> {
    let text = q.text.as_deref().map(crate::search::folded);
    let fits = |t: &Transfer| {
        let has = |of: &str, part: &str| crate::search::folded(of).contains(part);
        text.as_deref().is_none_or(|part| {
            has(&t.key, part) || t.source_id.as_deref().is_some_and(|id| has(id, part))
        })
    };
    let refused = if q.refused {
        format!("AND {REFUSED}")
    } else {
        String::new()
    };
    let mut st = c.prepare_cached(&format!(
        "SELECT id, time_ms, key, size, outcome, algorithm, claimed, computed, source_id, \
         actor, part, version_id, stored_as FROM transfers WHERE id < ?1 {refused} \
         ORDER BY id DESC"
    ))?;
    let mut page = Page::default();
    let mut last = None;
    let lines = st.query_map([q.before.unwrap_or(i64::MAX)], from_row)?;
    for (read, line) in lines.enumerate() {
        let line = line?;
        if read == READ_AT_ONCE || page.lines.len() == q.limit {
            page.next = last;
            break;
        }
        last = Some(line.id);
        if fits(&line) {
            page.lines.push(line);
        }
    }
    if q.before.is_none() && !q.refused {
        let mut st = c.prepare_cached(
            "SELECT u.key, COALESCE(SUM(p.size), 0) FROM uploads u \
             LEFT JOIN parts p ON p.upload_id = u.upload_id \
             WHERE u.state <> 0 GROUP BY u.upload_id ORDER BY u.initiated_ms",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Checking {
                key: r.get(0)?,
                size: r.get::<_, i64>(1)? as u64,
            })
        })?;
        page.checking = rows.collect::<rusqlite::Result<_>>()?;
        if let Some(part) = &text {
            page.checking
                .retain(|f| crate::search::folded(&f.key).contains(part));
        }
    }
    Ok(page)
}

// ------------------------------------------------------ SHA-256 afterwards

/// Files of a bucket whose SHA-256 is not known, without those only their
/// owner's key opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Unsummed {
    pub files: u64,
    pub bytes: u64,
    /// The older files are being read now, as somebody asked.
    pub running: bool,
}

/// As in the index `versions_unsummed`.
const UNSUMMED: &str = "sha256 IS NULL AND is_delete_marker = 0 AND sse_mode IS NOT 'sse-c'";

pub(super) fn unsummed(c: &Connection) -> Result<Unsummed> {
    let running = c.query_row("SELECT everything FROM summing WHERE id = 1", [], |r| {
        r.get(0)
    })?;
    let sql = format!("SELECT count(*), COALESCE(SUM(size), 0) FROM versions WHERE {UNSUMMED}");
    Ok(c.query_row(&sql, [], |r| {
        Ok(Unsummed {
            files: r.get::<_, i64>(0)? as u64,
            bytes: r.get::<_, i64>(1)? as u64,
            running,
        })
    })?)
}

/// From which number on the versions are to be read: those written since the
/// bucket counts them, or every one while somebody asked for the older ones.
pub(super) fn sums_from(c: &Connection) -> Result<i64> {
    let sql = "SELECT CASE everything WHEN 0 THEN from_seq ELSE 0 END FROM summing WHERE id = 1";
    Ok(c.query_row(sql, [], |r| r.get(0))?)
}

/// The next version after `after` whose SHA-256 is to be computed.
pub(super) fn next_unsummed(c: &Connection, after: i64) -> Result<Option<(String, i64)>> {
    let from = sums_from(c)?.max(after + 1);
    let sql = format!(
        "SELECT key, seq FROM versions WHERE {UNSUMMED} AND seq >= ?1 ORDER BY seq LIMIT 1"
    );
    Ok(c.prepare_cached(&sql)?
        .query_row([from], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}
