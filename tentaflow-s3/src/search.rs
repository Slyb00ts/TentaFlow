//! Search for files across the buckets of an instance: by name, date, size,
//! what the file is, and the fields that describe it.
//!
//! The host keeps an index and finds in it ([`Platform::find_files`]); this
//! module asks for every file found whether the caller may list it and open
//! it, exactly as for a request that names it, and reads what it says from
//! the bucket itself. So the index only has to be right about where to look,
//! and it never decides what anybody sees. The number of files a caller may
//! not see is not told, and neither is where they lie: a place to go on from
//! is sealed like the token of a listing.
//!
//! `GET /_search` on the S3 port answers in JSON, signed with an S3 key like
//! any request (no bucket can have that name). Each node of the instance
//! searches the buckets it keeps; the one that was asked puts the answers
//! together and names the nodes that gave none.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use s3s::route::S3Route;
use s3s::{Body, S3Request, S3Response, S3Result};
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::access::{query_pairs, AccessSlot, PlatformAccess, Signed};
use crate::auth::AssumeRoleRoute;
use crate::authz::{authorize, closed_to, Caller, ConnInfo, Question};
use crate::error::{Error, Result};
use crate::forward::{ForwardRequest, Forwarded};
use crate::platform::Platform;
use crate::policy::Facts;
use crate::service::convert::s3err;
use crate::store::feed::Listed;
use crate::store::fields;
use crate::store::kind::{Doubt, Kind, Packing, UNRECOGNISED};
use crate::store::{token, Engine};

pub const PATH: &str = "/_search";

/// Files of one answer, unless the request says fewer.
const LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
/// A node looks this long and then says how far it came.
const LOOKS_FOR: Duration = Duration::from_millis(1500);
/// How long the node that was asked waits for the others.
const WAITS_FOR: Duration = Duration::from_secs(10);
/// Files asked of the index at once.
const PAGE: usize = 200;
/// What a sealed place is bound to.
const PLACE: &str = "search";

/// Where a file stands in the order of all answers: the newest first. The
/// same on every node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    pub modified_ms: i64,
    /// [`bucket_number`] of its bucket.
    pub bucket: i64,
    pub seq: i64,
}

/// A number for a bucket id, the same wherever it is computed.
pub fn bucket_number(bucket_id: &str) -> i64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bucket_id.as_bytes());
    i64::from_be_bytes(digest[..8].try_into().expect("a digest has 32 bytes"))
}

/// The form names and values are compared in.
pub fn folded(text: &str) -> String {
    text.to_lowercase()
}

/// What the files must be like; all of it at once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Criteria {
    /// Part of the file's name with its folders, in any case.
    pub name: Option<String>,
    /// [`Kind::as_str`] or [`UNRECOGNISED`].
    pub kind: Option<String>,
    /// Saved at this moment or later.
    pub from_ms: Option<i64>,
    /// Saved before this moment.
    pub to_ms: Option<i64>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Hex.
    pub sha256: Option<String>,
    /// Descriptive fields: the whole value in any case, or its beginning
    /// when it ends with `*`.
    pub meta: Vec<(String, String)>,
    pub tags: Vec<(String, String)>,
    /// Earlier versions too.
    pub versions: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    pub criteria: Criteria,
    pub bucket: Option<String>,
    pub limit: Option<usize>,
    pub after: Option<Place>,
}

/// What a node asks its index.
#[derive(Debug, Clone)]
pub struct Asked<'a> {
    pub criteria: &'a Criteria,
    /// Ids of the buckets to look in.
    pub buckets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    pub bucket_id: String,
    pub key: String,
    pub place: Place,
}

/// What an index found, in the order of [`Place`], the newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub files: Vec<FoundFile>,
    /// Everything up to here was looked at; `None` = everything there is.
    pub upto: Option<Place>,
    /// The index is being made, or has not taken over the latest changes:
    /// there may be more files than it knows.
    pub behind: bool,
}

/// One file of an answer, as its bucket has it now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    pub bucket: String,
    pub key: String,
    /// `None` = the current file, saved without versions. An earlier one is
    /// only reached by its id, even when that is `null`.
    pub version_id: Option<String>,
    pub is_latest: bool,
    pub size: u64,
    pub last_modified: String,
    pub etag: String,
    pub content_type: Option<String>,
    /// `null`: nobody has looked yet.
    pub kind: Option<String>,
    /// Why it was not recognised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doubt: Option<Doubt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packing: Option<Packing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub metadata: BTreeMap<String, String>,
    /// Between nodes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
}

