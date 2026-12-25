// =============================================================================
// File: dispatch/s3/objects.rs - the files of a bucket in the console (S3-7).
//
//       Every message is one or a few S3 requests of the person who sends it
//       (`s3/console.rs`), on the bucket's home node. Nothing here decides
//       about rights: what the S3 service refuses is refused, with a reason
//       the screen can say in its own words. `may` asks that same service
//       beforehand where the answer must come before something is done or
//       shown.
//
//       Deleting for good, removing a legal hold and shortening a retention
//       need the file's name typed in. The first is written to the audit log
//       before anything is deleted and again with its result; the other two
//       are recorded by the engine together with the change. A refusal of any
//       of them leaves an entry too (`s3.object.refused`).
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tentaflow_protocol::s3::{
    S3CatalogueKey, S3DeleteResult, S3DeletedFile, S3ExpectedFile, S3KeptVersion, S3Link,
    S3ObjectDetail, S3ObjectEntry, S3Pair, S3Protection, S3Secret,
};
use tentaflow_protocol::ErrorReason;
use tentaflow_s3::local::Expected;
use tentaflow_s3::sign::{Unsigned, LINK_ORIGIN, MAX_LINK_SECS};
use tentaflow_s3::store::lock::{LockMode, Versioning};
use tentaflow_s3::store::meta::{Expects, VersionSet};
use tentaflow_s3::store::states::VersionState;

use super::search::{field_to_wire, kind_to_wire};
use super::*;
use crate::s3::console::{escape, Person, Refused, Xml};

/// Files in one message, as in S3.
const MAX_KEYS: usize = 1000;
/// Versions named in one answer.
const MAX_KEPT: usize = 1000;
/// Pages read for one page of a folder with its deleted files: one file with
/// very many versions may take several.
const MAX_PAGES: usize = 20;
/// How long an answer waits for work that goes on without it; below the time
/// another node waits for this one.
pub(super) const ANSWER_WITHIN: Duration = Duration::from_secs(30);
/// How long the result of such work may be asked for after its end.
const REMEMBERED: Duration = Duration::from_secs(3600);
/// The longest life of a link with which the console's own page looks at a
/// picture. The page makes one each time it shows one, and the link answers
/// that page only; it is not written down one by one, its use is in the
/// access log. Every other link is.
const PREVIEW_SECS: u32 = 60;

pub(super) fn reason<const N: usize>(code: &str, params: [(&str, String); N]) -> ErrorReason {
    ErrorReason {
        code: code.to_string(),
        params: params
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// The error a reason travels in.
pub(super) fn error_of(r: ErrorReason) -> ProtocolError {
    use ProtocolErrorCode as C;
    let code = match r.code.as_str() {
        "no_such_bucket" | "no_such_key" | "no_such_version" | "object_deleted"
        | "no_such_user" | "no_such_node" => C::NotFound,
        "access_denied" | "legal_hold" | "retention" | "quota_exceeded" => C::PolicyDenied,
        "invalid" | "too_many" | "link_too_long" | "confirm_required" | "name_refused" => {
            C::BadRequest
        }
        "not_running" => C::AppUnavailable,
        "node_unreachable" | "bucket_unreachable" => C::NodeUnreachable,
        "internal" => C::Internal,
        _ => C::Conflict,
    };
    let message = format!("s3: {}", r.code);
    ProtocolError {
        reason: Some(r),
        ..ProtocolError::new(code, message)
    }
}

pub(super) fn refuse<const N: usize>(code: &str, params: [(&str, String); N]) -> ProtocolError {
    error_of(reason(code, params))
}

fn invalid(field: &str) -> ProtocolError {
    refuse("invalid", [("field", field.to_string())])
}

/// The gate of the instance: a person with any right to its data. Which
/// buckets and files, the S3 service decides.
pub(super) fn require_files(ctx: &HandlerContext, instance_id: &str) -> Result<(), ProtocolError> {
    if has(ctx, instance_id, "s3.write") || has(ctx, instance_id, "s3.admin") {
        return Ok(());
    }
    require(ctx, instance_id, "s3.read")
}

/// The caller as a client of the bucket. Without one here, the service
/// answers as for any bucket it does not have.
pub(super) fn person(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
) -> Result<Person, ProtocolError> {
    require_files(ctx, instance_id)?;
    let row = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket)
        .map_err(db_err)?
        .map(the_one_meant)
        .transpose()?
        .filter(|b| b.home_node == app::local_node_id());
    Person::open(
        &ctx.state.db,
        &cipher(ctx)?,
        instance_id,
        org_of(ctx)?,
        user_id(ctx)?,
        row.map(|b| (b.bucket, b.bucket_id)),
    )
    .map_err(db_err)?
    .ok_or_else(|| not_running(instance_id))
}

/// Why the service refused, for an operation on `key`.
fn refused(r: &Refused, operation: &str) -> ErrorReason {
    let denied = || reason("access_denied", [("operation", operation.to_string())]);
    match (r.code.as_str(), r.status) {
        ("NoSuchBucket", _) => reason("no_such_bucket", []),
        _ if r.delete_marker => reason("object_deleted", []),
        ("NoSuchVersion", _) => reason("no_such_version", []),
        ("NoSuchKey", _) | ("", 404) => reason("no_such_key", []),
        ("QuotaExceeded", _) => reason("quota_exceeded", []),
        ("AccessDenied", _) | ("", 403) => denied(),
        ("PreconditionFailed", _) | ("", 412) => reason("object_changed", []),
        ("SlowDown" | "ServiceUnavailable" | "OperationAborted", _) => reason("busy", []),
        ("InternalError", _) | ("", 500..) => reason("internal", []),
        // A file encrypted with the client's own key opens only with it.
        ("", 400) => reason("customer_key", []),
        (code, _) => reason("invalid", [("s3_code", code.to_string())]),
    }
}

/// Asks the S3 service, as [`Person::send`], with the refusal as a reason.
pub(super) async fn ask(
    person: &Person,
    operation: &str,
    call: Unsigned<'_>,
    body: String,
) -> Result<tentaflow_s3::local::Answer, ProtocolError> {
    ask_if(person, operation, call, body, None).await
}

/// [`ask`] while the files are what the person saw (`object_changed`).
async fn ask_if(
    person: &Person,
    operation: &str,
    call: Unsigned<'_>,
    body: String,
    expected: Option<Expected>,
) -> Result<tentaflow_s3::local::Answer, ProtocolError> {
    let answer = person.send_if(call, body, expected).await;
    match answer.map_err(engine_err)? {
        Ok(answer) => Ok(answer),
        Err(r) => Err(error_of(refused(&r, operation))),
    }
}

/// A file a person hands to another app of theirs, read with their rights.
/// The instance waits for the end of the reading before it stops.
pub(crate) struct GivenFile {
    pub size: Option<u64>,
    pub body: crate::s3::console::FileBody,
    pub reader: Person,
}

/// Opens a file of a bucket of this node for the person, with the gate and
/// the refusals of the console.
pub(crate) async fn give_file(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
) -> Result<GivenFile, ProtocolError> {
    let reader = person(ctx, instance_id, bucket)?;
    let call = Unsigned {
        method: "GET",
        bucket,
        key: Some(key),
        query: version_query(version_id),
        ..Default::default()
    };
    match reader.open_file(call).await.map_err(engine_err)? {
        Ok((size, body)) => Ok(GivenFile { size, body, reader }),
        Err(r) => Err(error_of(refused(&r, "GetObject"))),
    }
}

/// Refuses unless the person may read the file, as the console would.
pub(crate) async fn may_read(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
) -> Result<(), ProtocolError> {
    let reader = person(ctx, instance_id, bucket)?;
    let may = reader.may("GetObject", bucket, Some(key), None).await;
    match may.map_err(engine_err)? {
        true => Ok(()),
        false => Err(error_of(reason(
            "access_denied",
            [("operation", "GetObject".to_string())],
        ))),
    }
}

/// An ETag as the store keeps it: without its quotes.
fn bare_etag(etag: &str) -> Option<String> {
    let bare = etag
        .strip_prefix('"')
        .and_then(|e| e.strip_suffix('"'))
        .unwrap_or(etag);
    let plain = |c: char| c.is_ascii_graphic() && c != '"';
    (!bare.is_empty() && bare.chars().all(plain)).then(|| bare.to_string())
}

/// The ETag of the file somebody saw, as the store keeps it.
pub(super) fn expected_etag(etag: Option<&str>) -> Result<Option<String>, ProtocolError> {
    etag.map(|e| bare_etag(e).ok_or_else(|| invalid("expected_etag")))
        .transpose()
}

fn query<const N: usize>(pairs: [(&str, &str); N]) -> Vec<(String, String)> {
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `name` of the file a person types to confirm: the last part of the key.
fn file_name(key: &str) -> &str {
    match key.trim_end_matches('/').rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => key,
    }
}

fn confirmed_name(key: &str, typed: &str) -> Result<(), ProtocolError> {
    if typed == file_name(key) {
        Ok(())
    } else {
        Err(refuse("confirm_required", []))
    }
}

/// The rights of one person on the files of one bucket. Without a bucket
/// policy they are the same for every file, and one question is enough.
struct Rights<'a> {
    person: &'a Person,
    bucket: &'a str,
    per_file: bool,
    held: HashMap<&'static str, bool>,
}

impl<'a> Rights<'a> {
    async fn new(person: &'a Person, bucket: &'a str) -> Result<Self, ProtocolError> {
        let settings = person.settings(bucket).await.map_err(engine_err)?;
        Ok(Self {
            person,
            bucket,
            per_file: settings.is_none_or(|(_, c)| c.policy.is_some()),
            held: HashMap::new(),
        })
    }

