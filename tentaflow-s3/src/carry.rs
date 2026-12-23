//! Takes the files whose time in a bucket is over to its archive
//! ([`crate::store::keeping`]): another bucket of the instance, kept on this
//! node or on any other. Every file is written there by ordinary S3 requests,
//! with the key of whoever set the archive, so its rights, quota, encryption
//! and journal are those of any other write.
//!
//! A copy counts once it was read back from the archive and has the SHA-256
//! of the original; what an answer to the write says is never enough. The
//! original stays where it is: nothing here deletes anything.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::StreamExt;
use http_body_util::BodyExt;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::forward::{Placement, S3Service};
use crate::local::{Answer, LocalClient};
use crate::platform::{AuditEvent, Principal};
use crate::sign::Unsigned;
use crate::store::checksum::b64;
use crate::store::engine::BucketHandle;
use crate::store::keeping::{self, Copy, Due, Keeping, Moving, Problem, Progress, Then, Why};
use crate::store::meta::{get_seq, ObjectRecord};
use crate::store::sse::ReadKey;
use crate::store::transfer::SOURCE_SHA256;
use crate::store::volume::now_ms;
use crate::store::Engine;

const HOUR_MS: i64 = 3_600_000;
/// The largest file sent in one piece, and the parts a larger one is sent in:
/// ten thousand of them make the largest file S3 knows.
#[cfg(not(test))]
const WHOLE: u64 = 5 << 30;
#[cfg(not(test))]
const PART: u64 = 1 << 30;
#[cfg(test)]
const WHOLE: u64 = 256 << 10;
#[cfg(test)]
const PART: u64 = 64 << 10;
const MAX_KEY: usize = 1024;
/// `Host` of the requests: they do not leave the instance.
const HOST: &str = "archive";
/// How often a long pass says how far it is.
const TELLS_EVERY: Duration = Duration::from_secs(60);

/// Why a file did not get to the archive.
enum Halt {
    Problem(Problem),
    /// This node's own trouble: the pass ends and the next one goes on.
    Own(Error),
}

impl From<Error> for Halt {
    fn from(e: Error) -> Self {
        Self::Own(e)
    }
}

impl From<Why> for Halt {
    fn from(why: Why) -> Self {
        Self::Problem(why.into())
    }
}

type Step<T> = std::result::Result<T, Halt>;

/// Goes through the buckets of this node every full hour, one file after
/// another, until the engine closes. The host spawns it and aborts it on
/// shutdown.
pub async fn run(engine: Arc<Engine>, service: S3Service) {
    loop {
        let left = HOUR_MS - now_ms().rem_euclid(HOUR_MS);
        tokio::time::sleep(Duration::from_millis(left as u64)).await;
        if engine.work().is_err() {
            return;
        }
        let buckets = match engine.list_buckets().await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("s3: archiving: bucket list failed: {e}");
                continue;
            }
        };
        for b in buckets {
            match archive_bucket(&engine, &service, &b.name, now_ms()).await {
                Ok(_) | Err(Error::NoSuchBucket) => {}
                Err(Error::Stopped) => return,
                Err(e) => tracing::warn!(bucket = %b.name, "s3: archiving stopped: {e}"),
            }
        }
    }
}

/// One pass over a bucket at `now`. `None`: it has no archive, or no file may
/// go there yet.
pub async fn archive_bucket(
    engine: &Arc<Engine>,
    service: &S3Service,
    bucket: &str,
    now: i64,
) -> Result<Option<Progress>> {
    let h = engine.bucket(bucket).await?;
    let Some(keeping) = h.db.config().await?.keeping else {
        return Ok(None);
    };
    let Then::Archive(archive) = keeping.then.clone() else {
        return Ok(None);
    };
    if now < keeping.starts_ms() {
        return Ok(None);
    }
    let mut pass = Pass {
        report: Progress {
            ran_ms: now,
            archive: archive.clone(),
            ..Default::default()
        },
        keeping,
        archive,
        h,
        now,
    };
    pass.count().await?;
    pass.tell().await?;
    let (files, bytes) = pass.carry_all(engine, service).await?;
    pass.tell().await?;
    if files > 0 || pass.report.problem.is_some() {
        let details = serde_json::json!({
            "archive": pass.archive,
            "copied": files,
            "bytes": bytes,
            "waiting": pass.report.waiting,
            "staying": pass.report.staying,
            "problem": pass.report.problem,
        });
        engine
            .platform()
            .audit(AuditEvent {
                action: "s3.keeping.archive".into(),
                principal: Some(Principal {
                    owner_id: pass.keeping.by.clone(),
                    ..Default::default()
                }),
                bucket: bucket.to_string(),
                key: None,
                version_id: None,
                details,
            })
            .await?;
    }
    Ok(Some(pass.report))
}

