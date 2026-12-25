//! Lets the files of a bucket go whose time in it is over
//! ([`crate::store::keeping`]): for good, or after they were taken to its
//! archive, another bucket of the instance, kept on this node or on any other.
//! Every file is written there by ordinary S3 requests, with the key of
//! whoever set the archive, so its rights, quota, encryption and journal are
//! those of any other write.
//!
//! A copy counts once it was read back from the archive and has the SHA-256
//! of the original, in the same pass that takes the original away, was
//! written out to the archive's disk since ([`ON_DISK`]), and is still there
//! right before that; what an answer to the write says is never enough. The
//! transaction that takes files away looks at each once more
//! (`MetaDb::leave`).

use std::collections::HashMap;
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
use crate::store::clock::full_hour;
use crate::store::engine::BucketHandle;
use crate::store::keeping::{
    self, Copy, Due, Keeping, Leaving, Left, Moving, Problem, Progress, Then, Why,
};
use crate::store::meta::{get_seq, ObjectRecord};
use crate::store::sse::ReadKey;
use crate::store::transfer::SOURCE_SHA256;
use crate::store::volume::now_ms;
use crate::store::Engine;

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
/// Asks the node of a bucket, beside a question about its versioning, to answer
/// when everything it has confirmed so far is on its disk; the answer has it
/// too. An archive may confirm writes sooner (`Durability::Relaxed`), and a
/// copy read back then may come from memory.
pub(crate) const ON_DISK: &str = "x-tentaflow-on-disk";
/// `Host` of the requests: they do not leave the instance.
const HOST: &str = "archive";
/// How often a long pass says how far it is.
const TELLS_EVERY: Duration = Duration::from_secs(60);
/// So many files go at once, or fewer when the first of them has waited for
/// the others so long.
const PORTION: usize = 100;
const PORTION_WAITS: Duration = Duration::from_secs(60);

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
    // Beside the passes: one of them may take days.
    tokio::join!(engine.watch_clock(), passes(&engine, &service));
}

async fn passes(engine: &Arc<Engine>, service: &S3Service) {
    loop {
        full_hour().await;
        if engine.work().is_err() {
            return;
        }
        let buckets = match engine.list_buckets().await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("s3: files past their time: bucket list failed: {e}");
                continue;
            }
        };
        for b in buckets {
            match pass(engine, service, &b.name, now_ms()).await {
                Ok(_) | Err(Error::NoSuchBucket) => {}
                Err(Error::Stopped) => return,
                Err(e) => tracing::warn!(bucket = %b.name, "s3: files past their time stay: {e}"),
            }
        }
    }
}

/// One pass over a bucket at `now`. `None`: nobody set how long its files stay,
/// or none may go yet. While the clock is not to be believed
/// ([`crate::store::clock`]) it only counts them.
pub async fn pass(
    engine: &Arc<Engine>,
    service: &S3Service,
    bucket: &str,
    now: i64,
) -> Result<Option<Progress>> {
    let h = engine.bucket(bucket).await?;
    let Some(keeping) = h.db.config().await?.keeping else {
        return Ok(None);
    };
    if now < keeping.starts_ms() {
        return Ok(None);
    }
    let k = keeping.clone();
    let before = h.db.read(move |c| keeping::progress(c, &k)).await?;
    let before = before.unwrap_or_default();
    let rests_until_ms = engine.look_at_clock(now).await?;
    let mut pass = Pass {
        report: Progress {
            since_ms: keeping.since_ms,
            ran_ms: now,
            rests_until_ms,
            gone: before.gone,
            ..Default::default()
        },
        keeping,
        h,
        now,
        ready: Vec::new(),
        first_ready: Instant::now(),
    };
    let done = pass.run(engine, service).await;
    if let Err(e) = &done {
        if matches!(e, Error::Stopped) {
            return done.map(|()| None);
        }
        // Whoever set it learns of it at the console, not in the log alone.
        pass.report.problem = Some(Why::OwnFault.into());
    }
    pass.tell().await?;
    let why = |p: &Progress| p.problem.as_ref().map(|p| p.why);
    let Pass {
        report, keeping, ..
    } = pass;
    // Once, not every hour it goes on.
    if report.problem.is_some() && why(&report) != why(&before) {
        let details = serde_json::json!({
            "problem": report.problem,
            "waiting": report.waiting,
            "archive": match &keeping.then {
                Then::Archive(archive) => Some(archive),
                Then::Remove => None,
            },
        });
        engine
            .platform()
            .audit(AuditEvent {
                action: "s3.keeping.waits".into(),
                principal: Some(Principal {
                    owner_id: keeping.by,
                    ..Default::default()
                }),
                bucket: bucket.to_string(),
                key: None,
                version_id: None,
                details,
            })
            .await?;
    }
    done.map(|()| Some(report))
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
        way.held(&key, None).await?;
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
    now: i64,
    report: Progress,
    /// Files that can go, those to the archive with a copy just proven, and
    /// since when the first of them waits for the others.
    ready: Vec<Leaving>,
    first_ready: Instant,
}