    async fn may(
        &mut self,
        operation: &'static str,
        key: &str,
        version_id: Option<&str>,
    ) -> Result<bool, ProtocolError> {
        if let Some(known) = self.held.get(operation).filter(|_| !self.per_file) {
            return Ok(*known);
        }
        let may = self
            .person
            .may(operation, self.bucket, Some(key), version_id)
            .await
            .map_err(engine_err)?;
        self.held.insert(operation, may);
        Ok(may)
    }

    async fn sees_lock(&mut self, key: &str) -> Result<bool, ProtocolError> {
        Ok(self.may("GetObjectRetention", key, None).await?
            && self.may("GetObjectLegalHold", key, None).await?)
    }
}

fn mode_name(mode: LockMode) -> &'static str {
    match mode {
        LockMode::Governance => "GOVERNANCE",
        LockMode::Compliance => "COMPLIANCE",
    }
}

fn protection(s: &VersionState, seen: bool) -> S3Protection {
    if !seen || s.lock_unreadable {
        return S3Protection::default();
    }
    let in_force = s
        .retention
        .as_ref()
        .filter(|r| r.until_ms > chrono::Utc::now().timestamp_millis());
    S3Protection {
        known: true,
        mode: in_force.map(|r| mode_name(r.mode).to_string()),
        until_ms: in_force.map(|r| r.until_ms),
        legal_hold: s.legal_hold,
    }
}

/// Why a version that its caller may delete is not deleted.
fn lock_reason(s: &VersionState) -> Option<ErrorReason> {
    let p = protection(s, true);
    if p.legal_hold {
        return Some(reason("legal_hold", []));
    }
    if let (Some(mode), Some(until)) = (p.mode, p.until_ms) {
        return Some(reason(
            "retention",
            [("mode", mode), ("until_ms", until.to_string())],
        ));
    }
    s.lock_unreadable.then(|| reason("lock_unreadable", []))
}

/// Names of people and programs, each looked up once.
pub(super) struct Names<'a> {
    ctx: &'a HandlerContext,
    instance_id: &'a str,
    known: HashMap<String, Option<String>>,
}

impl<'a> Names<'a> {
    pub(super) fn new(ctx: &'a HandlerContext, instance_id: &'a str) -> Self {
        Self {
            ctx,
            instance_id,
            known: HashMap::new(),
        }
    }

    pub(super) fn of(&mut self, subject: &str) -> Result<Option<String>, ProtocolError> {
        if let Some(name) = self.known.get(subject) {
            return Ok(name.clone());
        }
        let name = subject_name(self.ctx, self.instance_id, subject)?;
        self.known.insert(subject.to_string(), name.clone());
        Ok(name)
    }
}

/// The name of `user:<id>` or `key:<api key uid>`; `None` = gone.
pub(super) fn subject_name(
    ctx: &HandlerContext,
    instance_id: &str,
    subject: &str,
) -> Result<Option<String>, ProtocolError> {
    Ok(match subject.split_once(':') {
        Some(("user", id)) => repository::get_user_account_by_id(&ctx.state.db, id)
            .map_err(db_err)?
            .map(|u| {
                if u.display_name.trim().is_empty() {
                    u.username
                } else {
                    u.display_name
                }
            }),
        Some(("key", _)) => repo::s3_key_list(&ctx.state.db, instance_id)
            .map_err(db_err)?
            .into_iter()
            .filter(|k| k.subject() == subject)
            .max_by_key(|k| k.created_at)
            .map(|k| k.name),
        _ => None,
    })
}

/// One line of a listing as S3 gave it.
struct Listed {
    key: String,
    version_id: Option<String>,
    latest: bool,
    size: u64,
    modified_at_ms: i64,
    etag: String,
    deleted: bool,
}

fn url_decoded(text: &str) -> Result<String, ProtocolError> {
    urlencoding::decode(text)
        .map(|s| s.into_owned())
        .map_err(|_| ProtocolError::internal("an S3 answer does not read"))
}

fn time_ms(text: Option<&str>) -> i64 {
    text.and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp_millis())
        .unwrap_or_default()
}

fn listed(x: &Xml) -> Result<Listed, ProtocolError> {
    Ok(Listed {
        key: url_decoded(x.text_of("Key").unwrap_or_default())?,
        version_id: x.text_of("VersionId").map(str::to_string),
        latest: x.is_true("IsLatest"),
        size: x.text_of("Size").and_then(|s| s.parse().ok()).unwrap_or(0),
        modified_at_ms: time_ms(x.text_of("LastModified")),
        etag: x
            .text_of("ETag")
            .unwrap_or_default()
            .trim_matches('"')
            .into(),
        deleted: x.name == "DeleteMarker",
    })
}

fn xml(body: &[u8]) -> Result<Xml, ProtocolError> {
    Xml::parse(body).map_err(db_err)
}

fn folders(x: &Xml) -> Result<Vec<String>, ProtocolError> {
    x.all("CommonPrefixes")
        .filter_map(|p| p.text_of("Prefix"))
        .map(url_decoded)
        .collect()
}

/// The listed lines with what the engine knows about them. A version that is
/// gone meanwhile is left out.
async fn entries(
    ctx: &HandlerContext,
    instance_id: &str,
    person: &Person,
    bucket: &str,
    lines: Vec<Listed>,
) -> Result<Vec<(i64, S3ObjectEntry)>, ProtocolError> {
    let asked = lines
        .iter()
        .map(|l| (l.key.clone(), l.version_id.clone()))
        .collect();
    let states = person.states(bucket, asked).await.map_err(engine_err)?;
    let mut rights = Rights::new(person, bucket).await?;
    let mut names = Names::new(ctx, instance_id);
    let mut out = Vec::with_capacity(lines.len());
    for (l, state) in lines.into_iter().zip(states) {
        let Some(s) = state else { continue };
        // Without a version in the listing the engine answered for the
        // current one: deleted since, it is no longer in the folder.
        if l.version_id.is_none() && s.is_delete_marker {
            continue;
        }
        let seen = rights.sees_lock(&l.key).await?;
        // What a file is comes from its contents.
        let version = l.version_id.as_deref().filter(|_| !l.latest);
        let opens = rights.may("GetObject", &l.key, version).await?;
        let kind = s.class.as_ref().filter(|_| opens).map(kind_to_wire);
        let seq = s.seq;
        let entry = entry(&mut names, l, s, seen)?;
        out.push((seq, S3ObjectEntry { kind, ..entry }));
    }
    Ok(out)
}

fn entry(
    names: &mut Names<'_>,
    l: Listed,
    s: VersionState,
    seen: bool,
) -> Result<S3ObjectEntry, ProtocolError> {
    let deleted = l
        .deleted
        .then(|| -> Result<S3DeletedFile, ProtocolError> {
            Ok(S3DeletedFile {
                by_name: match &s.written_by {
                    Some(by) => names.of(by)?,
                    None => None,
                },
                by: s.written_by.clone(),
                last_version_id: s.hidden.as_ref().map(|h| h.version_id.clone()),
                restorable_until_ms: s.hidden.as_ref().and_then(|h| h.removed_at_ms),
            })
        })
        .transpose()?;
    let shown = s.hidden.as_deref().unwrap_or(&s);
    Ok(S3ObjectEntry {
        protection: protection(shown, seen),
        size: if l.deleted { shown.size } else { l.size },
        key: l.key,
        latest: l.latest,
        modified_at_ms: l.modified_at_ms,
        etag: l.etag,
        removed_at_ms: s.removed_at_ms,
        by_name: match &shown.written_by {
            Some(by) if !shown.is_delete_marker => names.of(by)?,
            _ => None,
        },
        version_id: s.version_id,
        deleted,
        kind: None,
    })
}

pub(super) fn list(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    prefix: &str,
    view: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<S3Payload, ProtocolError> {
    let limit = limit.clamp(1, MAX_KEYS as u32) as usize;
    let with_deleted = match view {
        "current" => false,
        "latest" => true,
        _ => return Err(invalid("view")),
    };
    let person = person(ctx, instance_id, bucket)?;
    let (folders, lines, next_cursor) = block_on(async {
        if with_deleted {
            latest_page(&person, bucket, prefix, cursor, limit).await
        } else {
            current_page(&person, bucket, prefix, cursor, limit).await
        }
    })??;
    let objects = block_on(entries(ctx, instance_id, &person, bucket, lines))??;
    Ok(S3Payload::ObjectListResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        folders,
        objects: objects.into_iter().map(|(_, e)| e).collect(),
        next_cursor,
    })
}

type Page = (Vec<String>, Vec<Listed>, Option<String>);