/// What would keep every file of `bucket` from going to this archive with the
/// rights of `by`: asked before somebody sets it. Leaves nothing there.
pub async fn try_archive(
    engine: &Arc<Engine>,
    service: &S3Service,
    by: &str,
    bucket: &str,
    archive: &str,
) -> Result<Option<Problem>> {
    let tried = async {
        let way = Way::open(engine, service, by, archive).await?;
        let key = format!("{bucket}/x");
        way.held(&key, "", 0).await?;
        let begun = way.ask("POST", Some(&key), &[("uploads", "")], &[]).await?;
        let id = text_of(&begun.body, "UploadId").ok_or(Why::Refused)?;
        way.ask("DELETE", Some(&key), &[("uploadId", id.as_str())], &[])
            .await
    };
    match tried.await {
        Ok(_) => Ok(None),
        Err(Halt::Own(e)) => Err(e),
        // What it says about one file, it says about its name.
        Err(Halt::Problem(p)) => Ok(Some(p).filter(|p| p.why.stops_all())),
    }
}

struct Pass {
    h: Arc<BucketHandle>,
    keeping: Keeping,
    archive: String,
    now: i64,
    report: Progress,
}

/// Why this file does not go, whatever the archive says.
fn stays(f: &Due) -> Option<Why> {
    if f.locked {
        Some(Why::Locked)
    } else if f.sealed {
        Some(Why::CustomerKey)
    } else {
        None
    }
}

impl Pass {
    async fn page(&self, after: String) -> Result<keeping::DuePage> {
        let (keeping, now) = (self.keeping.clone(), self.now);
        let page = move |c: &rusqlite::Connection| keeping::due(c, &keeping, now, &after);
        self.h.db.read(page).await
    }

    async fn tell(&self) -> Result<()> {
        self.h.db.keeping_ran(self.report.clone()).await
    }

    /// What there is to do, before any of it is done: a first pass over a
    /// large bucket takes days.
    async fn count(&mut self) -> Result<()> {
        let mut after = Some(String::new());
        while let Some(from) = after {
            let page = self.page(from).await?;
            after = page.next;
            for f in page.files {
                if let Some(why) = stays(&f) {
                    self.report.stays(f.key, why.into());
                } else if f.moving.is_in(&self.archive) {
                    self.report.copied += 1;
                } else {
                    self.report.waiting += 1;
                }
            }
        }
        Ok(())
    }

    /// Files and bytes newly in the archive.
    async fn carry_all(&mut self, engine: &Arc<Engine>, service: &S3Service) -> Result<(u64, u64)> {
        let (mut files, mut bytes) = (0, 0);
        let mut way: Option<Way> = None;
        let mut told = Instant::now();
        let mut after = Some(String::new());
        while let Some(from) = after {
            let page = self.page(from).await?;
            after = page.next;
            for f in page.files {
                if stays(&f).is_some() || f.moving.is_in(&self.archive) {
                    continue;
                }
                // A stopped engine gives the volume away.
                let _work = engine.work()?;
                if self.h.db.config().await?.keeping.as_ref() != Some(&self.keeping) {
                    return Ok((files, bytes));
                }
                if way.is_none() {
                    let opened = Way::open(engine, service, &self.keeping.by, &self.archive).await;
                    match opened {
                        Ok(w) => way = Some(w),
                        Err(Halt::Own(e)) => return Err(e),
                        Err(Halt::Problem(p)) => {
                            self.report.problem = Some(p);
                            return Ok((files, bytes));
                        }
                    }
                }
                let way = way.as_ref().expect("opened above");
                let moving = match Box::pin(way.carry(&self.h, &f)).await {
                    Ok((copy, size)) => {
                        files += 1;
                        bytes += size;
                        self.report.copied += 1;
                        Moving {
                            copy: Some(copy),
                            problem: None,
                        }
                    }
                    Err(Missed::Gone) => {
                        self.report.waiting = self.report.waiting.saturating_sub(1);
                        continue;
                    }
                    Err(Missed::Halt(Halt::Own(e))) => return Err(e),
                    Err(Missed::Halt(Halt::Problem(p))) => {
                        // It may be the archive's or this node's end.
                        engine.work()?;
                        if p.why.stops_all() {
                            self.report.problem = Some(p);
                            return Ok((files, bytes));
                        }
                        self.report.stays(f.key.clone(), p.clone());
                        Moving {
                            copy: f.moving.copy.clone(),
                            problem: Some(p),
                        }
                    }
                    Err(Missed::Differs(copy)) => {
                        self.report.stays(f.key.clone(), Why::CopyDiffers.into());
                        Moving {
                            copy: Some(copy),
                            problem: Some(Why::CopyDiffers.into()),
                        }
                    }
                };
                self.report.waiting = self.report.waiting.saturating_sub(1);
                self.h.db.moved(f.key, f.seq, moving).await?;
                if told.elapsed() > TELLS_EVERY {
                    self.tell().await?;
                    told = Instant::now();
                }
            }
        }
        Ok((files, bytes))
    }
}

