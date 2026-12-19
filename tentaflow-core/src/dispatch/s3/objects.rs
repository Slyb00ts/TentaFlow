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
use std::sync::Arc;
use std::time::Duration;

use tentaflow_protocol::s3::{
    S3DeleteResult, S3DeletedFile, S3KeptVersion, S3Link, S3ObjectDetail, S3ObjectEntry, S3Pair,
    S3Protection, S3Secret,
};
use tentaflow_protocol::ErrorReason;
use tentaflow_s3::sign::{Unsigned, LINK_ORIGIN, MAX_LINK_SECS};
use tentaflow_s3::store::lock::{LockMode, Versioning};
use tentaflow_s3::store::states::VersionState;

use super::*;
use crate::s3::console::{escape, Person, Refused, Xml};

/// Files in one message, as in S3.
const MAX_KEYS: usize = 1000;
/// Versions named in one answer.
const MAX_KEPT: usize = 1000;
/// Pages read for one page of a folder with its deleted files: one file with
/// very many versions may take several.
const MAX_PAGES: usize = 20;
/// A page of the console uses a link at once. One valid for longer is
/// recorded like a link made for somebody.
const PAGE_LINK_SECS: u32 = 3600;
/// How long an answer waits for work that goes on without it; below the time
/// another node waits for this one.
const ANSWER_WITHIN: Duration = Duration::from_secs(30);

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
        "invalid" | "too_many" | "link_too_long" | "confirm_required" => C::BadRequest,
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

fn person(ctx: &HandlerContext, instance_id: &str) -> Result<Person, ProtocolError> {
    require_files(ctx, instance_id)?;
    Person::open(
        &ctx.state.db,
        &cipher(ctx)?,
        instance_id,
        org_of(ctx)?,
        user_id(ctx)?,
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
        ("SlowDown" | "ServiceUnavailable" | "OperationAborted", _) => reason("busy", []),
        ("InternalError", _) | ("", 500..) => reason("internal", []),
        // A file encrypted with the client's own key opens only with it.
        ("", 400) => reason("customer_key", []),
        (code, _) => reason("invalid", [("s3_code", code.to_string())]),
    }
}

/// Asks the S3 service, as [`Person::send`], with the refusal as a reason.
async fn ask(
    person: &Person,
    operation: &str,
    call: Unsigned<'_>,
    body: String,
) -> Result<tentaflow_s3::local::Answer, ProtocolError> {
    match person.send(call, body).await.map_err(engine_err)? {
        Ok(answer) => Ok(answer),
        Err(r) => Err(error_of(refused(&r, operation))),
    }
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
        let settings = person
            .client
            .engine
            .bucket_settings(bucket)
            .await
            .map_err(engine_err)?;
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

/// Names of the people and programs that deleted files.
struct Names<'a> {
    ctx: &'a HandlerContext,
    instance_id: &'a str,
    known: HashMap<String, Option<String>>,
}

impl<'a> Names<'a> {
    fn new(ctx: &'a HandlerContext, instance_id: &'a str) -> Self {
        Self {
            ctx,
            instance_id,
            known: HashMap::new(),
        }
    }