async fn current_page(
    person: &Person,
    bucket: &str,
    prefix: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<Page, ProtocolError> {
    let mut q = query([
        ("list-type", "2"),
        ("delimiter", "/"),
        ("encoding-type", "url"),
        ("prefix", prefix),
        ("max-keys", &limit.to_string()),
    ]);
    if let Some(c) = cursor {
        q.push(("continuation-token".into(), c.to_string()));
    }
    let call = Unsigned {
        method: "GET",
        bucket,
        query: q,
        ..Default::default()
    };
    let answer = ask(person, "ListObjectsV2", call, String::new()).await?;
    let x = xml(&answer.body)?;
    let lines = x
        .all("Contents")
        .map(listed)
        .map(|l| l.map(|l| Listed { latest: true, ..l }))
        .collect::<Result<_, _>>()?;
    let next = x.text_of("NextContinuationToken").map(str::to_string);
    Ok((folders(&x)?, lines, next))
}

/// What is in the folder now, deleted files included: the latest version of
/// each. S3 has no such listing, so its listing of versions is read and every
/// file's older ones are skipped.
async fn latest_page(
    person: &Person,
    bucket: &str,
    prefix: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<Page, ProtocolError> {
    let (mut dirs, mut lines) = (Vec::new(), Vec::new());
    let mut after = cursor.map(str::to_string);
    for _ in 0..MAX_PAGES {
        let left = limit - dirs.len() - lines.len();
        let mut q = query([
            ("versions", ""),
            ("delimiter", "/"),
            ("encoding-type", "url"),
            ("prefix", prefix),
            ("max-keys", &left.to_string()),
        ]);
        if let Some(a) = &after {
            q.push(("key-marker".into(), a.clone()));
        }
        let call = Unsigned {
            method: "GET",
            bucket,
            query: q,
            ..Default::default()
        };
        let answer = ask(person, "ListObjectVersions", call, String::new()).await?;
        let x = xml(&answer.body)?;
        dirs.extend(folders(&x)?);
        for v in x.children.iter() {
            if v.name == "Version" || v.name == "DeleteMarker" {
                let l = listed(v)?;
                if l.latest {
                    lines.push(l);
                }
            }
        }
        after = x
            .text_of("NextKeyMarker")
            .filter(|_| x.is_true("IsTruncated"))
            .map(url_decoded)
            .transpose()?;
        if after.is_none() || dirs.len() + lines.len() >= limit {
            break;
        }
    }
    // Versions and deletions come as two lists.
    lines.sort_by(|a, b| a.key.cmp(&b.key));
    Ok((dirs, lines, after))
}

/// One page of the versions of a file, newest first.
async fn version_page(
    person: &Person,
    bucket: &str,
    key: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(Vec<Listed>, Option<String>), ProtocolError> {
    let mut q = query([
        ("versions", ""),
        ("encoding-type", "url"),
        ("prefix", key),
        ("max-keys", &limit.to_string()),
    ]);
    if let Some(c) = cursor {
        q.push(("key-marker".into(), key.to_string()));
        q.push(("version-id-marker".into(), c.to_string()));
    }
    let call = Unsigned {
        method: "GET",
        bucket,
        query: q,
        ..Default::default()
    };
    let answer = ask(person, "ListObjectVersions", call, String::new()).await?;
    let x = xml(&answer.body)?;
    let mut lines = Vec::new();
    for v in x.children.iter() {
        if v.name == "Version" || v.name == "DeleteMarker" {
            let l = listed(v)?;
            // The prefix also finds names that go on after this one.
            if l.key == key {
                lines.push(l);
            }
        }
    }
    let more = x.is_true("IsTruncated")
        && x.text_of("NextKeyMarker").map(url_decoded).transpose()? == Some(key.to_string());
    let next = x
        .text_of("NextVersionIdMarker")
        .filter(|_| more)
        .map(str::to_string);
    Ok((lines, next))
}

pub(super) fn versions(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<S3Payload, ProtocolError> {
    let limit = limit.clamp(1, MAX_KEYS as u32) as usize;
    let person = person(ctx, instance_id, bucket)?;
    let (versions, next_cursor) = block_on(async {
        let (lines, next) = version_page(&person, bucket, key, cursor, limit).await?;
        let mut found = entries(ctx, instance_id, &person, bucket, lines).await?;
        found.sort_by_key(|(seq, _)| std::cmp::Reverse(*seq));
        Ok::<_, ProtocolError>((found, next))
    })??;
    if versions.is_empty() && cursor.is_none() {
        return Err(refuse("no_such_key", []));
    }
    Ok(S3Payload::ObjectVersionListResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        versions: versions.into_iter().map(|(_, e)| e).collect(),
        next_cursor,
    })
}

fn version_query(version_id: Option<&str>) -> Vec<(String, String)> {
    version_id
        .map(|v| ("versionId".to_string(), v.to_string()))
        .into_iter()
        .collect()
}

/// A checksum header as the screens show it: in hex, with the number of parts
/// of a sum of sums kept.
fn checksum_hex(value: &str) -> Option<String> {
    use base64::Engine as _;
    let (sum, parts) = match value.split_once('-') {
        Some((s, n)) => (s, format!("-{n}")),
        None => (value, String::new()),
    };
    let raw = base64::engine::general_purpose::STANDARD.decode(sum).ok()?;
    Some(format!("{}{parts}", hex::encode(raw)))
}

/// `expiry-date="Fri, 21 Dec 2026 00:00:00 GMT", rule-id="old"`.
fn expiry(header: &str) -> (Option<i64>, Option<String>) {
    let part = |name: &str| {
        let rest = header.split_once(&format!("{name}=\""))?.1;
        rest.split_once('"').map(|(v, _)| v.to_string())
    };
    let at = part("expiry-date")
        .and_then(|d| chrono::DateTime::parse_from_rfc2822(&d).ok())
        .map(|d| d.timestamp_millis());
    let rule = part("rule-id").map(|r| {
        urlencoding::decode(&r)
            .map(|d| d.into_owned())
            .unwrap_or(r.clone())
    });
    (at, rule)
}

pub(super) fn head(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    source_version: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id, bucket)?;
    let object = block_on(async {
        match source_version {
            Some(write) => written(ctx, instance_id, &person, bucket, key, write).await,
            None => detail(ctx, instance_id, &person, bucket, key, version_id).await,
        }
    })??;
    Ok(S3Payload::ObjectHeadResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        object,
    })
}

/// The state of one version, `None` for the current one.
async fn state_of(
    person: &Person,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
) -> Result<Option<VersionState>, ProtocolError> {
    let asked = vec![(key.to_string(), version_id.map(str::to_string))];
    let mut found = match person.states(bucket, asked).await {
        Err(tentaflow_s3::Error::NoSuchBucket) => return Err(refuse("no_such_bucket", [])),
        other => other.map_err(engine_err)?,
    };
    Ok(found.pop().flatten())
}

/// [`detail`] of the version that one write made, wherever it stands by now.
async fn written(
    ctx: &HandlerContext,
    instance_id: &str,
    person: &Person,
    bucket: &str,
    key: &str,
    write: &str,
) -> Result<S3ObjectDetail, ProtocolError> {
    let find = || async {
        match person.version_written(bucket, key, write).await {
            Err(tentaflow_s3::Error::NoSuchBucket) => Err(refuse("no_such_bucket", [])),
            other => other.map_err(engine_err),
        }
    };
    let found = find().await?;
    let asked = match &found {
        // Whoever reads the file need not have the right to read versions.
        Some((_, true)) => None,
        Some((version_id, false)) => Some(version_id.as_str()),
        // Names no version: the refusal is the one this person gets for any
        // version that is not there.
        None => Some(write),
    };
    let object = detail(ctx, instance_id, person, bucket, key, asked).await?;
    // The file may have been written anew while it was read, and a bucket
    // without versions gives the new one the same version id.
    match find().await? {
        None => Err(refuse("no_such_version", [])),
        Some((version_id, _))
            if version_id == object.entry.version_id
                && object
                    .catalogue
                    .as_ref()
                    .is_some_and(|c| c.source_version == write) =>
        {
            Ok(object)
        }
        Some(_) => Err(refuse("object_changed", [])),
    }
}

async fn detail(
    ctx: &HandlerContext,
    instance_id: &str,
    person: &Person,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
) -> Result<S3ObjectDetail, ProtocolError> {
    let call = Unsigned {
        method: "HEAD",
        bucket,
        key: Some(key),
        query: version_query(version_id),
        headers: vec![("x-amz-checksum-mode".into(), "ENABLED".into())],
        ..Default::default()
    };
    let mut names = Names::new(ctx, instance_id);
    let answer = match person.send(call, String::new()).await.map_err(engine_err)? {
        Ok(a) => a,
        Err(r) => {
            // Of a deleted file only its versions are left, for whoever may
            // list them.
            let lists = r.delete_marker
                && person
                    .may_list_versions(bucket, key)
                    .await
                    .map_err(engine_err)?;
            let state = match lists {
                true => state_of(person, bucket, key, version_id).await?,
                false => None,
            };
            let Some(s) = state.filter(|s| s.is_delete_marker) else {
                let mut why = refused(&r, "HeadObject");
                if why.code == "no_such_key" {
                    // A refusal of HEAD has no text: find out what is missing.
                    state_of(person, bucket, key, None).await?;
                    if version_id.is_some() {
                        why = reason("no_such_version", []);
                    }
                }
                return Err(error_of(why));
            };
            let seen = Rights::new(person, bucket).await?.sees_lock(key).await?;
            let line = Listed {
                key: key.to_string(),
                version_id: Some(s.version_id.clone()),
                latest: s.is_latest,
                size: 0,
                modified_at_ms: s.last_modified_ms,
                etag: String::new(),
                deleted: true,
            };
            return Ok(S3ObjectDetail {
                entry: entry(&mut names, line, s, seen)?,
                ..Default::default()
            });
        }
    };
    let shown = answer.header("x-amz-version-id");
    let s = state_of(person, bucket, key, shown.as_deref().or(version_id))
        .await?
        .ok_or_else(|| refuse("no_such_version", []))?;
    let seen = Rights::new(person, bucket).await?.sees_lock(key).await?;
    let tags_call = Unsigned {
        method: "GET",
        bucket,
        key: Some(key),
        query: [
            query([("tagging", "")]),
            version_query(Some(s.version_id.as_str())),
        ]
        .concat(),
        ..Default::default()
    };
    let tags = match person
        .send(tags_call, String::new())
        .await
        .map_err(engine_err)?
    {
        Ok(a) => Some(tags_of(&xml(&a.body)?)),
        Err(_) => None,
    };
    let checksum = answer
        .headers_below("x-amz-checksum-")
        .into_iter()
        .find(|(name, _)| name != "type");
    let (expires_at_ms, expiry_rule) = answer
        .header("x-amz-expiration")
        .map(|h| expiry(&h))
        .unwrap_or_default();
    let line = Listed {
        key: key.to_string(),
        version_id: Some(s.version_id.clone()),
        latest: s.is_latest,
        size: s.size,
        modified_at_ms: s.last_modified_ms,
        etag: answer
            .header("etag")
            .unwrap_or_default()
            .trim_matches('"')
            .into(),
        deleted: false,
    };
    let metadata = s.meta.iter().map(|(name, value)| S3Pair {
        name: name.clone(),
        value: value.clone(),
    });
    let metadata = metadata.collect();
    let (kind, sha256) = (s.class.as_ref().map(kind_to_wire), s.sha256.clone());
    let settings = person.settings(bucket).await.map_err(engine_err)?;
    let fields = settings.iter().flat_map(|(_, c)| c.fields());
    let fields = fields.map(|f| field_to_wire(&f)).collect();
    let catalogue = match (settings, &s.object_id, &s.write_id) {
        (Some((bucket_id, _)), Some(object), Some(write)) => Some(S3CatalogueKey {
            bucket_id,
            native_id: app::governance::native_id(object, key),
            source_version: write.clone(),
        }),
        _ => None,
    };
    let keeping = person.kept(bucket, key, &s.version_id).await;
    let keeping = keeping.map_err(engine_err)?;
    let entry = entry(&mut names, line, s, seen)?;
    Ok(S3ObjectDetail {
        entry: S3ObjectEntry { kind, ..entry },
        content_type: answer.header("content-type"),
        cache_control: answer.header("cache-control"),
        content_disposition: answer.header("content-disposition"),
        content_encoding: answer.header("content-encoding"),
        content_language: answer.header("content-language"),
        metadata,
        tags,
        checksum_hex: checksum.as_ref().and_then(|(_, v)| checksum_hex(v)),
        checksum_algorithm: checksum.map(|(name, _)| name.to_uppercase()),
        checksum_type: answer.header("x-amz-checksum-type"),
        sha256,
        fields,
        encryption: answer.header("x-amz-server-side-encryption"),
        expires_at_ms,
        expiry_rule,
        catalogue,
        keeping: keeping.as_ref().map(super::keeping::file_to_wire),
    })
}

fn tags_of(x: &Xml) -> Vec<S3Pair> {
    x.all("TagSet")
        .flat_map(|s| s.all("Tag"))
        .map(|t| S3Pair {
            name: t.text_of("Key").unwrap_or_default().into(),
            value: t.text_of("Value").unwrap_or_default().into(),
        })
        .collect()
}

/// `attachment; ...` with the name for old browsers and the real one.
fn attachment(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '/' => '_',
            c if c.is_ascii_graphic() || c == ' ' => c,
            _ => '_',
        })
        .collect();
    format!(
        "attachment; filename=\"{plain}\"; filename*=UTF-8''{}",
        urlencoding::encode(name)
    )
}