/// Why there is no copy that counts.
enum Missed {
    /// The file was replaced or deleted meanwhile.
    Gone,
    Halt(Halt),
    /// There is one, and it is not the same file.
    Differs(Copy),
}

impl<T: Into<Halt>> From<T> for Missed {
    fn from(why: T) -> Self {
        Self::Halt(why.into())
    }
}

/// An archive that can be written to.
struct Way {
    client: LocalClient,
    archive: String,
    /// So many of the bodies under way on this node are its own.
    own: usize,
}

impl Way {
    async fn open(
        engine: &Arc<Engine>,
        service: &S3Service,
        by: &str,
        archive: &str,
    ) -> Step<Self> {
        let platform = engine.platform();
        let (access_key, secret) = platform.key_of(by).await?.ok_or(Why::Nobody)?;
        let here = matches!(platform.placement(archive).await?, Placement::Here);
        let way = Self {
            client: LocalClient {
                service: service.clone(),
                engine: engine.clone(),
                access_key,
                secret,
                region: engine.region().to_string(),
                agent: "tentaflow-s3/archive",
                bucket: None,
            },
            archive: archive.to_string(),
            own: usize::from(here),
        };
        let answer = way.ask("GET", None, &[("versioning", "")], &[]).await?;
        if text_of(&answer.body, "Status").as_deref() != Some("Enabled") {
            return Err(Why::ArchiveUnversioned.into());
        }
        Ok(way)
    }