/// What one node found, or several together. The service answers with this;
/// a client gets the [`Reply`] made of it (`server.rs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub files: Vec<File>,
    pub upto: Option<Place>,
    pub behind: bool,
    /// What the files of the buckets that were looked in are described with.
    pub fields: Vec<fields::Field>,
}

/// The answer a client gets.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub files: Vec<File>,
    /// Goes on from here as `after`; `null` = this is all.
    pub next: Option<String>,
    /// Files may be missing: an index is being made or catching up, or files
    /// asked for by kind are still being looked at.
    pub indexing: bool,
    /// Nodes that did not answer; their files are missing.
    pub unavailable: Vec<String>,
}

pub(crate) fn is_search(method: &http::Method, uri: &http::Uri) -> bool {
    method == http::Method::GET && uri.path() == PATH
}

fn refuse(what: impl Into<String>) -> Error {
    Error::InvalidArgument(what.into())
}

/// A moment of a request: a day (UTC) or a time with its zone.
/// `end`: the day counts to its end.
fn moment(name: &str, text: &str, end: bool) -> Result<i64> {
    let day = fields::day(text).and_then(|d| if end { d.next_day() } else { Some(d) });
    let at = day
        .map(|d| d.midnight().assume_utc())
        .or_else(|| OffsetDateTime::parse(text, &Rfc3339).ok());
    let at = at.ok_or_else(|| {
        refuse(format!(
            "{name} is a day (2026-12-23) or a time (2026-12-23T08:00:00Z), not {text:?}"
        ))
    })?;
    Ok((at.unix_timestamp_nanos() / 1_000_000) as i64)
}

fn iso(ms: i64) -> String {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_default()
}

impl Criteria {
    fn check(&self) -> Result<()> {
        if let Some(kind) = &self.kind {
            if kind != UNRECOGNISED && Kind::parse(kind).is_none() {
                return Err(refuse(format!("there is no kind {kind:?}")));
            }
        }
        if let Some(sum) = &self.sha256 {
            if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(refuse("sha256 has 64 hexadecimal digits"));
            }
        }
        // No database keeps a text with a NUL the same way.
        let unfit = |t: &str| t.is_empty() || t.len() > fields::MAX_VALUE || t.contains('\0');
        let pairs = self.meta.iter().chain(&self.tags);
        if self.name.as_deref().is_some_and(unfit)
            || pairs.clone().any(|(n, v)| unfit(n) || unfit(v))
            || pairs.count() > 20
        {
            return Err(refuse(
                "a value to look for is empty, too long or not a text",
            ));
        }
        Ok(())
    }
}

impl Query {
    /// From the query of a request. What the signature of a link adds is
    /// passed over; anything else unknown is refused, so a mistyped filter
    /// never widens the answer. The second value is the sealed `after`
    /// ([`open`]).
    pub(crate) fn parse(query: Option<&str>) -> Result<(Self, Option<String>)> {
        let mut q = Self::default();
        let mut after = None;
        let mut seen = std::collections::HashSet::new();
        for (name, value) in query_pairs(query) {
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("x-amz-") {
                continue;
            }
            if !seen.insert(name.clone()) {
                return Err(refuse(format!("{name} is there twice")));
            }
            let number = || {
                let n = value.parse::<u64>();
                n.map_err(|_| refuse(format!("{name} is a number, not {value:?}")))
            };
            let c = &mut q.criteria;
            match name.as_str() {
                "name" => c.name = Some(value),
                "bucket" => q.bucket = Some(value),
                "kind" => c.kind = Some(value.to_ascii_lowercase()),
                "from" => c.from_ms = Some(moment("from", &value, false)?),
                "to" => c.to_ms = Some(moment("to", &value, true)?),
                "min-size" => c.min_size = Some(number()?),
                "max-size" => c.max_size = Some(number()?),
                "sha256" => c.sha256 = Some(value.to_ascii_lowercase()),
                "versions" if matches!(&*value, "true" | "false") => c.versions = value == "true",
                "limit" => q.limit = Some(number()? as usize),
                "after" => after = Some(value),
                _ => match (name.strip_prefix("meta."), name.strip_prefix("tag.")) {
                    (Some(field), _) => c.meta.push((field.to_ascii_lowercase(), value)),
                    (_, Some(tag)) => c.tags.push((tag.to_string(), value)),
                    _ => return Err(refuse(format!("there is no filter {name:?}"))),
                },
            }
        }
        q.criteria.check()?;
        Ok((q, after))
    }