/// An origin as browsers send it: one page, never a pattern for many.
fn valid_origin(origin: &str) -> bool {
    !origin.contains('*')
        && url::Url::parse(origin).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https") && u.origin().ascii_serialization() == origin
        })
}

/// A link answers the pages of `origin` only when the instance knows that
/// address (audit N5): the page of the console this session runs in, as the
/// browser named it when it opened the socket, or the address of one of the
/// instance's hosts. A request another node passed on was checked there,
/// against the page that node serves.
pub(super) fn require_known_origin(
    ctx: &HandlerContext,
    instance_id: &str,
    origin: &str,
) -> Result<(), ProtocolError> {
    if !valid_origin(origin) {
        return Err(invalid("origin"));
    }
    if !ctx.origin.is_local() || ctx.state.page_origin.get().is_some_and(|p| p == origin) {
        return Ok(());
    }
    for node in &repo::s3_instance_nodes(&ctx.state.db, instance_id).map_err(db_err)? {
        let Some(s) = app::node_settings(&ctx.state.db, instance_id, node).map_err(db_err)? else {
            continue;
        };
        let name = super::super::app_route::node_display_name(ctx, node);
        let base = app::console::public_base(&s, &format!("https://{}", s.bind), &name);
        if url::Url::parse(&base).is_ok_and(|u| u.origin().ascii_serialization() == origin) {
            return Ok(());
        }
    }
    Err(invalid("origin"))
}