    fn call<'a>(
        &'a self,
        method: &'a str,
        key: Option<&'a str>,
        query: &[(&str, &str)],
        headers: &[(String, String)],
    ) -> Unsigned<'a> {
        let query = query.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        Unsigned {
            method,
            host: HOST,
            bucket: &self.archive,
            key,
            query: query.collect(),
            headers: headers.to_vec(),
        }
    }

    /// Sends a request and takes a refusal for the archive's word.
    async fn send(&self, call: Unsigned<'_>, body: s3s::Body, length: u64) -> Step<Answer> {
        let answer = within(length, self.client.pass(&call, body, length)).await?;
        // An operation that answers before it is done may still fail in the
        // body of a 200.
        if answer.ok() && !is_error(&answer.body) {
            return Ok(answer);
        }
        let code = text_of(&answer.body, "Code").unwrap_or_default();
        Err(refusal(answer.status, code))
    }

    async fn ask(
        &self,
        method: &str,
        key: Option<&str>,
        query: &[(&str, &str)],
        headers: &[(String, String)],
    ) -> Step<Answer> {
        let call = self.call(method, key, query, headers);
        self.send(call, s3s::Body::empty(), 0).await
    }

    /// Takes a file there and proves the copy. Its place and its size.
    async fn carry(
        &self,
        h: &Arc<BucketHandle>,
        f: &Due,
    ) -> std::result::Result<(Copy, u64), Missed> {
        let engine = &self.client.engine;
        let bucket = h.record.name.as_str();
        let key = format!("{bucket}/{}", f.key);
        if f.key.starts_with(&format!("{}/{bucket}/", self.archive)) {
            return Err(Why::CameBack.into());
        }
        if key.len() > MAX_KEY {
            return Err(Why::NameTooLong.into());
        }
        let (name, seq) = (f.key.clone(), f.seq);
        let rec = h.db.read(move |c| get_seq(c, &name, seq)).await?;
        let Some(rec) = rec.filter(|r| r.is_latest) else {
            return Err(Missed::Gone);
        };
        let sum = engine.sum_of(h, &rec).await.map_err(|e| damaged(&rec, e))?;
        let Some(sum) = sum else {
            return Err(Missed::Gone);
        };
        let headers = described(&rec, &sum);
        let told = fingerprint(&headers);
        let same = |c: &Copy| c.bucket == self.archive && c.told.as_ref() == Some(&told);
        let version_id = match self.held(&key, &sum, rec.size).await? {
            Some(v) if f.moving.copy.as_ref().is_some_and(same) => v,
            there => {
                match there {
                    Some(v) => self.describe(&key, &v, &headers, rec.size).await?,
                    None if rec.size > WHOLE => {
                        self.write_parts(h, &rec, &key, &headers, &sum).await?
                    }
                    None => self.write(h, &rec, &key, &headers, &sum).await?,
                }
                let written = self.held(&key, &sum, rec.size).await?;
                // Somebody else writes to the archive under this name.
                written.ok_or(Why::Refused)?
            }
        };
        let copy = Copy {
            bucket: self.archive.clone(),
            key,
            version_id,
            told: Some(told),
        };
        if self.read_back(&copy, rec.size).await? != sum {
            tracing::error!(%bucket, key = %f.key, "s3: the copy in the archive is not the same file");
            return Err(Missed::Differs(copy));
        }
        Ok((copy, rec.size))
    }

    /// The version id of the archive's file of this name, when it says that it
    /// is this one.
    async fn held(&self, key: &str, sum: &str, size: u64) -> Step<Option<String>> {
        let call = self.call("HEAD", Some(key), &[], &[]);
        let answer = within(0, self.client.pass(&call, s3s::Body::empty(), 0)).await?;
        if answer.status == 404 {
            return Ok(None);
        }
        if !answer.ok() {
            return Err(refusal(answer.status, String::new()));
        }
        let header = |name: &str| answer.header(name).unwrap_or_default();
        let same = header(&format!("x-amz-meta-{SOURCE_SHA256}")) == sum
            && header("content-length") == size.to_string();
        Ok(same.then(|| header("x-amz-version-id")))
    }

    async fn write(
        &self,
        h: &BucketHandle,
        rec: &ObjectRecord,
        key: &str,
        headers: &[(String, String)],
        sum: &str,
    ) -> Step<()> {
        let mut headers = headers.to_vec();
        let raw = hex::decode(sum).map_err(|e| Error::Internal(e.to_string()))?;
        headers.push(("x-amz-checksum-sha256".into(), b64(&raw)));
        let source = self.source(h, rec).await?;
        let call = self.call("PUT", Some(key), &[], &headers);
        let sent = self.send(call, source.body(0, rec.size)?, rec.size).await;
        source.check(sent, sum).map(drop)
    }

    async fn write_parts(
        &self,
        h: &BucketHandle,
        rec: &ObjectRecord,
        key: &str,
        headers: &[(String, String)],
        sum: &str,
    ) -> Step<()> {
        let begun = self
            .ask("POST", Some(key), &[("uploads", "")], headers)
            .await?;
        let id = text_of(&begun.body, "UploadId").ok_or(Why::Refused)?;
        let done = self.send_parts(h, rec, key, &id, sum).await;
        if done.is_err() {
            // What came of the parts so far is of no use to anybody.
            let query = [("uploadId", id.as_str())];
            if let Err(Halt::Problem(p)) = self.ask("DELETE", Some(key), &query, &[]).await {
                tracing::warn!(archive = %self.archive, %key, "s3: parts left there: {p:?}");
            }
        }
        done
    }

    async fn send_parts(
        &self,
        h: &BucketHandle,
        rec: &ObjectRecord,
        key: &str,
        id: &str,
        sum: &str,
    ) -> Step<()> {
        let source = self.source(h, rec).await?;
        let mut parts = String::new();
        let mut at = 0;
        let mut number = 0;
        while at < rec.size {
            let end = (at + PART).min(rec.size);
            number += 1;
            let text = number.to_string();
            let query = [("partNumber", text.as_str()), ("uploadId", id)];
            let call = self.call("PUT", Some(key), &query, &[]);
            let sent = self.send(call, source.body(at, end)?, end - at).await;
            let answer = source.read(sent)?;
            let etag = answer.header("etag").unwrap_or_default();
            parts.push_str(&format!(
                "<Part><PartNumber>{number}</PartNumber><ETag>{etag}</ETag></Part>"
            ));
            at = end;
        }
        source.check(Ok(()), sum)?;
        let body = format!("<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>");
        let length = body.len() as u64;
        let call = self.call("POST", Some(key), &[("uploadId", id)], &[]);
        // The archive may read all of it once more before it answers.
        within(rec.size, async {
            Ok(self.send(call, Bytes::from(body).into(), length).await)
        })
        .await?
        .map(drop)
    }

    /// Describes the copy that is there like the original.
    async fn describe(
        &self,
        key: &str,
        version_id: &str,
        headers: &[(String, String)],
        size: u64,
    ) -> Step<()> {
        let path: Vec<_> = key.split('/').map(urlencoding::encode).collect();
        let mut headers = headers.to_vec();
        for (name, value) in [
            (
                "x-amz-copy-source",
                format!("{}/{}?versionId={version_id}", self.archive, path.join("/")),
            ),
            ("x-amz-metadata-directive", "REPLACE".into()),
            ("x-amz-tagging-directive", "REPLACE".into()),
        ] {
            headers.push((name.into(), value));
        }
        let call = self.call("PUT", Some(key), &[], &headers);
        within(size, async {
            Ok(self.send(call, s3s::Body::empty(), 0).await)
        })
        .await?
        .map(drop)
    }

    /// The SHA-256 of the copy as the archive gives it out.
    async fn read_back(&self, copy: &Copy, size: u64) -> Step<String> {
        let query = [("versionId", copy.version_id.as_str())];
        let call = self.call("GET", Some(&copy.key), &query, &[]);
        let answer = within(size, self.client.open(&call)).await?;
        let status = answer.status().as_u16();
        let mut body = answer.into_body();
        if status != 200 {
            let whole = http_body_util::Limited::new(body, 64 << 10);
            let text = whole.collect().await.map(|b| b.to_bytes());
            let code = text.ok().and_then(|b| text_of(&b, "Code"));
            return Err(refusal(status, code.unwrap_or_default()));
        }
        let mut sum = Sha256::new();
        loop {
            let began = Instant::now();
            let frame = within(0, async { Ok(body.frame().await) }).await?;
            let Some(frame) = frame else {
                return Ok(hex::encode(sum.finalize()));
            };
            let frame = frame.map_err(|e| silent(&e))?;
            if let Some(block) = frame.data_ref() {
                sum.update(block);
            }
            self.client.engine.give_way(began, self.own).await?;
        }
    }

    async fn source(&self, h: &BucketHandle, rec: &ObjectRecord) -> Step<Source> {
        let engine = self.client.engine.clone();
        let id = h.record.bucket_id.clone();
        let key = engine.read_key(&id, rec, None).await;
        Ok(Source {
            key: key.map_err(|e| damaged(rec, e))?,
            engine,
            bucket_id: id,
            rec: rec.clone(),
            own: self.own,
            seen: Arc::new(Mutex::new(Seen {
                sum: Sha256::new(),
                broken: false,
            })),
        })
    }
}