fn keys_of(files: &[Due]) -> Vec<String> {
    files.iter().map(|f| f.key.clone()).collect()
}

/// What came of taking one file to the archive.
enum Taken {
    Copy(Copy),
    /// It stays for now.
    Not,
    /// None of the others goes either.
    End,
}

impl Pass {
    async fn run(&mut self, engine: &Arc<Engine>, service: &S3Service) -> Result<()> {
        self.count(engine).await?;
        self.tell().await?;
        if self.report.rests_until_ms.is_some() {
            return Ok(());
        }
        self.work(engine, service).await
    }

    /// Why this file does not go, whatever the archive says. `named`: the
    /// files of its page something beyond the store names.
    fn stays(&self, f: &Due, named: &HashMap<String, String>) -> Option<Problem> {
        if f.locked {
            Some(Why::Locked.into())
        } else if f.sealed && matches!(self.keeping.then, Then::Archive(_)) {
            Some(Why::CustomerKey.into())
        } else {
            named.get(&f.key).map(|by| Problem {
                why: Why::NamedElsewhere,
                code: by.clone(),
            })
        }
    }

    /// Of these files, those something beyond the store names, and what.
    async fn named(
        &self,
        engine: &Arc<Engine>,
        keys: Vec<String>,
    ) -> Result<HashMap<String, String>> {
        let bucket = &self.h.record.name;
        engine.platform().named_elsewhere(bucket, &keys).await
    }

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
    async fn count(&mut self, engine: &Arc<Engine>) -> Result<()> {
        let mut after = Some(String::new());
        while let Some(from) = after {
            let page = self.page(from).await?;
            after = page.next;
            let named = self.named(engine, keys_of(&page.files)).await?;
            for f in page.files {
                match self.stays(&f, &named) {
                    Some(why) => self.report.stays(f.key, why),
                    None => self.report.waiting += 1,
                }
            }
        }
        Ok(())
    }

    async fn work(&mut self, engine: &Arc<Engine>, service: &S3Service) -> Result<()> {
        let mut way: Option<Way> = None;
        let mut told = Instant::now();
        let mut after = Some(String::new());
        while let Some(from) = after {
            let page = self.page(from).await?;
            after = page.next;
            let named = self.named(engine, keys_of(&page.files)).await?;
            for f in page.files {
                if self.stays(&f, &named).is_some() {
                    continue;
                }
                // A stopped engine gives the volume away.
                let _work = engine.work()?;
                let copy = match self.keeping.then.clone() {
                    Then::Remove => None,
                    Then::Archive(archive) => {
                        match self.take(engine, service, &mut way, &archive, &f).await? {
                            Taken::Copy(copy) => Some(copy),
                            Taken::Not => continue,
                            Taken::End => return self.let_go(engine, way.as_ref()).await.map(drop),
                        }
                    }
                };
                if self.ready.is_empty() {
                    self.first_ready = Instant::now();
                }
                self.ready.push(Leaving {
                    key: f.key,
                    seq: f.seq,
                    copy,
                });
                let full = self.ready.len() >= PORTION;
                if (full || self.first_ready.elapsed() > PORTION_WAITS)
                    && !self.let_go(engine, way.as_ref()).await?
                {
                    return Ok(());
                }
                if told.elapsed() > TELLS_EVERY {
                    self.tell().await?;
                    told = Instant::now();
                }
            }
        }
        self.let_go(engine, way.as_ref()).await.map(drop)
    }