/// Refuses a name the files of the bucket do not have before a file is sent
/// under it; the service would do so only once it comes.
fn check_name(instance_id: &str, bucket: &str, key: &str) -> Result<(), ProtocolError> {
    /// How many of the right values the answer names.
    const NAMED: usize = 10;
    let run = app::running(instance_id).ok_or_else(|| not_running(instance_id))?;
    let cfg = block_on(run.engine.bucket_config(bucket))?.map_err(engine_err)?;
    cfg.check_name(key).map_err(|e| match e {
        tentaflow_s3::Error::NameRefused(b) => {
            let mut values: Vec<&str> = b.part.values.iter().map(String::as_str).collect();
            if values.len() > NAMED {
                values.splice(NAMED.., ["…"]);
            }
            let values = values.join(", ");
            refuse(
                "name_refused",
                [
                    ("name", b.name),
                    ("part", b.part.label),
                    ("values", values),
                    ("example", b.example),
                ],
            )
        }
        e => engine_err(e),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn presign(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    operation: &str,
    version_id: Option<&str>,
    upload_id: Option<&str>,
    part_numbers: &[u32],
    content_type: Option<&str>,
    download_name: Option<&str>,
    ttl_secs: u32,
    origin: Option<&str>,
    only_new: bool,
    expected_etag: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    if key.is_empty() {
        return Err(invalid("key"));
    }
    if ttl_secs == 0 || ttl_secs > MAX_LINK_SECS {
        return Err(refuse(
            "link_too_long",
            [("max_secs", MAX_LINK_SECS.to_string())],
        ));
    }
    if origin.is_some_and(|o| !valid_origin(o)) {
        return Err(invalid("origin"));
    }
    let (method, action) = match operation {
        "download" => ("GET", "GetObject"),
        "upload" => ("PUT", "PutObject"),
        "upload_start" => ("POST", "CreateMultipartUpload"),
        "upload_part" => ("PUT", "UploadPart"),
        "upload_complete" => ("POST", "CompleteMultipartUpload"),
        "upload_abort" => ("DELETE", "AbortMultipartUpload"),
        _ => return Err(invalid("operation")),
    };
    let mut q = Vec::new();
    if operation == "download" {
        q = version_query(version_id);
        if let Some(name) = download_name {
            q.push(("response-content-disposition".into(), attachment(name)));
        }
    }
    if operation == "upload_start" {
        q.push(("uploads".into(), String::new()));
    }
    let in_parts = matches!(
        operation,
        "upload_part" | "upload_complete" | "upload_abort"
    );
    if in_parts {
        let id = upload_id
            .filter(|u| !u.is_empty())
            .ok_or_else(|| invalid("upload_id"))?;
        q.push(("uploadId".into(), id.to_string()));
    }
    let parts: Vec<Option<u32>> = match operation {
        "upload_part" => {
            if part_numbers.is_empty() || part_numbers.iter().any(|n| !(1..=10_000).contains(n)) {
                return Err(invalid("part_numbers"));
            }
            if part_numbers.len() > MAX_KEYS {
                return Err(refuse("too_many", [("limit", MAX_KEYS.to_string())]));
            }
            part_numbers.iter().copied().map(Some).collect()
        }
        _ => vec![None],
    };
    if let Some(o) = origin {
        q.push((LINK_ORIGIN.into(), o.to_string()));
    }
    let mut headers: Vec<(String, String)> = content_type
        .filter(|_| matches!(operation, "upload" | "upload_start"))
        .map(|t| ("content-type".to_string(), t.to_string()))
        .into_iter()
        .collect();
    if headers
        .iter()
        .any(|(_, v)| !v.is_ascii() || v.contains(['\r', '\n']))
    {
        return Err(invalid("content_type"));
    }
    // The two requests that put a file under its name.
    let writes = matches!(operation, "upload" | "upload_complete");
    if only_new {
        if !writes {
            return Err(invalid("only_new"));
        }
        headers.push(("if-none-match".into(), "*".into()));
    }
    if let Some(etag) = expected_etag {
        let etag = bare_etag(etag).filter(|_| writes && !only_new);
        let etag = etag.ok_or_else(|| invalid("expected_etag"))?;
        headers.push(("if-match".into(), format!("\"{etag}\"")));
    }

    let person = person(ctx, instance_id, bucket)?;
    block_on(async {
        if operation == "download" {
            // Also says when there is nothing to download.
            let call = Unsigned {
                method: "HEAD",
                bucket,
                key: Some(key),
                query: version_query(version_id),
                ..Default::default()
            };
            match person.send(call, String::new()).await.map_err(engine_err)? {
                Ok(_) => Ok(()),
                Err(r) => Err(error_of(refused(&r, action))),
            }
        } else {
            match person.may(action, bucket, Some(key), None).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(refuse("access_denied", [("operation", action.to_string())])),
                Err(e) => Err(engine_err(e)),
            }
        }
    })??;
    if matches!(operation, "upload" | "upload_start") {
        check_name(instance_id, bucket, key)?;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let links = parts
        .into_iter()
        .map(|part_number| {
            let mut query = q.clone();
            if let Some(n) = part_number {
                query.push(("partNumber".into(), n.to_string()));
            }
            let call = Unsigned {
                method,
                bucket,
                key: Some(key),
                query,
                headers: headers.clone(),
                ..Default::default()
            };
            Ok(S3Link {
                url: S3Secret::new(person.link(call, now, ttl_secs).map_err(engine_err)?),
                method: method.to_string(),
                headers: headers
                    .iter()
                    .map(|(name, value)| S3Pair {
                        name: name.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                part_number,
            })
        })
        .collect::<Result<Vec<_>, ProtocolError>>()?;
    let expires_at_ms = now + i64::from(ttl_secs) * 1000;
    // Every link is written down, with the page it answers (audit N5), but
    // the console's own look at a picture: a download without a file name,
    // for a page the instance knows, that lives no longer than
    // [`PREVIEW_SECS`].
    let preview = operation == "download"
        && origin.is_some()
        && download_name.is_none()
        && ttl_secs <= PREVIEW_SECS;
    if !preview {
        audit(
            ctx,
            instance_id,
            bucket,
            Some(key),
            "s3.link.create",
            serde_json::json!({
                "operation": operation,
                "version_id": version_id,
                "expires_at_ms": expires_at_ms,
                "origin": origin,
            }),
        )?;
    }
    Ok(S3Payload::ObjectPresignResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        links,
        expires_at_ms,
    })
}

/// An entry of the main audit log about a file, named as the engine names it.
pub(super) fn audit(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: Option<&str>,
    action: &str,
    details: serde_json::Value,
) -> Result<(), ProtocolError> {
    let resource = match key {
        Some(k) => format!("s3_object:{bucket}/{k}"),
        None => format!("s3_bucket:{bucket}"),
    };
    repository::log_audit(
        &ctx.state.db,
        Some(user_id(ctx)?),
        Some(instance_id),
        action,
        Some(&resource),
        Some(&details.to_string()),
        None,
        Some(&app::local_node_id()),
    )
    .map(|_| ())
    .map_err(db_err)
}

/// Records that a deletion for good, the removal of a hold or a weaker
/// retention was refused, and passes the refusal on.
fn refusal(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: Option<&str>,
    request: &str,
    e: ProtocolError,
) -> ProtocolError {
    let why = e.reason.as_ref();
    let details = serde_json::json!({
        "request": request,
        "reason": why.map(|r| r.code.as_str()),
        "params": why.map(|r| &r.params),
    });
    match audit(ctx, instance_id, bucket, key, "s3.object.refused", details) {
        Ok(()) => e,
        Err(unwritten) => unwritten,
    }
}

/// Deletes up to a thousand named versions (or, without a version, files) as
/// one S3 request. The answer has a line for each in their order: the new
/// deletion's version, or the S3 code of the refusal.
async fn delete_some(
    person: &Person,
    bucket: &str,
    items: &[(String, Option<String>)],
    bypass: bool,
    expected: Expected,
) -> Result<Vec<Result<Option<String>, String>>, ProtocolError> {
    let mut body = String::from("<Delete>");
    for (key, version_id) in items {
        body.push_str(&format!("<Object><Key>{}</Key>", escape(key)));
        if let Some(v) = version_id {
            body.push_str(&format!("<VersionId>{}</VersionId>", escape(v)));
        }
        body.push_str("</Object>");
    }
    body.push_str("</Delete>");
    let headers = bypass
        .then(|| {
            (
                "x-amz-bypass-governance-retention".to_string(),
                "true".to_string(),
            )
        })
        .into_iter()
        .collect();
    let call = Unsigned {
        method: "POST",
        bucket,
        query: query([("delete", "")]),
        headers,
        ..Default::default()
    };
    let answer = ask_if(person, "DeleteObjects", call, body, Some(expected)).await?;
    let x = xml(&answer.body)?;
    let id = |n: &Xml| {
        (
            n.text_of("Key").unwrap_or_default().to_string(),
            n.text_of("VersionId").map(str::to_string),
        )
    };
    let mut done: HashMap<_, _> = x
        .all("Deleted")
        .map(|d| {
            let marker = d.text_of("DeleteMarkerVersionId").map(str::to_string);
            (id(d), Ok(marker))
        })
        .chain(x.all("Error").map(|e| {
            let code = e.text_of("Code").unwrap_or("InternalError").to_string();
            (id(e), Err(code))
        }))
        .collect();
    Ok(items
        .iter()
        .map(|item| {
            done.remove(item)
                .unwrap_or_else(|| Err("InternalError".into()))
        })
        .collect())
}

fn code_reason(code: &str) -> ErrorReason {
    let r = Refused {
        status: 0,
        code: code.to_string(),
        delete_marker: false,
    };
    refused(&r, "DeleteObject")
}

/// The files the person saw under some of the `keys`.
fn expected_files(keys: &[String], seen: &[S3ExpectedFile]) -> Result<Expected, ProtocolError> {
    let wrong = || invalid("expected");
    let mut out = Expected::default();
    for f in seen {
        let etag = match &f.etag {
            Some(e) => Some(bare_etag(e).ok_or_else(wrong)?),
            None => None,
        };
        let says = etag.is_some() || f.version_id.is_some();
        if !says || keys.binary_search(&f.key).is_err() {
            return Err(wrong());
        }
        let file = Expects::File {
            version_id: f.version_id.clone(),
            etag,
        };
        if out.each.insert((f.key.clone(), None), file).is_some() {
            return Err(wrong());
        }
    }
    Ok(out)
}

pub(super) fn delete(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    keys: &[String],
    permanent: bool,
    expected: &[S3ExpectedFile],
) -> Result<S3Payload, ProtocolError> {
    if keys.is_empty() || keys.iter().any(String::is_empty) {
        return Err(invalid("keys"));
    }
    if keys.len() > MAX_KEYS {
        return Err(refuse("too_many", [("limit", MAX_KEYS.to_string())]));
    }
    let mut keys = keys.to_vec();
    keys.sort();
    keys.dedup();
    let seen = expected_files(&keys, expected)?;
    let person = person(ctx, instance_id, bucket)?;
    // Who may delete none of the files is told nothing about the bucket. Of
    // the others the service answers for each file.
    let may = block_on(async {
        let mut rights = Rights::new(&person, bucket).await?;
        for key in &keys {
            if rights.may("DeleteObject", key, None).await? {
                return Ok(true);
            }
        }
        Ok::<_, ProtocolError>(false)
    })??;
    if !may {
        return Err(error_of(no_delete()));
    }
    let settings = block_on(person.settings(bucket))?.map_err(engine_err)?;
    let Some((_, settings)) = settings else {
        return Err(refuse("no_such_bucket", []));
    };
    let for_good = settings.versioning != Versioning::Enabled;
    if for_good && !permanent {
        return Err(refusal(
            ctx,
            instance_id,
            bucket,
            None,
            "delete",
            refuse("delete_is_permanent", []),
        ));
    }
    if for_good {
        audit(
            ctx,
            instance_id,
            bucket,
            None,
            "s3.object.purge",
            serde_json::json!({"keys": keys}),
        )?;
    }
    let items: Vec<_> = keys.into_iter().map(|k| (k, None)).collect();
    let done = block_on(delete_some(&person, bucket, &items, false, seen))??;
    let results: Vec<_> = items
        .into_iter()
        .zip(done)
        .map(|((key, _), r)| S3DeleteResult {
            key,
            marker_version_id: r.as_ref().ok().cloned().flatten(),
            error: r.err().map(|code| code_reason(&code)),
        })
        .collect();
    if for_good {
        let failed: Vec<_> = results
            .iter()
            .filter_map(|r| Some((&r.key, &r.error.as_ref()?.code)))
            .collect();
        audit(
            ctx,
            instance_id,
            bucket,
            None,
            "s3.object.purge_done",
            serde_json::json!({"removed": results.len() - failed.len(), "refused": failed}),
        )?;
    }
    Ok(S3Payload::ObjectDeleteResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        results,
    })
}

/// Runs work that must finish once it began, and waits for it only as long as
/// the console does. `None` = it goes on.
fn finish<T: Send + 'static>(
    what: &'static str,
    within: Duration,
    work: impl std::future::Future<Output = Result<T, ProtocolError>> + Send + 'static,
) -> Result<Option<T>, ProtocolError> {
    block_on(async move {
        let mut task = tokio::spawn(work);
        match tokio::time::timeout(within, &mut task).await {
            Ok(Ok(done)) => done.map(Some),
            Ok(Err(e)) => {
                tracing::error!("s3 console: {what}: {e}");
                Err(ProtocolError::internal("the work ended early"))
            }
            Err(_) => {
                tokio::spawn(async move {
                    match task.await {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => tracing::warn!("s3 console: {what}: {}", e.message),
                        Err(e) => tracing::error!("s3 console: {what}: {e}"),
                    }
                });
                Ok(None)
            }
        }
    })?
}

pub(super) fn restore(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id, bucket)?;
    let (b, k, v) = (
        bucket.to_string(),
        key.to_string(),
        version_id.map(str::to_string),
    );
    let current = finish("restore", ANSWER_WITHIN, async move {
        match v {
            Some(v) => make_current(&person, &b, &k, &v, &[]).await,
            None => undelete(&person, &b, &k).await,
        }
    })?;
    Ok(S3Payload::ObjectRestoreResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        done: current.is_some(),
        version_id: current,
    })
}