/// The original while it is sent, from its beginning to its end.
struct Source {
    engine: Arc<Engine>,
    bucket_id: String,
    rec: ObjectRecord,
    key: Option<Arc<ReadKey>>,
    own: usize,
    seen: Arc<Mutex<Seen>>,
}

struct Seen {
    sum: Sha256,
    broken: bool,
}

impl Source {
    fn body(&self, start: u64, end: u64) -> Step<s3s::Body> {
        if start == end {
            return Ok(s3s::Body::empty());
        }
        let stream =
            self.engine
                .read_stream(&self.bucket_id, &self.rec, start, end, self.key.clone());
        let stream = stream.map_err(|e| damaged(&self.rec, e))?;
        let (engine, seen, own) = (self.engine.clone(), self.seen.clone(), self.own);
        let blocks = futures::stream::unfold(stream, move |mut stream| {
            let (engine, seen) = (engine.clone(), seen.clone());
            async move {
                let began = Instant::now();
                let block = stream.next().await?;
                let block = match block {
                    Ok(b) => {
                        seen.lock().sum.update(&b);
                        let going = engine.give_way(began, own).await;
                        going.map(|()| b).map_err(std::io::Error::other)
                    }
                    Err(e) => {
                        tracing::error!("s3: archiving: the file does not read: {e}");
                        seen.lock().broken = true;
                        Err(e)
                    }
                };
                Some((block, stream))
            }
        });
        Ok(s3s::dto::StreamingBlob::wrap(blocks).into())
    }

    /// A file that did not read is not the archive's fault.
    fn read<T>(&self, sent: Step<T>) -> Step<T> {
        match sent {
            Err(_) if self.seen.lock().broken => Err(Why::Damaged.into()),
            sent => sent,
        }
    }