    /// Takes a file to the archive and proves the copy.
    async fn take(
        &mut self,
        engine: &Arc<Engine>,
        service: &S3Service,
        way: &mut Option<Way>,
        archive: &str,
        f: &Due,
    ) -> Result<Taken> {
        if self.h.db.config().await?.keeping.as_ref() != Some(&self.keeping) {
            return Ok(Taken::End);
        }
        let way = match way {
            Some(way) => way,
            None => match Way::open(engine, service, &self.keeping.by, archive).await {
                Ok(opened) => way.insert(opened),
                Err(Halt::Own(e)) => return Err(e),
                Err(Halt::Problem(p)) => {
                    self.report.problem = Some(p);
                    return Ok(Taken::End);
                }
            },
        };
        let (moving, taken) = match Box::pin(way.carry(&self.h, f)).await {
            Ok(copy) => {
                let moving = Moving {
                    copy: Some(copy.clone()),
                    problem: None,
                };
                (moving, Taken::Copy(copy))
            }
            Err(Missed::Gone) => {
                self.report.waiting = self.report.waiting.saturating_sub(1);
                return Ok(Taken::Not);
            }
            Err(Missed::Halt(Halt::Own(e))) => return Err(e),
            Err(Missed::Halt(Halt::Problem(p))) => {
                // It may be the archive's or this node's end.
                engine.work()?;
                if p.why.stops_all() {
                    self.report.problem = Some(p);
                    return Ok(Taken::End);
                }
                let moving = Moving {
                    copy: f.moving.copy.clone(),
                    problem: Some(p),
                };
                (moving, Taken::Not)
            }
            Err(Missed::Differs(copy)) => {
                let moving = Moving {
                    copy: Some(copy),
                    problem: Some(Why::CopyDiffers.into()),
                };
                (moving, Taken::Not)
            }
        };
        if let Some(p) = &moving.problem {
            self.report.waiting = self.report.waiting.saturating_sub(1);
            self.report.stays(f.key.clone(), p.clone());
        }
        self.h.db.moved(f.key.clone(), f.seq, moving).await?;
        Ok(taken)
    }

    /// Lets the files that are ready go. `false`: the others do not go now.
    async fn let_go(&mut self, engine: &Arc<Engine>, way: Option<&Way>) -> Result<bool> {
        let mut ready = std::mem::take(&mut self.ready);
        if let Some(way) = way.filter(|_| !ready.is_empty()) {
            if let Err(why) = way.settle().await {
                return self.not_now(engine, why);
            }
            let mut there = Vec::with_capacity(ready.len());
            for f in ready {
                let copy = f.copy.as_ref().expect("the archive has a copy of it");
                match way.still_has(copy).await {
                    Ok(true) => there.push(f),
                    // The next pass makes another.
                    Ok(false) => self.h.db.moved(f.key, f.seq, Moving::default()).await?,
                    Err(why) => return self.not_now(engine, why),
                }
            }
            ready = there;
        }
        // A table may have come to name one of them since the page was read.
        let named = self.named(engine, ready.iter().map(|f| f.key.clone()).collect());
        let named = named.await?;
        let (named_now, free): (Vec<Leaving>, Vec<Leaving>) =
            ready.into_iter().partition(|f| named.contains_key(&f.key));
        for f in named_now {
            self.report.waiting = self.report.waiting.saturating_sub(1);
            let by = named[&f.key].clone();
            let why = Problem {
                why: Why::NamedElsewhere,
                code: by,
            };
            self.report.stays(f.key, why);
        }
        let ready = free;
        if ready.is_empty() {
            return Ok(true);
        }
        if !engine.platform().access_admit() {
            tracing::warn!(bucket = %self.h.record.name, "s3: the access log is full: files past their time stay");
            return Ok(false);
        }
        let _work = engine.work()?;
        let began = Instant::now();
        let keys: Vec<String> = ready.iter().map(|f| f.key.clone()).collect();
        let left = engine.leave(&self.h, &self.keeping, ready, self.now);
        let Some(left) = left.await? else {
            return Ok(false);
        };
        for (key, left) in keys.into_iter().zip(left) {
            self.report.waiting = self.report.waiting.saturating_sub(1);
            match left {
                Left::Gone { .. } => self.report.gone += 1,
                Left::Locked => self.report.stays(key, Why::Locked.into()),
                Left::Changed => {}
            }
        }
        engine.give_way(began, 0).await?;
        Ok(true)
    }