/// Takes away the deletion that hides the file. Nothing is copied, so it needs
/// no room and takes no time. It is a version, and whoever writes in a folder
/// may delete files there but no versions: they bring the file back as S3 lets
/// them, by writing its last version again.
async fn undelete(person: &Person, bucket: &str, key: &str) -> Result<String, ProtocolError> {
    let may = person.may_list_versions(bucket, key).await;
    if !may.map_err(engine_err)? {
        return Err(refuse(
            "access_denied",
            [("operation", "ListObjectVersions".to_string())],
        ));
    }
    loop {
        let Some(s) = state_of(person, bucket, key, None).await? else {
            return Err(refuse("no_such_key", []));
        };
        if !s.is_delete_marker {
            // Restored or written again already, perhaps by somebody else.
            return Ok(s.version_id);
        }
        let Some(hidden) = &s.hidden else {
            return Err(refuse("nothing_to_restore", []));
        };
        let marker = Some(s.version_id.as_str());
        let takes_away = person.may("DeleteObject", bucket, Some(key), marker).await;
        if !takes_away.map_err(engine_err)? {
            // Only over the deletion, never over what somebody else has
            // brought back or written since.
            let over_nothing = [("if-none-match", "*")];
            match make_current(person, bucket, key, &hidden.version_id, &over_nothing).await {
                Err(e)
                    if e.reason
                        .as_ref()
                        .is_some_and(|r| r.code == "object_changed") => {}
                done => return done,
            }
        }
        let call = Unsigned {
            method: "DELETE",
            bucket,
            key: Some(key),
            query: version_query(Some(&s.version_id)),
            ..Default::default()
        };
        ask(person, "DeleteObject", call, String::new()).await?;
    }
}

/// Makes an older version the current one, as S3 does it: by copying it over
/// the file, under the conditions in `headers`. The older version stays.
async fn make_current(
    person: &Person,
    bucket: &str,
    key: &str,
    version_id: &str,
    headers: &[(&str, &str)],
) -> Result<String, ProtocolError> {
    let may = person
        .may("PutObject", bucket, Some(key), None)
        .await
        .map_err(engine_err)?;
    if !may {
        return Err(refuse(
            "access_denied",
            [("operation", "PutObject".to_string())],
        ));
    }
    let settings = person.settings(bucket).await;
    // Without versions the copy would replace what is there for good.
    match settings.map_err(engine_err)? {
        None => return Err(refuse("no_such_bucket", [])),
        Some((_, c)) if c.versioning != Versioning::Enabled => {
            return Err(refuse("versions_off", []))
        }
        Some(_) => {}
    }
    let path: Vec<_> = key.split('/').map(urlencoding::encode).collect();
    let source = format!(
        "/{bucket}/{}?versionId={}",
        path.join("/"),
        urlencoding::encode(version_id)
    );
    let conditions = headers.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    let call = Unsigned {
        method: "PUT",
        bucket,
        key: Some(key),
        headers: [("x-amz-copy-source".to_string(), source)]
            .into_iter()
            .chain(conditions)
            .collect(),
        ..Default::default()
    };
    let answer = ask(person, "PutObject", call, String::new()).await?;
    answer
        .header("x-amz-version-id")
        .ok_or_else(|| ProtocolError::internal("the copy has no version"))
}

/// What a deletion for good does.
struct Purge {
    person: Person,
    bucket: String,
    key: String,
    /// The versions asked for, oldest first; `all` = every one there is.
    found: Vec<VersionState>,
    all: bool,
    bypass: bool,
    /// The person was told about exactly these versions.
    planned: bool,
}

#[derive(Debug, Clone, Default)]
struct Purged {
    /// Versions with contents.
    removed: u64,
    markers: u64,
    bytes: u64,
    kept: Vec<S3KeptVersion>,
}

impl Purged {
    fn count(&mut self, s: &VersionState) {
        if s.is_delete_marker {
            self.markers += 1;
        } else {
            self.removed += 1;
            self.bytes += s.size;
        }
    }

    fn keep(&mut self, s: &VersionState, why: ErrorReason) {
        self.kept.push(S3KeptVersion {
            version_id: s.version_id.clone(),
            reason: why,
        });
    }
}

/// Whether something is gone already.
struct Begun {
    yes: bool,
    /// The versions the person was told about, until something is gone by our
    /// own hand: the store begins only if the file has them still. Versions
    /// that came later are not deleted anyway.
    counted: Option<VersionSet>,
}

impl Begun {
    const YES: Self = Self {
        yes: true,
        counted: None,
    };
}

fn no_delete() -> ErrorReason {
    reason("access_denied", [("operation", "DeleteObject".to_string())])
}

/// Only somebody who may delete the file for good is told how that went, or
/// would go.
async fn may_purge(
    person: &Person,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
) -> Result<(), ProtocolError> {
    let vid = version_id.or(Some("null"));
    let may = person.may("DeleteObject", bucket, Some(key), vid).await;
    if may.map_err(engine_err)? {
        return Ok(());
    }
    Err(error_of(no_delete()))
}