    pub fn limit(&self) -> usize {
        self.limit.unwrap_or(LIMIT).clamp(1, MAX_LIMIT)
    }

    /// The query of a request for these files. `after` comes sealed
    /// ([`seal`]) and is added by the caller.
    pub fn to_params(&self) -> Vec<(String, String)> {
        let c = &self.criteria;
        let text = |ms: Option<i64>| ms.map(iso);
        let number = |n: Option<u64>| n.map(|n| n.to_string());
        let one = [
            ("name", c.name.clone()),
            ("bucket", self.bucket.clone()),
            ("kind", c.kind.clone()),
            ("from", text(c.from_ms)),
            ("to", text(c.to_ms)),
            ("min-size", number(c.min_size)),
            ("max-size", number(c.max_size)),
            ("sha256", c.sha256.clone()),
            ("versions", c.versions.then(|| "true".to_string())),
            ("limit", self.limit.map(|n| n.to_string())),
        ];
        let mut out: Vec<(String, String)> = one
            .into_iter()
            .filter_map(|(n, v)| Some((n.to_string(), v?)))
            .collect();
        out.extend(c.meta.iter().map(|(n, v)| (format!("meta.{n}"), v.clone())));
        out.extend(c.tags.iter().map(|(n, v)| (format!("tag.{n}"), v.clone())));
        out
    }
}

/// Seals a place, so that it tells nothing about files the caller may not
/// see.
pub fn seal_with(key: &[u8; 32], place: Place) -> String {
    let Place {
        modified_ms,
        bucket,
        seq,
    } = place;
    token::seal(key, PLACE, &format!("{modified_ms} {bucket} {seq}"))
}

/// [`seal_with`] a key every node of the instance has.
pub async fn seal(engine: &Engine, place: Place) -> Result<String> {
    let keys = engine.platform().listing_keys().await?;
    let key = keys
        .first()
        .ok_or_else(|| Error::Internal("no key for continuation tokens".into()))?;
    Ok(seal_with(key, place))
}

pub fn open_with(keys: &[[u8; 32]], sealed: &str) -> Result<Place> {
    let text = token::open(keys, PLACE, sealed)?;
    let mut parts = text.split(' ').map(str::parse::<i64>);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Ok(modified_ms)), Some(Ok(bucket)), Some(Ok(seq))) => Ok(Place {
            modified_ms,
            bucket,
            seq,
        }),
        _ => Err(refuse("the place to go on from does not read")),
    }
}

/// What several nodes found, as if one had. A node that stopped early may
/// have more files right after its place: what the others found beyond it
/// waits for the next answer.
pub fn merge(answers: Vec<Answer>, limit: usize) -> Answer {
    let behind = answers.iter().any(|a| a.behind);
    let fields = fields::together(answers.iter().flat_map(|a| a.fields.clone()));
    let stopped = answers.iter().filter_map(|a| a.upto).max();
    let mut files: Vec<File> = answers
        .into_iter()
        .flat_map(|a| a.files)
        .filter(|f| stopped.is_none_or(|at| f.place >= Some(at)))
        .collect();
    files.sort_by(|a, b| b.place.cmp(&a.place));
    let mut upto = stopped;
    if files.len() > limit {
        files.truncate(limit);
        upto = files.last().and_then(|f| f.place);
    }
    Answer {
        files,
        upto,
        behind,
        fields,
    }
}

/// The largest answer of a node taken in.
const MAX_ANSWER: usize = 32 << 20;

/// What a node wrote.
pub(crate) async fn read(body: Body) -> Result<Answer> {
    let body = http_body_util::Limited::new(body, MAX_ANSWER);
    let body = http_body_util::BodyExt::collect(body);
    let body = body.await.map_err(Error::BodyStream)?.to_bytes();
    serde_json::from_slice(&body).map_err(|e| Error::Internal(format!("search answer: {e}")))
}