    /// Nor is one that is not what it was when it was stored.
    fn check<T>(&self, sent: Step<T>, sum: &str) -> Step<T> {
        let refused = !matches!(&sent, Err(Halt::Problem(p)) if p.why.stops_all());
        let seen = hex::encode(self.seen.lock().sum.clone().finalize());
        if refused && seen != sum && !self.seen.lock().broken {
            tracing::error!(key = %self.rec.key, "s3: archiving: the file changed since it was stored");
            return Err(Why::Damaged.into());
        }
        self.read(sent)
    }
}

/// The trouble is with the original.
fn damaged(rec: &ObjectRecord, e: Error) -> Halt {
    if matches!(e, Error::Stopped) {
        return e.into();
    }
    tracing::error!(key = %rec.key, "s3: archiving: the file does not read: {e}");
    Why::Damaged.into()
}

fn silent(e: &dyn std::fmt::Display) -> Halt {
    tracing::warn!("s3: archiving: no answer from the archive: {e}");
    Why::ArchiveSilent.into()
}

/// Waits for the archive: ten minutes, and longer for more bytes.
async fn within<T>(bytes: u64, work: impl std::future::Future<Output = Result<T>>) -> Step<T> {
    let limit = Duration::from_secs(600 + bytes / (256 << 10));
    match tokio::time::timeout(limit, work).await {
        Ok(Ok(t)) => Ok(t),
        Ok(Err(e)) => Err(silent(&e)),
        Err(e) => Err(silent(&e)),
    }
}

/// What a refusal of the archive means: for one file, or for all of them.
fn refusal(status: u16, code: String) -> Halt {
    let why = match (status, code.as_str()) {
        (_, "NoSuchBucket") => Why::ArchiveGone,
        (_, "QuotaExceeded") => Why::ArchiveFull,
        (401 | 403, _) => Why::ArchiveDenied,
        (500.., _) => Why::ArchiveSilent,
        _ => Why::Refused,
    };
    Halt::Problem(Problem { why, code })
}

/// The headers a copy is described with: those of the original, and the
/// SHA-256 of the file, which the archive can be asked for later.
fn described(rec: &ObjectRecord, sum: &str) -> Vec<(String, String)> {
    let m = &rec.meta;
    let mut out: Vec<(String, String)> = [
        ("content-type", &m.content_type),
        ("content-encoding", &m.content_encoding),
        ("content-disposition", &m.content_disposition),
        ("content-language", &m.content_language),
        ("cache-control", &m.cache_control),
        ("expires", &m.expires),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name.to_string(), value.clone()?)))
    .collect();
    let own = [keeping::KEEP_DAYS, SOURCE_SHA256];
    for (name, value) in m
        .user_meta
        .iter()
        .filter(|(n, _)| !own.contains(&n.as_str()))
    {
        out.push((format!("x-amz-meta-{name}"), header_text(value)));
    }
    out.push((format!("x-amz-meta-{SOURCE_SHA256}"), sum.to_string()));
    if !rec.tags.is_empty() {
        let tags = rec.tags.iter().map(|(k, v)| {
            let (k, v) = (urlencoding::encode(k), urlencoding::encode(v));
            format!("{k}={v}")
        });
        let tags = tags.collect::<Vec<_>>().join("&");
        out.push(("x-amz-tagging".into(), tags));
    }
    out
}

/// A metadata value as a header carries it (RFC 2047), so that it arrives as
/// it is.
fn header_text(value: &str) -> String {
    let plain = value.bytes().all(|b| (0x20..0x7f).contains(&b));
    if plain && value.trim() == value && !value.starts_with("=?") {
        return value.to_string();
    }
    format!("=?UTF-8?B?{}?=", b64(value.as_bytes()))
}

fn fingerprint(headers: &[(String, String)]) -> String {
    let mut sum = Sha256::new();
    for text in headers.iter().flat_map(|(k, v)| [k, v]) {
        sum.update((text.len() as u64).to_le_bytes());
        sum.update(text);
    }
    hex::encode(sum.finalize())
}

/// The text of the first element of this name in an answer of the store.
fn text_of(xml: &[u8], name: &str) -> Option<String> {
    let xml = std::str::from_utf8(xml).ok()?;
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    rest.split_once("</").map(|(text, _)| text.to_string())
}

fn is_error(xml: &[u8]) -> bool {
    text_of(xml, "Error").is_some()
}

#[cfg(test)]
#[path = "carry_tests.rs"]
mod tests;