impl Purge {
    /// The versions the person sees, oldest first.
    async fn find(
        person: &Person,
        bucket: &str,
        key: &str,
        version_ids: &[String],
    ) -> Result<Vec<VersionState>, ProtocolError> {
        let mut asked: Vec<_> = version_ids.to_vec();
        let mut cursor = None;
        while version_ids.is_empty() {
            let (lines, next) =
                version_page(person, bucket, key, cursor.as_deref(), MAX_KEYS).await?;
            asked.extend(lines.into_iter().filter_map(|l| l.version_id));
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        asked.sort();
        asked.dedup();
        let asked = asked
            .into_iter()
            .map(|v| (key.to_string(), Some(v)))
            .collect();
        let found = person.states(bucket, asked).await;
        let mut found: Vec<_> = found.map_err(engine_err)?.into_iter().flatten().collect();
        found.sort_by_key(|s| s.seq);
        Ok(found)
    }

    /// One name for the versions a person is told about. What protects them
    /// is not a part of it: it is asked about when they go.
    async fn plan(&self) -> Result<String, ProtocolError> {
        use sha2::{Digest, Sha256};
        let settings = self.person.settings(&self.bucket);
        let Some((bucket_id, _)) = settings.await.map_err(engine_err)? else {
            return Err(refuse("no_such_bucket", []));
        };
        let mut h = Sha256::new();
        for part in [&bucket_id, &self.key] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
        h.update([u8::from(self.all)]);
        for s in &self.found {
            h.update(s.seq.to_be_bytes());
        }
        Ok(hex::encode(&h.finalize()[..16]))
    }

    /// The deletion that hides the file.
    fn hiding(&self) -> Option<&VersionState> {
        let newest = self.found.last().filter(|_| self.all);
        newest.filter(|s| s.is_latest && s.is_delete_marker)
    }

    /// The version everybody sees, when others would come into view after it.
    fn shown(&self) -> Option<&VersionState> {
        let newest = self.found.last().filter(|_| self.all);
        newest.filter(|s| s.is_latest && !s.is_delete_marker && self.found.len() > 1)
    }

    /// Whether the file can be deleted first, as by anybody: an older version
    /// then never comes back into view.
    async fn may_hide(&self) -> Result<bool, ProtocolError> {
        let (person, bucket) = (&self.person, self.bucket.as_str());
        let settings = person.settings(bucket).await;
        let versions = settings
            .map_err(engine_err)?
            .is_some_and(|(_, c)| c.versioning == Versioning::Enabled);
        let key = Some(self.key.as_str());
        Ok(versions
            && person
                .may("DeleteObject", bucket, key, None)
                .await
                .map_err(engine_err)?)
    }

    /// The versions in the order they go. The second part goes only when
    /// nothing of the first stays: it is the deletion that hides the rest,
    /// or the version in front of it when that cannot be `hidden` first.
    fn order(&self, hidden: bool) -> (&[VersionState], &[VersionState]) {
        let waits = self.hiding().is_some() || (self.shown().is_some() && !hidden);
        self.found.split_at(self.found.len() - usize::from(waits))
    }

    /// Why a version would stay, if it would.
    async fn would_stay(
        &self,
        rights: &mut Rights<'_>,
        s: &VersionState,
    ) -> Result<Option<ErrorReason>, ProtocolError> {
        let vid = Some(s.version_id.as_str());
        if !rights.may("DeleteObject", &self.key, vid).await? {
            return Ok(Some(no_delete()));
        }
        let passes = self.bypass
            && !s.legal_hold
            && !s.lock_unreadable
            && s.retention
                .as_ref()
                .is_some_and(|r| r.mode == LockMode::Governance)
            && rights
                .may("BypassGovernanceRetention", &self.key, None)
                .await?;
        Ok(lock_reason(s).filter(|_| !passes))
    }

    /// What [`Self::run`] would do now.
    async fn rehearse(&self) -> Result<Purged, ProtocolError> {
        let mut out = Purged::default();
        let mut rights = Rights::new(&self.person, &self.bucket).await?;
        let hidden = self.shown().is_some() && self.may_hide().await?;
        let (first, last) = self.order(hidden);
        for s in first {
            match self.would_stay(&mut rights, s).await? {
                Some(why) => out.keep(s, why),
                None => out.count(s),
            }
        }
        if !out.kept.is_empty() {
            self.stays_too(&mut out, last);
            return Ok(out);
        }
        for s in last {
            match self.would_stay(&mut rights, s).await? {
                Some(why) => out.keep(s, why),
                None => out.count(s),
            }
        }
        Ok(out)
    }

    /// Names the version that stays only because others do: the file could
    /// not be deleted before it. A deletion that stays needs no reason.
    fn stays_too(&self, out: &mut Purged, last: &[VersionState]) {
        for s in last.iter().filter(|s| !s.is_delete_marker) {
            out.keep(s, no_delete());
        }
    }

    /// Deletes these versions, a request for each thousand. Nothing is said
    /// to be refused once something is gone: the versions that stay are
    /// named instead, with the reason.
    async fn delete(
        &self,
        out: &Mutex<Purged>,
        some: &[VersionState],
        begun: &mut Begun,
    ) -> Result<(), ProtocolError> {
        let mut left = some;
        let failed = loop {
            if left.is_empty() {
                return Ok(());
            }
            let (now, later) = left.split_at(left.len().min(MAX_KEYS));
            let items: Vec<_> = now
                .iter()
                .map(|s| (self.key.clone(), Some(s.version_id.clone())))
                .collect();
            // A `null` version may have been written anew.
            let writes = now.iter().map(|s| Expects::Write(s.seq));
            let expected = Expected {
                each: items.iter().cloned().zip(writes).collect(),
                versions: begun.counted.clone(),
            };
            let (person, bucket) = (&self.person, &self.bucket);
            let done = match delete_some(person, bucket, &items, self.bypass, expected).await {
                Ok(done) => done,
                Err(e) => break e,
            };
            for (s, r) in now.iter().zip(done) {
                match r {
                    Ok(_) => {
                        *begun = Begun::YES;
                        out.lock().count(s);
                    }
                    Err(code) => {
                        let why = self.why_kept(s, &code).await;
                        out.lock().keep(s, why);
                    }
                }
            }
            left = later;
        };
        if !begun.yes {
            return Err(failed);
        }
        let why = failed.reason.unwrap_or_else(|| reason("internal", []));
        for s in left {
            out.lock().keep(s, why.clone());
        }
        Ok(())
    }

    /// S3 refuses a locked version like one the person has no right to.
    async fn why_kept(&self, s: &VersionState, code: &str) -> ErrorReason {
        let why = code_reason(code);
        let vid = Some(s.version_id.as_str());
        let (person, bucket, key) = (&self.person, &self.bucket, &self.key);
        if code != "AccessDenied" || may_purge(person, bucket, key, vid).await.is_err() {
            return why;
        }
        let now = state_of(person, bucket, key, vid).await.ok().flatten();
        now.as_ref().and_then(lock_reason).unwrap_or(why)
    }

    /// The file is deleted first, as by anybody, then its versions go, oldest
    /// first, and the deletion itself only when nothing is left for it to
    /// hide.
    async fn run(&self, out: &Mutex<Purged>) -> Result<(), ProtocolError> {
        let mut begun = Begun {
            yes: false,
            counted: self.planned.then(|| VersionSet {
                key: self.key.clone(),
                seqs: self.found.iter().map(|s| s.seq).collect(),
                all: self.all,
            }),
        };
        let mut own = None;
        if self.shown().is_some() && self.may_hide().await? {
            let file = [(self.key.clone(), None)];
            let expected = Expected {
                versions: begun.counted,
                ..Default::default()
            };
            let done = delete_some(&self.person, &self.bucket, &file, false, expected).await?;
            own = match done.into_iter().next() {
                Some(Ok(Some(version_id))) => Some(version_id),
                Some(Err(code)) => return Err(error_of(code_reason(&code))),
                _ => return Err(ProtocolError::internal("the deletion has no version")),
            };
            begun = Begun::YES;
        }
        let (first, last) = self.order(own.is_some());
        self.delete(out, first, &mut begun).await?;
        if !out.lock().kept.is_empty() {
            self.stays_too(&mut out.lock(), last);
            return Ok(());
        }
        if own.is_some() {
            // Not there when the person asked, so not counted either.
            let own = [(self.key.clone(), own)];
            let none = Expected::default();
            match delete_some(&self.person, &self.bucket, &own, false, none).await {
                Ok(done) if done.iter().all(Result::is_ok) => {}
                _ => tracing::warn!("s3 {}: an empty deletion mark stays", self.bucket),
            }
        }
        self.delete(out, last, &mut begun).await
    }
}

/// A deletion for good that may go on without the console.
struct Work {
    instance_id: String,
    bucket: String,
    key: String,
    so_far: Arc<Mutex<Purged>>,
    /// When it ended, and why when it was refused as a whole.
    ended: Option<(Instant, Option<ErrorReason>)>,
}

/// Those going on and those that ended lately, by the name an answer gives
/// them. A node that starts again knows none.
static WORKS: LazyLock<Mutex<HashMap<String, Work>>> = LazyLock::new(Default::default);

fn purge_answer(
    (instance_id, bucket, key): (&str, &str, &str),
    purged: &Purged,
    plan: Option<String>,
    work: Option<String>,
) -> S3Payload {
    S3Payload::ObjectPurgeResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        removed: purged.removed,
        markers: purged.markers,
        bytes: purged.bytes,
        kept: purged.kept.iter().take(MAX_KEPT).cloned().collect(),
        kept_total: purged.kept.len() as u64,
        dry_run: plan.is_some(),
        done: work.is_none(),
        plan,
        work,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn purge(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_ids: &[String],
    bypass_governance: bool,
    dry_run: bool,
    confirm: &str,
    plan: Option<&str>,
    within: Duration,
) -> Result<S3Payload, ProtocolError> {
    if version_ids.len() > MAX_KEYS {
        return Err(refuse("too_many", [("limit", MAX_KEYS.to_string())]));
    }
    let person = person(ctx, instance_id, bucket)?;
    let no = |e| refusal(ctx, instance_id, bucket, Some(key), "purge", e);
    let checked = block_on(async {
        // Nothing is told about a file to somebody who may not delete it.
        let first = version_ids.first().map(String::as_str);
        may_purge(&person, bucket, key, first).await?;
        if !dry_run {
            confirmed_name(key, confirm)?;
        }
        let found = Purge::find(&person, bucket, key, version_ids).await?;
        let purge = Purge {
            person,
            bucket: bucket.to_string(),
            key: key.to_string(),
            found,
            all: version_ids.is_empty(),
            bypass: bypass_governance,
            planned: plan.is_some(),
        };
        let now = purge.plan().await?;
        if !dry_run && plan.is_some_and(|p| p != now) {
            return Err(refuse("plan_changed", []));
        }
        if purge.found.is_empty() {
            return Err(refuse("no_such_version", []));
        }
        Ok((purge, now))
    })?;
    let (purge, now) = match checked {
        Ok(checked) => checked,
        Err(e) if dry_run => return Err(e),
        Err(e) => return Err(no(e)),
    };
    let file = (instance_id, bucket, key);
    if dry_run {
        let would = block_on(purge.rehearse())??;
        return Ok(purge_answer(file, &would, Some(now), None));
    }
    audit(
        ctx,
        instance_id,
        bucket,
        Some(key),
        "s3.object.purge",
        serde_json::json!({
            "versions": purge.found.len(),
            "version_ids": version_ids,
            "bypass_governance": bypass_governance,
        }),
    )?;
    remove(ctx, instance_id, purge, within)
}

/// Removes what was found and answers with the result, or after `within`
/// with the name to ask for it by.
fn remove(
    ctx: &HandlerContext,
    instance_id: &str,
    purge: Purge,
    within: Duration,
) -> Result<S3Payload, ProtocolError> {
    let (bucket, key) = (purge.bucket.clone(), purge.key.clone());
    let so_far = Arc::new(Mutex::new(Purged::default()));
    let work = uuid::Uuid::new_v4().to_string();
    {
        let mut works = WORKS.lock();
        works.retain(|_, w| {
            w.ended
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() < REMEMBERED)
        });
        let w = Work {
            instance_id: instance_id.to_string(),
            bucket: bucket.clone(),
            key: key.clone(),
            so_far: so_far.clone(),
            ended: None,
        };
        works.insert(work.clone(), w);
    }
    let (ctx, instance, name) = (ctx.clone(), instance_id.to_string(), work.clone());
    let out = so_far.clone();
    let done = finish("purge", within, async move {
        let ended = match purge.run(&out).await {
            // Nothing was begun, as the store found other versions.
            Err(e)
                if e.reason
                    .as_ref()
                    .is_some_and(|r| r.code == "object_changed") =>
            {
                Err(refuse("plan_changed", []))
            }
            ended => ended,
        };
        let why = |e: &ProtocolError| e.reason.clone().unwrap_or_else(|| reason("internal", []));
        let details = match &ended {
            Ok(()) => {
                let d = out.lock();
                serde_json::json!({
                    "removed": d.removed,
                    "markers": d.markers,
                    "bytes": d.bytes,
                    "kept": d.kept.iter().take(MAX_KEPT)
                        .map(|k| (&k.version_id, &k.reason.code)).collect::<Vec<_>>(),
                })
            }
            Err(e) => serde_json::json!({ "error": why(e).code }),
        };
        let written = tokio::task::spawn_blocking(move || {
            audit(
                &ctx,
                &instance,
                &purge.bucket,
                Some(&purge.key),
                "s3.object.purge_done",
                details,
            )
        });
        let written = written
            .await
            .unwrap_or_else(|e| Err(ProtocolError::internal(format!("audit: {e}"))));
        let ended = ended.and(written);
        if let Some(w) = WORKS.lock().get_mut(&name) {
            w.ended = Some((Instant::now(), ended.as_ref().err().map(why)));
        }
        ended
    });
    let goes_on = matches!(done, Ok(None));
    if !goes_on {
        WORKS.lock().remove(&work);
    }
    done?;
    let file = (instance_id, bucket.as_str(), key.as_str());
    let so_far = so_far.lock().clone();
    Ok(purge_answer(file, &so_far, None, goes_on.then_some(work)))
}

pub(super) fn purge_status(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    work: &str,
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id, bucket)?;
    block_on(may_purge(&person, bucket, key, None))??;
    let file = (instance_id, bucket, key);
    let works = WORKS.lock();
    let Some(w) = works
        .get(work)
        .filter(|w| (w.instance_id.as_str(), w.bucket.as_str(), w.key.as_str()) == file)
    else {
        return Err(refuse("work_unknown", []));
    };
    if let Some((_, Some(why))) = &w.ended {
        return Err(error_of(why.clone()));
    }
    let goes_on = w.ended.is_none();
    let so_far = w.so_far.lock();
    let work = goes_on.then(|| work.to_string());
    Ok(purge_answer(file, &so_far, None, work))
}