/// Has another node look in its buckets for the same caller.
pub(crate) async fn ask(
    platform: &dyn Platform,
    node: &str,
    request: ForwardRequest,
) -> Result<Answer> {
    let answer = async {
        match platform.forward(node, request).await? {
            Forwarded::Response(r) if r.status().is_success() => read(r.into_body()).await,
            Forwarded::Response(r) => Err(Error::NodeUnavailable(format!(
                "it answered with status {}",
                r.status()
            ))),
            Forwarded::NotHome { .. } => Err(Error::NodeUnavailable("it searches no files".into())),
        }
    };
    tokio::time::timeout(WAITS_FOR, answer)
        .await
        .unwrap_or_else(|_| Err(Error::NodeUnavailable("it did not answer in time".into())))
}

/// The answer for a client.
pub(crate) async fn reply(
    engine: &Engine,
    mut found: Answer,
    unavailable: Vec<String>,
) -> Result<Reply> {
    let next = match found.upto {
        Some(place) => Some(seal(engine, place).await?),
        None => None,
    };
    for f in &mut found.files {
        f.place = None;
    }
    Ok(Reply {
        files: found.files,
        next,
        indexing: found.behind,
        unavailable,
    })
}

/// Whether the caller may do what the question says; a bucket that is gone
/// allows nothing.
async fn may(engine: &Engine, caller: &Caller, q: Question<'_>) -> Result<bool> {
    match authorize(engine, caller, q).await {
        Ok(()) => Ok(true),
        Err(Error::AccessDenied(_) | Error::NoSuchBucket) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The file as the caller would find it by listing the bucket and opening
/// it; `None` when one of the two is refused, or the file is gone.
async fn visible(
    engine: &Engine,
    caller: &Caller,
    bucket: &str,
    found: &FoundFile,
    criteria: &Criteria,
) -> Result<Option<File>> {
    let key = found.key.as_str();
    let seen = engine
        .listed_now(bucket, &found.bucket_id, key, found.place.seq)
        .await;
    let file = match seen {
        Ok(Some(l)) if l.latest || criteria.versions => l,
        Ok(_) | Err(Error::NoSuchBucket) => return Ok(None),
        Err(e) => return Err(e),
    };
    // An earlier version is opened by its number, and policies tell the two
    // apart (`s3:GetObjectVersion`).
    let version = (!file.latest).then(|| file.version_id.clone());
    let read = |operation| Question {
        operation,
        bucket: Some(bucket),
        key: Some(key),
        facts: Facts {
            version_id: version.clone(),
            ..Default::default()
        },
        ..Default::default()
    };
    let list = Question {
        operation: if version.is_some() {
            "ListObjectVersions"
        } else {
            "ListObjectsV2"
        },
        bucket: Some(bucket),
        list_prefix: Some(key),
        facts: Facts {
            prefix: Some(key.to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let allowed = may(engine, caller, read("GetObject")).await?
        && may(engine, caller, list).await?
        && (criteria.tags.is_empty() || may(engine, caller, read("GetObjectTagging")).await?);
    Ok(allowed.then(|| File::of(bucket, file, found.place)))
}

impl File {
    fn of(bucket: &str, l: Listed, place: Place) -> Self {
        let kind = l.class.as_ref().map(|c| c.kind_str().to_string());
        let packing = l.class.as_ref().and_then(|c| c.packing);
        let doubt = l.class.and_then(|c| c.kind.err());
        Self {
            bucket: bucket.to_string(),
            key: l.key,
            version_id: (!l.latest || l.version_id != "null").then_some(l.version_id),
            is_latest: l.latest,
            size: l.size,
            last_modified: iso(l.modified_ms),
            etag: l.etag,
            content_type: l.content_type,
            kind,
            doubt,
            packing,
            sha256: l.sha256,
            metadata: l.meta.into_iter().collect(),
            place: Some(place),
        }
    }
}

/// Searches the buckets this node keeps.
pub async fn search(engine: &Engine, caller: &Caller, q: &Query) -> Result<Answer> {
    let platform = engine.platform();
    let mut names = HashMap::new();
    for b in engine.list_buckets().await? {
        let asked = q.bucket.as_ref().is_none_or(|name| *name == b.name);
        if asked && !closed_to(engine, caller, &b.name).await? {
            names.insert(b.bucket_id, b.name);
        }
    }
    let mut out = Answer::default();
    if names.is_empty() {
        return Ok(out);
    }
    let mut known = Vec::new();
    let mut in_order: Vec<&String> = names.values().collect();
    in_order.sort();
    for name in in_order {
        let settings = engine.bucket_settings(name).await?;
        known.extend(settings.into_iter().flat_map(|(_, c)| c.fields()));
        // What the files stored by an earlier build are is told in the
        // background: until then this search passes them over.
        out.behind |= q.criteria.kind.is_some() && engine.has_unlooked(name).await?;
    }
    out.fields = fields::together(known);
    let asked = Asked {
        criteria: &q.criteria,
        buckets: names.keys().cloned().collect(),
    };
    let until = Instant::now() + LOOKS_FOR;
    let mut after = q.after;
    loop {
        let found = platform.find_files(&asked, after, PAGE).await?;
        out.behind |= found.behind;
        for f in &found.files {
            if out.files.len() == q.limit() || Instant::now() >= until {
                out.upto = after;
                return Ok(out);
            }
            after = Some(f.place);
            if let Some(bucket) = names.get(&f.bucket_id) {
                let file = visible(engine, caller, bucket, f, &q.criteria).await?;
                out.files.extend(file);
            }
        }
        if found.upto.is_none() {
            return Ok(out);
        }
        after = found.upto;
        if out.files.len() == q.limit() || Instant::now() >= until {
            out.upto = after;
            return Ok(out);
        }
    }
}

/// `GET /_search`, and `AssumeRole` beside it: s3s takes one route.
pub(crate) struct Routes {
    assume_role: AssumeRoleRoute,
    access: PlatformAccess,
    engine: Arc<Engine>,
}

impl Routes {
    pub fn new(engine: Arc<Engine>, access: PlatformAccess) -> Self {
        Self {
            assume_role: AssumeRoleRoute::new(engine.platform().clone()),
            access,
            engine,
        }
    }

    async fn search(&self, req: S3Request<Body>) -> S3Result<S3Response<Body>> {
        let slot = req.extensions.get::<Arc<AccessSlot>>();
        if let Some(slot) = slot {
            slot.set_target("SearchFiles", None);
            slot.set_checked(req.credentials.as_ref().map(|c| c.access_key.as_str()));
        }
        let conn = req.extensions.get::<ConnInfo>().copied();
        let caller = self
            .access
            .caller(Signed {
                credentials: req.credentials.as_ref(),
                headers: &req.headers,
                query: req.uri.query(),
                conn: conn.unwrap_or_default(),
                slot: slot.map(|s| s.as_ref()),
            })
            .await?;
        // A public bucket gives its files to whoever knows their names.
        if caller.principal.is_none() {
            return Err(s3s::S3Error::with_message(
                s3s::S3ErrorCode::AccessDenied,
                "A search needs a signed request.",
            ));
        }
        let _place = self.access.permit(&caller)?;
        let answer = async {
            let (mut q, sealed) = Query::parse(req.uri.query())?;
            if let Some(sealed) = sealed {
                let keys = self.engine.platform().listing_keys().await?;
                q.after = Some(open_with(&keys, &sealed)?);
            }
            let found = search(&self.engine, &caller, &q).await?;
            serde_json::to_vec(&found).map_err(|e| Error::Internal(e.to_string()))
        };
        let body = answer.await.map_err(s3err)?;
        Ok(S3Response::new(Body::from(body)))
    }
}

#[async_trait::async_trait]
impl S3Route for Routes {
    fn is_match(
        &self,
        method: &http::Method,
        uri: &http::Uri,
        headers: &http::HeaderMap,
        extensions: &mut http::Extensions,
    ) -> bool {
        is_search(method, uri) || self.assume_role.is_match(method, uri, headers, extensions)
    }

    /// Answered in `call`: each of the two refuses in its own words.
    async fn check_access(&self, _req: &mut S3Request<Body>) -> S3Result<()> {
        Ok(())
    }

    async fn call(&self, req: S3Request<Body>) -> S3Result<S3Response<Body>> {
        if is_search(&req.method, &req.uri) {
            self.search(req).await
        } else {
            self.assume_role.call(req).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forward::tests::{read as text_of, signed};
    use crate::platform::{
        AccessRecord, AuthzRequest, BucketRecord, InstanceKey, KeyEntry, StaticPlatform,
    };
    use crate::server::GuardedService;
    use crate::store::tests::{body, put, raw_db};
    use crate::store::EngineConfig;
    use async_trait::async_trait;
    use parking_lot::Mutex;

    /// A node with an index that is always right: the buckets themselves.
    /// The key `k` may not open what is in `closed/`, nor list `unlisted/`,
    /// and has no rights in the bucket `foreign`.
    struct Node {
        inner: StaticPlatform,
        engine: Mutex<Option<Arc<Engine>>>,
        /// `None` = does not answer.
        others: Mutex<Vec<(&'static str, Option<GuardedService>)>>,
    }

    #[async_trait]
    impl Platform for Node {
        async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>> {
            self.inner.lookup_key(access_key).await
        }
        async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()> {
            let refused = req.bucket == Some("foreign")
                || req.key.is_some_and(|k| k.starts_with("closed/"))
                || req.prefix.is_some_and(|p| p.starts_with("unlisted/"));
            if refused {
                return Err(Error::AccessDenied("not yours".into()));
            }
            Ok(())
        }
        async fn list_buckets(&self) -> Result<Vec<BucketRecord>> {
            self.inner.list_buckets().await
        }
        async fn get_bucket(&self, name: &str) -> Result<Option<BucketRecord>> {
            self.inner.get_bucket(name).await
        }
        async fn create_bucket(&self, record: BucketRecord) -> Result<()> {
            self.inner.create_bucket(record).await
        }
        async fn delete_bucket(&self, name: &str, bucket_id: &str) -> Result<()> {
            self.inner.delete_bucket(name, bucket_id).await
        }
        fn node_secret(&self) -> [u8; 32] {
            self.inner.node_secret()
        }
        async fn listing_keys(&self) -> Result<Vec<[u8; 32]>> {
            Ok(vec![[9; 32]])
        }
        async fn kek(&self, id: Option<&str>) -> Result<InstanceKey> {
            self.inner.kek(id).await
        }
        async fn sts_key(&self, id: Option<&str>) -> Result<InstanceKey> {
            self.inner.sts_key(id).await
        }
        fn access_admit(&self) -> bool {
            true
        }
        fn record_access(&self, _rec: AccessRecord) {}
        fn max_requests_per_key(&self) -> usize {
            0
        }
        async fn other_hosts(&self) -> Result<Vec<String>> {
            let others = self.others.lock();
            Ok(others.iter().map(|(n, _)| n.to_string()).collect())
        }
        async fn forward(&self, node: &str, r: ForwardRequest) -> Result<Forwarded> {
            let others = self.others.lock().clone();
            let (_, service) = others.into_iter().find(|(n, _)| *n == node).unwrap();
            let service = service.ok_or_else(|| Error::NodeUnavailable("it is off".into()))?;
            let req = http::Request::from_parts(r.parts, r.body);
            let served = service.serve_forwarded(req, &r.request_id, "n1".into(), None);
            Ok(Forwarded::Response(served.await.unwrap().ok().unwrap()))
        }
        async fn find_files(
            &self,
            asked: &Asked<'_>,
            after: Option<Place>,
            limit: usize,
        ) -> Result<Found> {
            let engine = self.engine.lock().clone().unwrap();
            let kind = asked.criteria.kind.as_deref();
            let is_it = |l: &Listed| {
                let told = l.class.as_ref().map(|c| c.kind_str());
                kind.is_none() || kind == told
            };
            let mut files = Vec::new();
            for b in engine.list_buckets().await? {
                if !asked.buckets.contains(&b.bucket_id) {
                    continue;
                }
                let start = (String::new(), 0);
                let page = engine.listed_after(&b.name, &b.bucket_id, start, 1000);
                files.extend(page.await?.0.into_iter().filter(is_it).map(|l| FoundFile {
                    bucket_id: b.bucket_id.clone(),
                    place: Place {
                        modified_ms: l.modified_ms,
                        bucket: bucket_number(&b.bucket_id),
                        seq: l.seq,
                    },
                    key: l.key,
                }));
            }
            let part = asked.criteria.name.clone().unwrap_or_default();
            files.retain(|f| f.key.contains(&part) && after.is_none_or(|a| f.place < a));
            files.sort_by(|a, b| b.place.cmp(&a.place));
            let more = files.len() > limit;
            files.truncate(limit);
            Ok(Found {
                upto: files.last().map(|f| f.place).filter(|_| more),
                files,
                behind: false,
            })
        }
    }

    struct Running {
        platform: Arc<Node>,
        engine: Arc<Engine>,
        service: GuardedService,
        _dir: tempfile::TempDir,
    }

    fn node() -> Running {
        let dir = tempfile::tempdir().unwrap();
        let registry = Some(dir.path().join("registry.json"));
        let keys = [("k".to_string(), "s".to_string())];
        let platform = Arc::new(Node {
            inner: StaticPlatform::new(keys, registry).unwrap(),
            engine: Mutex::new(None),
            others: Default::default(),
        });
        let config = EngineConfig::new(dir.path().join("vol"));
        let engine = Engine::open(config, platform.clone()).unwrap();
        *platform.engine.lock() = Some(engine.clone());
        let service = GuardedService::new(
            crate::service::s3_service(engine.clone()),
            engine.clone(),
            ConnInfo::default(),
        );
        Running {
            platform,
            engine,
            service,
            _dir: dir,
        }
    }

    impl Running {
        async fn send(&self, method: &str, uri: &str, body: &str) -> (u16, String) {
            let answer = self.service.clone().serve(signed(method, uri, body)).await;
            text_of(answer.ok().unwrap()).await
        }

        async fn put(&self, files: &[&str]) {
            for f in files {
                let (status, text) = self.send("PUT", &format!("/{f}"), "x").await;
                assert_eq!(status, 200, "{f}: {text}");
                // Files of one moment have no order anybody would expect.
                tokio::time::sleep(Duration::from_millis(3)).await;
            }
        }

        async fn found(&self, query: &str) -> Reply {
            let (status, text) = self.send("GET", &format!("{PATH}?{query}"), "").await;
            assert_eq!(status, 200, "{query}: {text}");
            assert!(!text.contains("\"place\""), "{text}");
            serde_json::from_str(&text).unwrap()
        }

        fn stop(self) {
            self.platform.engine.lock().take();
            self.platform.others.lock().clear();
            self.engine.close();
        }
    }

    fn keys(r: &Reply) -> Vec<&str> {
        r.files.iter().map(|f| f.key.as_str()).collect()
    }

    /// ML 44, ST-O 13: whoever searches sees what listing and opening would
    /// give them, page by page from every node, and learns nothing about the
    /// rest.
    #[tokio::test]
    async fn a_search_shows_only_what_the_caller_may_list_and_open() {
        let (one, two) = (node(), node());
        assert_eq!(one.send("PUT", "/mine", "").await.0, 200);
        assert_eq!(two.send("PUT", "/theirs", "").await.0, 200);
        let other = crate::Principal::default();
        let foreign = one.engine.create_bucket("foreign", &other, false);
        foreign.await.unwrap();
        one.put(&["mine/a.vcf", "mine/unlisted/b.vcf"]).await;
        two.put(&["theirs/c.vcf", "theirs/d.vcf"]).await;
        one.put(&["mine/e.vcf"]).await;
        // Written past the rights of the key, as by somebody else.
        for (bucket, key) in [("mine", "closed/f.vcf"), ("foreign", "g.vcf")] {
            let stored = one.engine.put_object(bucket, key, body(b"x"), put(b"x"));
            stored.await.unwrap();
        }
        two.put(&["theirs/h.txt"]).await;
        let others = vec![("n2", Some(two.service.clone())), ("n3", None)];
        *one.platform.others.lock() = others;

        let all = one.found("name=vcf").await;
        assert_eq!(keys(&all), ["e.vcf", "d.vcf", "c.vcf", "a.vcf"]);
        assert_eq!(all.unavailable, ["n3"]);
        assert!(all.next.is_none() && !all.indexing);
        assert_eq!(all.files[1].bucket, "theirs");

        let mut seen = Vec::new();
        let mut query = "limit=1&name=vcf".to_string();
        loop {
            let page = one.found(&query).await;
            assert!(page.files.len() <= 1);
            seen.extend(keys(&page).into_iter().map(str::to_string));
            let Some(next) = page.next else { break };
            query = format!("after={next}&limit=1&name=vcf");
        }
        assert_eq!(seen, ["e.vcf", "d.vcf", "c.vcf", "a.vcf"]);

        // A filter with a mistake never shows more than was asked for.
        for bad in ["nmae=vcf", "from=wczoraj", "min-size=1GB", "after=x"] {
            let (status, text) = one.send("GET", &format!("{PATH}?{bad}"), "").await;
            assert_eq!(status, 400, "{bad}: {text}");
        }
        let unsigned = http::Request::get(PATH).body(Body::empty()).unwrap();
        let answer = one.service.clone().serve(unsigned).await.ok().unwrap();
        assert_eq!(text_of(answer).await.0, 403);
        one.stop();
        two.stop();
    }

    /// Files stored by an earlier build have no kind until somebody looks at
    /// them: "none found" would be read as "there are none".
    #[tokio::test]
    async fn a_search_by_kind_says_that_files_are_still_being_looked_at() {
        let one = node();
        assert_eq!(one.send("PUT", "/mine", "").await.0, 200);
        one.put(&["mine/a.vcf"]).await;
        let id = one.engine.list_buckets().await.unwrap()[0]
            .bucket_id
            .clone();
        let db = raw_db(&one.engine, &id);
        db.execute("UPDATE versions SET kind = NULL", []).unwrap();
        let found = one.found("kind=unrecognised").await;
        assert!(found.files.is_empty() && found.indexing);
        assert!(!one.found("name=a").await.indexing);
        one.engine.recognise_bucket("mine").await.unwrap();
        let found = one.found("kind=unrecognised").await;
        assert_eq!((keys(&found), found.indexing), (vec!["a.vcf"], false));
        one.stop();
    }

    /// A node that stopped early may have files right behind its place: what
    /// lies beyond it waits, or the next page would skip them.
    #[test]
    fn an_answer_ends_where_the_first_node_stopped_looking() {
        let place = |modified_ms| Place {
            modified_ms,
            bucket: 1,
            seq: 1,
        };
        let file = |ms: i64| File {
            bucket: "b".into(),
            key: ms.to_string(),
            version_id: None,
            is_latest: true,
            size: 0,
            last_modified: iso(ms),
            etag: String::new(),
            content_type: None,
            kind: None,
            doubt: None,
            packing: None,
            sha256: None,
            metadata: BTreeMap::new(),
            place: Some(place(ms)),
        };
        let early = Answer {
            files: vec![file(90)],
            upto: Some(place(50)),
            behind: true,
            fields: Vec::new(),
        };
        let done = Answer {
            files: vec![file(95), file(60), file(40)],
            ..Default::default()
        };
        let keys = |a: &Answer| a.files.iter().map(|f| f.key.clone()).collect::<Vec<_>>();
        let whole = merge(vec![early.clone(), done.clone()], 10);
        assert_eq!(keys(&whole), ["95", "90", "60"]);
        assert_eq!((whole.upto, whole.behind), (Some(place(50)), true));
        let cut = merge(vec![early, done], 2);
        assert_eq!(keys(&cut), ["95", "90"]);
        assert_eq!(cut.upto, Some(place(90)));
    }

    #[test]
    fn a_day_counts_whole_and_the_query_reads_back() {
        let day = |q: &str| Query::parse(Some(q)).unwrap().0.criteria;
        let c = day("from=2026-12-22&to=2026-12-22");
        assert_eq!(c.to_ms.unwrap() - c.from_ms.unwrap(), 86_400_000);
        let c = day("from=2026-12-22T10%3A00%3A00%2B01%3A00");
        assert_eq!(c.from_ms, Some(1_797_930_000_000));
        let (q, after) = Query::parse(Some(
            "name=Pr%C3%B3bka&kind=VCF&min-size=5&meta.operator=OP-*&tag.p=1&versions=true\
             &bucket=b&limit=7&after=xyz&X-Amz-Signature=s",
        ))
        .unwrap();
        assert_eq!(after.as_deref(), Some("xyz"));
        assert_eq!(q.criteria.kind.as_deref(), Some("vcf"));
        assert_eq!(q.criteria.name.as_deref(), Some("Próbka"));
        let again = q.to_params();
        let again: Vec<String> = again
            .iter()
            .map(|(n, v)| format!("{n}={}", urlencoding::encode(v)))
            .collect();
        assert_eq!(Query::parse(Some(&again.join("&"))).unwrap().0, q);
    }
}