    /// The archive does not vouch for the copies.
    fn not_now(&mut self, engine: &Arc<Engine>, why: Halt) -> Result<bool> {
        match why {
            Halt::Own(e) => Err(e),
            Halt::Problem(p) => {
                // It may be this node's end.
                engine.work()?;
                self.report.problem = Some(p);
                Ok(false)
            }
        }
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

/// A file of the archive, as it says itself.
struct There {
    version_id: String,
    sha256: String,
    size: String,
    /// Of all it says about the file.
    seen: String,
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
                agent: "tentaflow-s3/archive".into(),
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

    /// Takes a file there, unless it is there already, and proves the copy.
    async fn carry(&self, h: &Arc<BucketHandle>, f: &Due) -> std::result::Result<Copy, Missed> {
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
        let is_it = |t: &There| t.sha256 == sum && t.size == rec.size.to_string();
        let there = self.held(&key, None).await?.filter(is_it);
        let known = f.moving.copy.as_ref().filter(|c| {
            let same = |t: &There| t.seen == c.seen;
            c.bucket == self.archive
                && c.told.as_ref() == Some(&told)
                && there.as_ref().is_some_and(same)
        });
        let there = match there {
            Some(there) if known.is_some() => there,
            there => {
                match there {
                    Some(t) => {
                        self.describe(&key, &t.version_id, &headers, rec.size)
                            .await?
                    }
                    None if rec.size > WHOLE => {
                        self.write_parts(h, &rec, &key, &headers, &sum).await?
                    }
                    None => self.write(h, &rec, &key, &headers, &sum).await?,
                }
                let written = self.held(&key, None).await?.filter(is_it);
                // Somebody else writes to the archive under this name.
                written.ok_or(Why::Refused)?
            }
        };
        let copy = Copy {
            bucket: self.archive.clone(),
            key,
            version_id: there.version_id,
            told: Some(told),
            seen: there.seen,
        };
        if self.read_back(&copy, rec.size).await? != sum {
            tracing::error!(%bucket, key = %f.key, "s3: the copy in the archive is not the same file");
            return Err(Missed::Differs(copy));
        }
        Ok(copy)
    }

    /// The copies made so far outlive a power cut there.
    async fn settle(&self) -> Step<()> {
        let asked = [(ON_DISK.to_string(), "1".to_string())];
        let answer = self.ask("GET", None, &[("versioning", "")], &asked).await?;
        let done = answer.header(ON_DISK).map(drop);
        done.ok_or_else(|| Why::ArchiveSilent.into())
    }

    /// Whether the archive still has this very copy, described as it was.
    async fn still_has(&self, copy: &Copy) -> Step<bool> {
        let there = self.held(&copy.key, Some(&copy.version_id)).await?;
        Ok(there.is_some_and(|t| t.seen == copy.seen))
    }

    /// What the archive says of its file of this name.
    async fn held(&self, key: &str, version_id: Option<&str>) -> Step<Option<There>> {
        let version = version_id.map(|v| ("versionId", v));
        let call = self.call("HEAD", Some(key), version.as_slice(), &[]);
        let answer = within(0, self.client.pass(&call, s3s::Body::empty(), 0)).await?;
        // The latter: a delete marker by its id.
        if matches!(answer.status, 404 | 405) {
            return Ok(None);
        }
        if !answer.ok() {
            return Err(refusal(answer.status, String::new()));
        }
        let header = |name: &str| answer.header(name).unwrap_or_default();
        Ok(Some(There {
            version_id: header("x-amz-version-id"),
            sha256: header(&format!("x-amz-meta-{SOURCE_SHA256}")),
            size: header("content-length"),
            seen: fingerprint(&about(&answer)),
        }))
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

/// What an answer says about the file, but for the time the file has in the
/// archive: that is the archive's own.
fn about(answer: &Answer) -> Vec<(String, String)> {
    const NAMES: [&str; 9] = [
        "content-length",
        "etag",
        "content-type",
        "content-encoding",
        "content-disposition",
        "content-language",
        "cache-control",
        "expires",
        "x-amz-tagging-count",
    ];
    let mut out = answer.headers_below("");
    out.retain(|(name, _)| match name.strip_prefix("x-amz-meta-") {
        Some(own) => own != keeping::KEEP_DAYS,
        None => NAMES.contains(&name.as_str()),
    });
    out.sort_unstable();
    out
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