/// The version a lock change is for: the one named or the current one.
async fn lock_target(
    person: &Person,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    operation: &'static str,
) -> Result<VersionState, ProtocolError> {
    let may = person
        .may(operation, bucket, Some(key), version_id)
        .await
        .map_err(engine_err)?;
    if !may {
        return Err(refuse(
            "access_denied",
            [("operation", operation.to_string())],
        ));
    }
    match state_of(person, bucket, key, version_id).await? {
        Some(s) if s.is_delete_marker => Err(refuse("object_deleted", [])),
        Some(s) => Ok(s),
        None if version_id.is_some() => Err(refuse("no_such_version", [])),
        None => Err(refuse("no_such_key", [])),
    }
}

/// `true` = the change gives up some of the protection `now` has.
fn weakens(now: &VersionState, mode: Option<LockMode>, until_ms: Option<i64>) -> bool {
    let current = chrono::Utc::now().timestamp_millis();
    match &now.retention {
        Some(r) if r.until_ms > current => {
            mode != Some(r.mode) || until_ms.is_none_or(|u| u < r.until_ms)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn retention_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    mode: Option<&str>,
    until_ms: Option<i64>,
    confirm: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let mode = match mode {
        None => None,
        Some("GOVERNANCE") => Some(LockMode::Governance),
        Some("COMPLIANCE") => Some(LockMode::Compliance),
        Some(_) => return Err(invalid("mode")),
    };
    let body = match (mode, until_ms) {
        (None, None) => "<Retention/>".to_string(),
        (Some(m), Some(at)) => {
            let at = chrono::DateTime::from_timestamp_millis(at)
                .filter(|t| *t > chrono::Utc::now())
                .ok_or_else(|| invalid("until_ms"))?;
            format!(
                "<Retention><Mode>{}</Mode><RetainUntilDate>{}</RetainUntilDate></Retention>",
                mode_name(m),
                at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            )
        }
        (None, Some(_)) => return Err(invalid("mode")),
        (Some(_), None) => return Err(invalid("until_ms")),
    };
    let person = person(ctx, instance_id, bucket)?;
    let operation = "PutObjectRetention";
    let weaker = std::cell::Cell::new(false);
    let changed = block_on(async {
        let s = lock_target(&person, bucket, key, version_id, operation).await?;
        weaker.set(weakens(&s, mode, until_ms));
        let for_good = s
            .retention
            .as_ref()
            .is_some_and(|r| r.mode == LockMode::Compliance);
        if weaker.get() {
            let passes = !for_good
                && person
                    .may("BypassGovernanceRetention", bucket, Some(key), None)
                    .await
                    .map_err(engine_err)?;
            if !passes {
                return Err(error_of(
                    lock_reason(&VersionState {
                        legal_hold: false,
                        ..s
                    })
                    .unwrap_or_else(|| reason("access_denied", [])),
                ));
            }
        }
        // Nobody can take a COMPLIANCE retention back.
        let asks = weaker.get() || (mode == Some(LockMode::Compliance) && !for_good);
        if asks {
            confirmed_name(key, confirm.unwrap_or_default())?;
        }
        let headers = weaker
            .get()
            .then(|| {
                (
                    "x-amz-bypass-governance-retention".to_string(),
                    "true".to_string(),
                )
            })
            .into_iter()
            .collect();
        let call = Unsigned {
            method: "PUT",
            bucket,
            key: Some(key),
            query: [
                query([("retention", "")]),
                version_query(Some(&s.version_id)),
            ]
            .concat(),
            headers,
            ..Default::default()
        };
        let sent = person.send(call, body).await.map_err(engine_err)?;
        if let Err(r) = sent {
            let mut why = refused(&r, operation);
            if why.code == "access_denied" {
                // The rights were there: the version, or the bucket, says no.
                let now = state_of(&person, bucket, key, Some(&s.version_id)).await?;
                let stronger = now.filter(|n| weakens(n, mode, until_ms));
                let held = stronger.and_then(|n| {
                    lock_reason(&VersionState {
                        legal_hold: false,
                        ..n
                    })
                });
                why = held.unwrap_or(why);
            } else if why.code == "invalid" {
                let archive = repo::s3_bucket_get(&ctx.state.db, instance_id, bucket)
                    .map_err(db_err)?
                    .is_some_and(|b| b.compliance_archive);
                why = match lock_off(&person, bucket).await? {
                    Some(off) => off,
                    None if mode == Some(LockMode::Compliance) && !archive => {
                        reason("archive_only", [])
                    }
                    None => why,
                };
            }
            return Err(error_of(why));
        }
        protection_now(&person, bucket, key, &s.version_id).await
    })?;
    let (version_id, protection) = changed.map_err(|e| {
        if weaker.get() {
            refusal(ctx, instance_id, bucket, Some(key), "retention", e)
        } else {
            e
        }
    })?;
    Ok(S3Payload::ObjectRetentionSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        version_id,
        protection,
    })
}

/// The bucket does not keep files from deletion, when that is so.
async fn lock_off(person: &Person, bucket: &str) -> Result<Option<ErrorReason>, ProtocolError> {
    let settings = person.settings(bucket).await;
    Ok(settings
        .map_err(engine_err)?
        .filter(|(_, c)| !c.object_lock)
        .map(|_| reason("lock_off", [])))
}

async fn protection_now(
    person: &Person,
    bucket: &str,
    key: &str,
    version_id: &str,
) -> Result<(String, S3Protection), ProtocolError> {
    let s = state_of(person, bucket, key, Some(version_id))
        .await?
        .ok_or_else(|| refuse("no_such_version", []))?;
    let seen = Rights::new(person, bucket).await?.sees_lock(key).await?;
    Ok((version_id.to_string(), protection(&s, seen)))
}

pub(super) fn legal_hold_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    on: bool,
    confirm: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id, bucket)?;
    let operation = if on {
        "PutObjectLegalHold"
    } else {
        "RemoveObjectLegalHold"
    };
    let changed = block_on(async {
        let s = lock_target(&person, bucket, key, version_id, operation).await?;
        if !on {
            confirmed_name(key, confirm.unwrap_or_default())?;
        }
        let call = Unsigned {
            method: "PUT",
            bucket,
            key: Some(key),
            query: [
                query([("legal-hold", "")]),
                version_query(Some(&s.version_id)),
            ]
            .concat(),
            ..Default::default()
        };
        let status = if on { "ON" } else { "OFF" };
        let body = format!("<LegalHold><Status>{status}</Status></LegalHold>");
        if let Err(r) = person.send(call, body).await.map_err(engine_err)? {
            let mut why = refused(&r, operation);
            if why.code == "invalid" {
                why = lock_off(&person, bucket).await?.unwrap_or(why);
            }
            return Err(error_of(why));
        }
        protection_now(&person, bucket, key, &s.version_id).await
    })?;
    let (version_id, protection) = changed.map_err(|e| {
        if on {
            e
        } else {
            refusal(ctx, instance_id, bucket, Some(key), "legal_hold", e)
        }
    })?;
    Ok(S3Payload::ObjectLegalHoldSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        version_id,
        protection,
    })
}

pub(super) fn tags_set(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    key: &str,
    version_id: Option<&str>,
    tags: &[S3Pair],
    expected_etag: Option<&str>,
) -> Result<S3Payload, ProtocolError> {
    if tags.len() > 10 {
        return Err(refuse("too_many", [("limit", "10".to_string())]));
    }
    let set: String = tags
        .iter()
        .map(|t| {
            format!(
                "<Tag><Key>{}</Key><Value>{}</Value></Tag>",
                escape(&t.name),
                escape(&t.value)
            )
        })
        .collect();
    let (method, operation, body) = if tags.is_empty() {
        ("DELETE", "DeleteObjectTagging", String::new())
    } else {
        (
            "PUT",
            "PutObjectTagging",
            format!("<Tagging><TagSet>{set}</TagSet></Tagging>"),
        )
    };
    let expected = self::expected_etag(expected_etag)?.map(|etag| {
        let file = Expects::File {
            version_id: None,
            etag: Some(etag),
        };
        let named = (key.to_string(), version_id.map(str::to_string));
        Expected {
            each: HashMap::from([(named, file)]),
            versions: None,
        }
    });
    let person = person(ctx, instance_id, bucket)?;
    let call = Unsigned {
        method,
        bucket,
        key: Some(key),
        query: [query([("tagging", "")]), version_query(version_id)].concat(),
        ..Default::default()
    };
    block_on(ask_if(&person, operation, call, body, expected))??;
    Ok(S3Payload::ObjectTagsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        tags: tags.to_vec(),
    })
}