    fn of(&mut self, subject: &str) -> Result<Option<String>, ProtocolError> {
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
    let states = person
        .client
        .engine
        .version_states(bucket, asked)
        .await
        .map_err(engine_err)?;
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
        out.push((s.seq, entry(&mut names, l, s, seen)?));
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
                by_name: match &s.deleted_by {
                    Some(by) => names.of(by)?,
                    None => None,
                },
                by: s.deleted_by.clone(),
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
        version_id: s.version_id,
        deleted,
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
    let person = person(ctx, instance_id)?;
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
    let person = person(ctx, instance_id)?;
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
) -> Result<S3Payload, ProtocolError> {
    let person = person(ctx, instance_id)?;
    let object = block_on(detail(ctx, instance_id, &person, bucket, key, version_id))??;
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
    let mut found = match person.client.engine.version_states(bucket, asked).await {
        Err(tentaflow_s3::Error::NoSuchBucket) => return Err(refuse("no_such_bucket", [])),
        other => other.map_err(engine_err)?,
    };
    Ok(found.pop().flatten())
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
    let mut metadata: Vec<S3Pair> = answer
        .headers_below("x-amz-meta-")
        .into_iter()
        .map(|(name, value)| S3Pair { name, value })
        .collect();
    metadata.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(S3ObjectDetail {
        entry: entry(&mut names, line, s, seen)?,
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
        encryption: answer.header("x-amz-server-side-encryption"),
        expires_at_ms,
        expiry_rule,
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
    let headers: Vec<(String, String)> = content_type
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

    let person = person(ctx, instance_id)?;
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
    // A link without a page of its own is for somebody else, and naming a
    // page does not keep a long one out of the log.
    if origin.is_none() || ttl_secs > PAGE_LINK_SECS {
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
fn audit(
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

/// Deletes the named versions (or, without a version, the files), as one S3
/// request for each thousand. The answer has a line for each in their order:
/// the new deletion's version, or the S3 code of the refusal.
async fn delete_all(
    person: &Person,
    bucket: &str,
    items: &[(String, Option<String>)],
    bypass: bool,
) -> Result<Vec<Result<Option<String>, String>>, ProtocolError> {
    let mut out = Vec::with_capacity(items.len());
    for some in items.chunks(MAX_KEYS) {
        let mut body = String::from("<Delete>");
        for (key, version_id) in some {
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
        let answer = ask(person, "DeleteObjects", call, body).await?;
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
        for item in some {
            out.push(
                done.remove(item)
                    .unwrap_or_else(|| Err("InternalError".into())),
            );
        }
    }
    Ok(out)
}

fn code_reason(code: &str) -> ErrorReason {
    let r = Refused {
        status: 0,
        code: code.to_string(),
        delete_marker: false,
    };
    refused(&r, "DeleteObject")
}

pub(super) fn delete(
    ctx: &HandlerContext,
    instance_id: &str,
    bucket: &str,
    keys: &[String],
    permanent: bool,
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
    let person = person(ctx, instance_id)?;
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
        return Err(refuse(
            "access_denied",
            [("operation", "DeleteObject".to_string())],
        ));
    }
    let settings = block_on(person.client.engine.bucket_settings(bucket))?.map_err(engine_err)?;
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
    let done = block_on(delete_all(&person, bucket, &items, false))??;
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
    work: impl std::future::Future<Output = Result<T, ProtocolError>> + Send + 'static,
) -> Result<Option<T>, ProtocolError> {
    block_on(async move {
        let mut task = tokio::spawn(work);
        match tokio::time::timeout(ANSWER_WITHIN, &mut task).await {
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
    let person = person(ctx, instance_id)?;
    let (b, k, v) = (
        bucket.to_string(),
        key.to_string(),
        version_id.map(str::to_string),
    );
    let current = finish("restore", async move {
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
                Err(e) if s3_code(&e) == Some("PreconditionFailed") => continue,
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

/// The S3 code of a refusal that has no reason of its own here.
fn s3_code(e: &ProtocolError) -> Option<&str> {
    e.reason.as_ref()?.params.get("s3_code").map(String::as_str)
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
    let settings = person.client.engine.bucket_settings(bucket).await;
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
}

#[derive(Default)]
struct Purged {
    removed: u64,
    bytes: u64,
    kept: Vec<S3KeptVersion>,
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
        let found = person.client.engine.version_states(bucket, asked).await;
        let mut found: Vec<_> = found.map_err(engine_err)?.into_iter().flatten().collect();
        found.sort_by_key(|s| s.seq);
        Ok(found)
    }

    fn keep(out: &mut Purged, s: &VersionState, why: ErrorReason) {
        out.kept.push(S3KeptVersion {
            version_id: s.version_id.clone(),
            reason: why,
        });
    }

    /// What [`Self::run`] would do now.
    async fn rehearse(&self) -> Result<Purged, ProtocolError> {
        let mut out = Purged::default();
        let mut rights = Rights::new(&self.person, &self.bucket).await?;
        for s in &self.found {
            let vid = Some(s.version_id.as_str());
            if !rights.may("DeleteObject", &self.key, vid).await? {
                let denied = [("operation", "DeleteObject".to_string())];
                Self::keep(&mut out, s, reason("access_denied", denied));
                continue;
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
            match lock_reason(s).filter(|_| !passes) {
                Some(why) => Self::keep(&mut out, s, why),
                None => {
                    out.removed += 1;
                    out.bytes += s.size;
                }
            }
        }
        Ok(out)
    }

    async fn delete(&self, out: &mut Purged, some: &[&VersionState]) -> Result<(), ProtocolError> {
        let items: Vec<_> = some
            .iter()
            .map(|s| (self.key.clone(), Some(s.version_id.clone())))
            .collect();
        let done = delete_all(&self.person, &self.bucket, &items, self.bypass).await?;
        for (s, r) in some.iter().zip(done) {
            match r {
                Ok(_) => {
                    out.removed += 1;
                    out.bytes += s.size;
                }
                Err(code) => {
                    let mut why = code_reason(&code);
                    if code == "AccessDenied"
                        && self
                            .person
                            .may(
                                "DeleteObject",
                                &self.bucket,
                                Some(&self.key),
                                Some(&s.version_id),
                            )
                            .await
                            .map_err(engine_err)?
                    {
                        let vid = Some(s.version_id.as_str());
                        let now = state_of(&self.person, &self.bucket, &self.key, vid).await?;
                        why = now.as_ref().and_then(lock_reason).unwrap_or(why);
                    }
                    Self::keep(out, s, why);
                }
            }
        }
        Ok(())
    }

    /// The order keeps an older version from coming back into view: the file
    /// is deleted first, as by anybody, then its versions go, oldest first,
    /// and the deletion itself only when nothing is left for it to hide.
    async fn run(&self) -> Result<Purged, ProtocolError> {
        let mut out = Purged::default();
        if !self.all {
            self.delete(&mut out, &self.found.iter().collect::<Vec<_>>())
                .await?;
            return Ok(out);
        }
        let versioning = self.person.client.engine.bucket_settings(&self.bucket);
        let hides = versioning
            .await
            .map_err(engine_err)?
            .is_some_and(|(_, c)| c.versioning == Versioning::Enabled);
        let shown = self
            .found
            .last()
            .is_some_and(|s| s.is_latest && !s.is_delete_marker);
        let mut last_marker = self
            .found
            .last()
            .filter(|s| s.is_latest && s.is_delete_marker)
            .cloned();
        if hides && shown && self.found.len() > 1 {
            let call = Unsigned {
                method: "DELETE",
                bucket: &self.bucket,
                key: Some(&self.key),
                ..Default::default()
            };
            let answer = ask(&self.person, "DeleteObject", call, String::new()).await?;
            last_marker = answer
                .header("x-amz-version-id")
                .map(|version_id| VersionState {
                    version_id,
                    ..Default::default()
                });
        }
        let last = last_marker.as_ref().map(|m| m.version_id.as_str());
        let rest: Vec<_> = self
            .found
            .iter()
            .filter(|s| Some(s.version_id.as_str()) != last)
            .collect();
        self.delete(&mut out, &rest).await?;
        if let Some(m) = last_marker.filter(|_| out.kept.is_empty()) {
            let counted = out.removed;
            self.delete(&mut out, &[&m]).await?;
            // One made here was not there to be deleted.
            if shown {
                out.removed = counted;
            }
        }
        Ok(out)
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
) -> Result<S3Payload, ProtocolError> {
    if version_ids.len() > MAX_KEYS {
        return Err(refuse("too_many", [("limit", MAX_KEYS.to_string())]));
    }
    let person = person(ctx, instance_id)?;
    let no = |e| refusal(ctx, instance_id, bucket, Some(key), "purge", e);
    let checked = block_on(async {
        // Nothing is told about a file to somebody who may not delete it.
        let vid = version_ids.first().map(String::as_str);
        let may = person
            .may("DeleteObject", bucket, Some(key), vid.or(Some("null")))
            .await
            .map_err(engine_err)?;
        if !may {
            return Err(refuse(
                "access_denied",
                [("operation", "DeleteObject".to_string())],
            ));
        }
        if !dry_run {
            confirmed_name(key, confirm)?;
        }
        let found = Purge::find(&person, bucket, key, version_ids).await?;
        if found.is_empty() {
            return Err(refuse("no_such_version", []));
        }
        Ok(found)
    })?;
    let found = match checked {
        Ok(found) => found,
        Err(e) if dry_run => return Err(e),
        Err(e) => return Err(no(e)),
    };
    let purge = Purge {
        person,
        bucket: bucket.to_string(),
        key: key.to_string(),
        found,
        all: version_ids.is_empty(),
        bypass: bypass_governance,
    };
    let answer = |done: Option<Purged>| {
        let known = done.is_some();
        let mut done = done.unwrap_or_default();
        let kept_total = done.kept.len() as u64;
        done.kept.truncate(MAX_KEPT);
        S3Payload::ObjectPurgeResponse {
            instance_id: instance_id.to_string(),
            bucket: bucket.to_string(),
            key: key.to_string(),
            removed: done.removed,
            bytes: done.bytes,
            kept: done.kept,
            kept_total,
            dry_run,
            done: known,
        }
    };
    if dry_run {
        return Ok(answer(Some(block_on(purge.rehearse())??)));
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
    let (ctx, instance, purge) = (ctx.clone(), instance_id.to_string(), Arc::new(purge));
    let done = finish("purge", async move {
        let done = purge.run().await;
        let details = match &done {
            Ok(d) => serde_json::json!({
                "removed": d.removed,
                "bytes": d.bytes,
                "kept": d.kept.iter().take(MAX_KEPT)
                    .map(|k| (&k.version_id, &k.reason.code)).collect::<Vec<_>>(),
            }),
            Err(e) => serde_json::json!({
                "error": e.reason.as_ref().map_or(e.message.as_str(), |r| r.code.as_str()),
            }),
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
        written
            .await
            .map_err(|e| ProtocolError::internal(format!("audit: {e}")))??;
        done
    })?;
    Ok(answer(done))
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
    let person = person(ctx, instance_id)?;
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
    let settings = person.client.engine.bucket_settings(bucket).await;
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
    let person = person(ctx, instance_id)?;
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
    let person = person(ctx, instance_id)?;
    let call = Unsigned {
        method,
        bucket,
        key: Some(key),
        query: [query([("tagging", "")]), version_query(version_id)].concat(),
        ..Default::default()
    };
    block_on(ask(&person, operation, call, body))??;
    Ok(S3Payload::ObjectTagsSetResponse {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        tags: tags.to_vec(),
    })
}
