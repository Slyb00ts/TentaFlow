// =============================================================================
// File: s3/governance.rs - the files of the buckets this node keeps in the
//       data catalogue, each write with an assessment of its own.
//
//       Two halves, neither waiting for the other. The inventory compares a
//       bucket with the catalogue: what was written since the last look first,
//       then, when the bucket changed, all of it page by page, which also
//       finds what was deleted. The feed offers catalogued writes to the
//       reading lanes of the catalogue and holds a bounded share of their
//       queue. Both work in short turns, so no bucket keeps the others waiting.
//
//       An asset is an object from its first write to its deletion; a file
//       made later under the same name is another asset. Its version is one
//       persisted write. The digest is that of the content, or of the record
//       of the write where the content cannot be read here (`Digest`).
//
//       Only files leave the engine for the local detector. Logs name buckets
//       and writes by their ids, never a key or a file.
// =============================================================================

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use tentaflow_protocol::compliance::TaskInput;
use tentaflow_s3::store::inventory::{After, BucketMark, HeldObject};
use tentaflow_s3::store::Engine;
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::compliance::governance::discovery::{Intake, Work, MAX_SOURCE_BYTES};
use crate::compliance::governance::{catalog, commit, digest, Error, Result};
use crate::db::repository::s3 as repo;
use crate::db::DbPool;
use crate::flow_engine::dispatcher::{FlowActor, FlowOrigin};

const KIND: &str = "s3_object";
const PAGE: usize = 500;
/// How often the buckets are asked whether they changed.
const PACE: Duration = Duration::from_secs(15);
/// Between two rounds while work is left.
const BREATH: Duration = Duration::from_secs(1);
/// What one bucket may take of a round for each half of the work.
const TURN: Duration = Duration::from_secs(5);
/// Between two passes over a bucket that changed, or over its assessments.
const REST: Duration = Duration::from_secs(120);
/// Between two passes over a bucket that did not: they repair what the
/// catalogue lost, for instance to a clock that was set back.
const RECHECK: Duration = Duration::from_secs(3600);
/// A pass over a large bucket is followed by a rest this many times as long.
const SHARE: u32 = 20;
/// Files of all buckets waiting in the lanes at once.
const QUEUED: usize = 32;
/// Content read for its digest and kept for the lanes, so that they do not
/// read it again; above this they do.
const KEPT_KIB: usize = 128 * 1024;
/// Writes remembered as unreadable per bucket. The rest get their turn once
/// these are catalogued.
const UNREAD: usize = 10_000;

/// Why the content of a write cannot be read here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Unread {
    /// Its client keeps the key (SSE-C).
    CustomerEncrypted,
    FileSizeLimit,
    /// The storage has failed to give it back in more than one pass.
    StorageUnreadable,
}

impl Unread {
    fn reason(self) -> &'static str {
        match self {
            Self::CustomerEncrypted => "customer_encrypted",
            Self::FileSizeLimit => "file_size_limit",
            Self::StorageUnreadable => "storage_unreadable",
        }
    }
}

/// What the catalogued digest of a write was taken from. The first two kinds
/// of `Unread` last as long as the write; the third gives way to the content
/// once that can be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Digest {
    Content,
    Record(Unread),
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    node: String,
    size: u64,
    mime: String,
    digest: Digest,
}

/// A bucket this node keeps, on a running instance.
struct Bucket {
    instance: String,
    name: String,
    id: String,
    org: String,
    /// `user:<id>` or `key:<api key uid>`.
    owner: String,
    engine: Arc<Engine>,
}

/// One write of an object as the lanes need it.
struct File {
    key: String,
    write: String,
    mime: String,
    digest: Digest,
}

/// A digest the catalogue has for a write.
struct Known {
    digest: String,
    basis: Digest,
}

enum Stage {
    /// Files of the bucket up to this key are in the catalogue.
    Files(String),
    /// Assets up to this native id are still in the bucket.
    Assets(String),
}

/// A pass over a whole bucket, done in turns.
struct Pass {
    mark: BucketMark,
    stage: Stage,
    spent: Duration,
    unread: HashSet<String>,
}

/// How far the work on one bucket is.
struct Progress {
    engine: Weak<Engine>,
    /// The bucket as the last quick look and the last full pass found it.
    looked: Option<BucketMark>,
    passed: Option<BucketMark>,
    newest: (i64, String),
    pass: Option<Pass>,
    ended: Option<(Instant, Duration)>,
    /// What the last full pass could not read, and how many in a row left some.
    unread: HashSet<String>,
    attempts: u32,
    fed: String,
    feeding: Duration,
    feed_at: Instant,
    failure: Option<String>,
}

impl Progress {
    fn new(engine: &Arc<Engine>, mark: &BucketMark) -> Self {
        Self {
            engine: Arc::downgrade(engine),
            looked: Some(*mark),
            passed: None,
            newest: (mark.newest_ms, String::new()),
            pass: None,
            ended: None,
            unread: HashSet::new(),
            attempts: 0,
            fed: String::new(),
            feeding: Duration::ZERO,
            feed_at: Instant::now(),
            failure: None,
        }
    }

    fn pass_due(&self, mark: &BucketMark) -> bool {
        let Some((ended, spent)) = self.ended else {
            return true;
        };
        let rest = if self.passed != Some(*mark) {
            REST
        } else if self.unread.is_empty() {
            RECHECK
        } else {
            RECHECK.min(REST * 2u32.pow(self.attempts.min(5)))
        };
        ended.elapsed() >= rest.max(spent * SHARE)
    }
}

pub(crate) fn start(db: DbPool) {
    tokio::spawn(async move {
        let mut sweep = Sweep::new(db);
        loop {
            let round = tokio::task::spawn_blocking(move || {
                let busy = sweep.round();
                (sweep, busy)
            });
            let Ok((back, busy)) = round.await else {
                tracing::error!("the catalogue of S3 files stopped");
                return;
            };
            sweep = back;
            tokio::time::sleep(if busy { BREATH } else { PACE }).await;
        }
    });
}

struct Sweep {
    db: DbPool,
    slots: Arc<Semaphore>,
    kept: Arc<Semaphore>,
    progress: HashMap<String, Progress>,
    /// Which bucket comes first, so that the free places go round.
    first: usize,
    /// The registry of buckets as the catalogue was last compared with it.
    registry: Option<u64>,
}

/// What one round works with.
struct Desk {
    db: DbPool,
    node: String,
    slots: Arc<Semaphore>,
    kept: Arc<Semaphore>,
    runtime: Handle,
    intake: OnceCell<Option<Intake>>,
}

impl Sweep {
    fn new(db: DbPool) -> Self {
        Self {
            db,
            slots: Arc::new(Semaphore::new(QUEUED)),
            kept: Arc::new(Semaphore::new(KEPT_KIB)),
            progress: HashMap::new(),
            first: 0,
            registry: None,
        }
    }

    fn desk(&self) -> Desk {
        Desk {
            db: self.db.clone(),
            node: super::local_node_id(),
            slots: self.slots.clone(),
            kept: self.kept.clone(),
            runtime: Handle::current(),
            intake: OnceCell::new(),
        }
    }

    /// One turn for every bucket. Runs on a thread that may block; the answer
    /// is whether work is left.
    fn round(&mut self) -> bool {
        let desk = self.desk();
        let mut buckets = match desk.buckets() {
            Ok(buckets) => buckets,
            Err(error) => {
                tracing::warn!(%error, "S3 buckets are not catalogued now");
                return false;
            }
        };
        let registry = repo::s3_generation();
        if self.registry != Some(registry) {
            match desk.drop_unregistered() {
                Ok(()) => self.registry = Some(registry),
                Err(error) => tracing::warn!(%error, "removed S3 buckets stay in the catalogue"),
            }
        }
        // A restarted instance may have another state of the volume under it.
        self.progress.retain(|id, progress| {
            buckets
                .iter()
                .any(|b| b.id == *id && progress.engine.ptr_eq(&Arc::downgrade(&b.engine)))
        });
        if !buckets.is_empty() {
            self.first = (self.first + 1) % buckets.len();
            buckets.rotate_left(self.first);
        }
        let mut busy = false;
        for bucket in &buckets {
            // A snapshot is being taken: a database not open yet would wait for it.
            if bucket.engine.writes_paused() {
                continue;
            }
            let outcome = self.turn(&desk, bucket);
            let failure = outcome.as_ref().err().map(ToString::to_string);
            busy |= outcome.unwrap_or(false);
            if let Some(progress) = self.progress.get_mut(&bucket.id) {
                if let Some(error) = failure.as_ref().filter(|_| progress.failure != failure) {
                    tracing::warn!(bucket = %bucket.id, %error, "S3 bucket is not catalogued now");
                }
                progress.failure = failure;
            }
        }
        busy
    }

    fn turn(&mut self, desk: &Desk, bucket: &Bucket) -> Result<bool> {
        let mark = desk.ask(bucket.engine.bucket_mark(&bucket.name, &bucket.id))?;
        let progress = self
            .progress
            .entry(bucket.id.clone())
            .or_insert_with(|| Progress::new(&bucket.engine, &mark));
        let listed = desk.look(bucket, progress, &mark)?;
        let passed = desk.pass(bucket, progress, &mark)?;
        let fed = desk.feed(bucket, progress)?;
        Ok(!(listed && passed && fed))
    }
}

/// The engine's refusal as the catalogue understands it: what is gone, stopped
/// or paused says nothing about the content and leaves no trace.
fn refused(error: tentaflow_s3::Error) -> Error {
    use tentaflow_s3::Error as E;
    match error {
        E::NoSuchBucket | E::NoSuchKey | E::NoSuchVersion | E::Stopped | E::WritesPaused => {
            Error::Conflict
        }
        E::EntityTooLarge => Error::Review(Unread::FileSizeLimit.reason()),
        E::Io(error) => Error::Io(error),
        error => Error::Io(std::io::Error::other(error)),
    }
}

/// The part of the key a person reads as the name of the file.
fn file_name(key: &str) -> &str {
    key.rsplit('/')
        .find(|part| !part.trim().is_empty())
        .unwrap_or("Plik bez nazwy")
}

/// The key stands in it because it never changes while the object lives.
pub(crate) fn native_id(object_id: &str, key: &str) -> String {
    format!("{object_id}/{key}")
}

fn record_digest(bucket: &str, object: &HeldObject) -> Result<String> {
    // Nothing taken from the content: for SSE-C not even its checksum may leave.
    Ok(digest(&serde_json::to_vec(&(
        "tentaflow-s3-write",
        bucket,
        &object.object_id,
        &object.write_id,
        object.size,
        object.modified_ms,
    ))?))
}

impl Desk {
    fn ask<T>(
        &self,
        question: impl std::future::Future<Output = tentaflow_s3::Result<T>>,
    ) -> Result<T> {
        self.runtime.block_on(question).map_err(refused)
    }

    /// The buckets whose files belong in the catalogue: kept on this node, of
    /// the organization their instance belongs to, and not the platform's own
    /// archive of the access log.
    fn buckets(&self) -> Result<Vec<Bucket>> {
        let mut found = Vec::new();
        for (instance, run) in super::all_running() {
            let Some(org) = repo::s3_instance_org(&self.db, &instance)? else {
                continue;
            };
            for row in repo::s3_bucket_list(&self.db, &instance)? {
                let owner = row.owner_subject();
                if row.home_node == self.node
                    && row.org_id == org
                    && owner != super::archive::SYSTEM_OWNER
                {
                    found.push(Bucket {
                        instance: instance.clone(),
                        name: row.bucket,
                        id: row.bucket_id,
                        org: org.clone(),
                        owner,
                        engine: run.engine.clone(),
                    });
                }
            }
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    /// What was written since the last look, ahead of the passes over whole
    /// buckets. `false` = there is more.
    fn look(&self, bucket: &Bucket, progress: &mut Progress, mark: &BucketMark) -> Result<bool> {
        if progress.looked == Some(*mark) {
            return Ok(true);
        }
        let until = Instant::now() + TURN;
        loop {
            let after = After::Write(progress.newest.0, progress.newest.1.clone());
            let listing = bucket
                .engine
                .held_objects(&bucket.name, &bucket.id, after, PAGE);
            let page = self.ask(listing)?;
            // A write that does not read is left to the full pass, which counts.
            let mut unread = HashSet::new();
            let done = self.catalogue(bucket, &page, &HashSet::new(), &mut unread, until)?;
            if let Some(last) = done.checked_sub(1).map(|last| &page[last]) {
                progress.newest = (last.modified_ms, last.key.clone());
            }
            if done < page.len() {
                return Ok(false);
            }
            if page.len() < PAGE {
                progress.looked = Some(*mark);
                return Ok(true);
            }
        }
    }

    /// A turn of the comparison of a whole bucket with the catalogue, when one
    /// is due. `false` = it goes on in the next round.
    fn pass(&self, bucket: &Bucket, progress: &mut Progress, mark: &BucketMark) -> Result<bool> {
        if progress.pass.is_none() {
            if !progress.pass_due(mark) {
                return Ok(true);
            }
            progress.pass = Some(Pass {
                mark: *mark,
                stage: Stage::Files(String::new()),
                spent: Duration::ZERO,
                unread: HashSet::new(),
            });
        }
        let Some(pass) = &mut progress.pass else {
            return Ok(true);
        };
        let began = Instant::now();
        let mut done = false;
        while !done && began.elapsed() < TURN {
            match &mut pass.stage {
                Stage::Files(after) => {
                    let from = After::Key(after.clone());
                    let listing = bucket
                        .engine
                        .held_objects(&bucket.name, &bucket.id, from, PAGE);
                    let page = self.ask(listing)?;
                    let until = began + TURN;
                    let taken =
                        self.catalogue(bucket, &page, &progress.unread, &mut pass.unread, until)?;
                    if let Some(last) = taken.checked_sub(1).map(|last| &page[last]) {
                        *after = last.key.clone();
                    }
                    if taken == page.len() && page.len() < PAGE {
                        pass.stage = Stage::Assets(String::new());
                    }
                }
                Stage::Assets(after) => done = self.drop_deleted(bucket, after)?,
            }
        }
        pass.spent += began.elapsed();
        if !done {
            return Ok(false);
        }
        if let Some(pass) = progress.pass.take() {
            progress.attempts = if pass.unread.is_empty() {
                0
            } else {
                progress.attempts.saturating_add(1)
            };
            progress.unread = pass.unread;
            progress.passed = Some(pass.mark);
            progress.ended = Some((Instant::now(), pass.spent));
        }
        Ok(true)
    }

    /// Brings the catalogue up to these objects; the answer is how many of
    /// them were settled before the turn was over. `before` are writes that
    /// already failed to read in an earlier pass, `unread` collects those
    /// that fail now.
    fn catalogue(
        &self,
        bucket: &Bucket,
        objects: &[HeldObject],
        before: &HashSet<String>,
        unread: &mut HashSet<String>,
        until: Instant,
    ) -> Result<usize> {
        let mut known = self.known(bucket, objects)?;
        for (index, object) in objects.iter().enumerate() {
            // At least one a turn: a single large file may take all of it.
            if index > 0 && Instant::now() >= until {
                return Ok(index);
            }
            // A key like `folder/` without content is how clients make a folder.
            // The catalogue takes no NUL in a name.
            if !object.well_formed()
                || object.key.contains('\0')
                || (object.size == 0 && object.key.ends_with('/'))
            {
                continue;
            }
            let known = known.remove(&object.write_id);
            let first = known.is_none();
            let retry = Digest::Record(Unread::StorageUnreadable);
            let (sum, basis, content) = match known {
                Some(known) if known.basis != retry => (known.digest, known.basis, None),
                known => match self.measure(bucket, object) {
                    Ok(Ok(content)) => (digest(&content), Digest::Content, Some(content)),
                    Ok(Err(why)) => (
                        record_digest(&bucket.id, object)?,
                        Digest::Record(why),
                        None,
                    ),
                    // Replaced or deleted since the listing: the next one tells.
                    Err(Error::Conflict) => continue,
                    Err(error) => {
                        tracing::debug!(bucket = %bucket.id, write = %object.write_id, %error,
                            "S3 object did not read");
                        let again = before.contains(&object.write_id);
                        if unread.len() < UNREAD {
                            unread.insert(object.write_id.clone());
                        }
                        match known {
                            Some(known) => (known.digest, known.basis, None),
                            // One failure may be a passing one. Until it repeats
                            // the catalogue keeps what it knows of the object.
                            None if !again => continue,
                            None => (record_digest(&bucket.id, object)?, retry, None),
                        }
                    }
                },
            };
            let mime = object.content_type.clone().unwrap_or_default();
            let input = self.register(bucket, object, &sum, &mime, basis)?;
            if first || content.is_some() {
                let file = File {
                    key: object.key.clone(),
                    write: object.write_id.clone(),
                    mime,
                    digest: basis,
                };
                self.offer(bucket, file, input, content)?;
            }
        }
        Ok(objects.len())
    }

    /// The content of a write for its digest, or why only its record counts.
    fn measure(
        &self,
        bucket: &Bucket,
        object: &HeldObject,
    ) -> Result<std::result::Result<Vec<u8>, Unread>> {
        if object.customer_key {
            return Ok(Err(Unread::CustomerEncrypted));
        }
        if object.size > MAX_SOURCE_BYTES as u64 {
            return Ok(Err(Unread::FileSizeLimit));
        }
        self.ask(bucket.engine.read_held(
            &bucket.name,
            &bucket.id,
            &object.key,
            &object.write_id,
            MAX_SOURCE_BYTES as u64,
        ))
        .map(Ok)
    }

    /// The digests the catalogue has for these writes, by write id. A write
    /// keeps the one it has: a read that fails later never makes it another.
    fn known(&self, bucket: &Bucket, objects: &[HeldObject]) -> Result<HashMap<String, Known>> {
        let asked: Vec<_> = objects
            .iter()
            .map(|object| (native_id(&object.object_id, &object.key), &object.write_id))
            .collect();
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        let mut statement = conn.prepare_cached(
            "SELECT v.source_version,v.digest,v.manifest FROM json_each(?4) j
             JOIN data_assets a ON a.org_id=?1 AND a.kind=?2 AND a.namespace_id=?3
               AND a.native_id=json_extract(j.value,'$[0]')
             JOIN data_versions v ON v.org_id=a.org_id AND v.asset_id=a.asset_id
               AND v.source_version=json_extract(j.value,'$[1]')",
        )?;
        let mut rows = statement.query(params![
            bucket.org,
            KIND,
            bucket.id,
            serde_json::to_string(&asked)?
        ])?;
        let mut known = HashMap::<String, Known>::new();
        while let Some(row) = rows.next()? {
            let manifest: Manifest = serde_json::from_str(&row.get::<_, String>(2)?)?;
            let found = Known {
                digest: row.get(1)?,
                basis: manifest.digest,
            };
            let write: String = row.get(0)?;
            // A write read at last has two; the one of its content holds.
            if found.basis == Digest::Content || !known.contains_key(&write) {
                known.insert(write, found);
            }
        }
        Ok(known)
    }

    fn register(
        &self,
        bucket: &Bucket,
        object: &HeldObject,
        digest: &str,
        mime: &str,
        basis: Digest,
    ) -> Result<TaskInput> {
        let manifest = serde_json::to_value(Manifest {
            node: self.node.clone(),
            size: object.size,
            mime: mime.to_owned(),
            digest: basis,
        })?;
        catalog::register(
            &self.db,
            &bucket.org,
            catalog::Source {
                kind: KIND,
                namespace: &bucket.id,
                native_id: &native_id(&object.object_id, &object.key),
                name: file_name(&object.key),
                owner: bucket.owner.strip_prefix("user:"),
                source_version: &object.write_id,
                digest,
                manifest: &manifest,
            },
        )
    }

    /// Marks assets whose object is gone from the bucket, one page a call.
    /// `true` = that was the last page.
    fn drop_deleted(&self, bucket: &Bucket, after: &mut String) -> Result<bool> {
        let page: Vec<(String, String, String)> = {
            let conn = self.db.read().map_err(|_| Error::Unavailable)?;
            let mut statement = conn.prepare_cached(
                "SELECT native_id,asset_id,current_version FROM data_assets
                 WHERE org_id=?1 AND kind=?2 AND namespace_id=?3 AND native_id>?4
                   AND removed_at IS NULL ORDER BY native_id LIMIT ?5",
            )?;
            let args = params![bucket.org, KIND, bucket.id, after.as_str(), PAGE as i64];
            let rows = statement.query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let named: Vec<_> = page
            .iter()
            .filter_map(|(native, asset, version)| {
                let (object, key) = native.split_once('/')?;
                Some((object, key.to_owned(), asset, version))
            })
            .collect();
        let keys = named.iter().map(|(_, key, _, _)| key.clone()).collect();
        let held = self.ask(bucket.engine.held_ids(&bucket.name, &bucket.id, keys))?;
        let gone: Vec<_> = named
            .iter()
            .zip(&held)
            .filter(|((object, ..), held)| held.as_deref() != Some(*object))
            .collect();
        if !gone.is_empty() {
            commit(&self.db, |tx| {
                gone.iter().try_for_each(|((_, _, asset, version), _)| {
                    catalog::remove(tx, &bucket.org, asset, version)
                })
            })?;
        }
        if let Some((native, ..)) = page.last() {
            native.clone_into(after);
        }
        Ok(page.len() < PAGE)
    }

    /// Marks the files of buckets nobody has registered any more. Only the
    /// node that catalogued them can tell a deleted bucket from one whose
    /// registration has not arrived yet.
    fn drop_unregistered(&self) -> Result<()> {
        let catalogued: Vec<(String, String)> = {
            let conn = self.db.read().map_err(|_| Error::Unavailable)?;
            let mut statement =
                conn.prepare("SELECT DISTINCT org_id,namespace_id FROM data_assets WHERE kind=?1")?;
            let rows = statement.query_map([KIND], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (org, bucket) in catalogued {
            if repo::s3_bucket_registered(&self.db, &bucket)? {
                continue;
            }
            let mut after = String::new();
            loop {
                let page: Vec<(String, String)> = {
                    let conn = self.db.read().map_err(|_| Error::Unavailable)?;
                    let mut statement = conn.prepare_cached(
                        "SELECT a.asset_id,a.current_version FROM data_assets a JOIN data_versions v
                           ON v.org_id=a.org_id AND v.asset_id=a.asset_id AND v.version_id=a.current_version
                         WHERE a.org_id=?1 AND a.kind=?2 AND a.namespace_id=?3 AND a.removed_at IS NULL
                           AND json_extract(v.manifest,'$.node')=?4 AND a.asset_id>?5
                         ORDER BY a.asset_id LIMIT ?6",
                    )?;
                    let args = params![org, KIND, bucket, self.node, after, PAGE as i64];
                    let rows = statement.query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?;
                    rows.collect::<rusqlite::Result<_>>()?
                };
                commit(&self.db, |tx| {
                    page.iter()
                        .try_for_each(|(asset, version)| catalog::remove(tx, &org, asset, version))
                })?;
                let full = page.len() == PAGE;
                match page.into_iter().next_back() {
                    Some((asset, _)) if full => after = asset,
                    _ => break,
                }
            }
        }
        Ok(())
    }

    /// Offers the catalogued files of the bucket for assessment, in turns and
    /// as places come free: files never assessed, faults to try again and
    /// everything once more after a new detector. `false` = places ran out.
    fn feed(&self, bucket: &Bucket, progress: &mut Progress) -> Result<bool> {
        if Instant::now() < progress.feed_at {
            return Ok(true);
        }
        let began = Instant::now();
        let mut more = true;
        while more && self.slots.available_permits() > 0 && began.elapsed() < TURN {
            let page = self.assets(bucket, &progress.fed)?;
            more = page.len() == PAGE;
            for (native, file, input, reason) in page {
                // Of content that cannot be read there is one thing to say, once.
                let said = matches!(file.digest, Digest::Record(why) if reason.as_deref() == Some(why.reason()));
                if !said && !self.offer(bucket, file, input, None)? {
                    progress.feeding += began.elapsed();
                    return Ok(false);
                }
                progress.fed = native;
            }
        }
        progress.feeding += began.elapsed();
        if more {
            return Ok(false);
        }
        progress.fed.clear();
        progress.feed_at = Instant::now() + REST.max(progress.feeding * SHARE);
        progress.feeding = Duration::ZERO;
        Ok(true)
    }

    /// A page of the bucket's assets after `after`: native id, current write,
    /// its standing and the reason of its last assessment.
    #[allow(clippy::type_complexity)]
    fn assets(
        &self,
        bucket: &Bucket,
        after: &str,
    ) -> Result<Vec<(String, File, TaskInput, Option<String>)>> {
        let conn = self.db.read().map_err(|_| Error::Unavailable)?;
        let mut statement = conn.prepare_cached(
            "SELECT a.native_id,a.asset_id,a.current_version,v.source_version,v.manifest
             FROM data_assets a JOIN data_versions v
               ON v.org_id=a.org_id AND v.asset_id=a.asset_id AND v.version_id=a.current_version
             WHERE a.org_id=?1 AND a.kind=?2 AND a.namespace_id=?3 AND a.native_id>?4
               AND a.removed_at IS NULL ORDER BY a.native_id LIMIT ?5",
        )?;
        let mut rows = statement.query(params![bucket.org, KIND, bucket.id, after, PAGE as i64])?;
        let mut reason = conn.prepare_cached(
            "SELECT reason FROM data_assessments WHERE org_id=?1 AND assessment_id=?2",
        )?;
        let mut page = Vec::new();
        while let Some(row) = rows.next()? {
            let native: String = row.get(0)?;
            let (asset, version): (String, String) = (row.get(1)?, row.get(2)?);
            let manifest: Manifest = serde_json::from_str(&row.get::<_, String>(4)?)?;
            let input = catalog::input(&conn, &bucket.org, &asset, &version, "")?;
            let reason = match &input.assessment_id {
                Some(id) => reason
                    .query_row(params![bucket.org, id], |r| r.get(0))
                    .optional()?,
                None => None,
            };
            let file = File {
                key: native
                    .split_once('/')
                    .map(|(_, key)| key.to_owned())
                    .ok_or(Error::Invalid("native id"))?,
                write: row.get(3)?,
                mime: manifest.mime,
                digest: manifest.digest,
            };
            page.push((native, file, input, reason));
        }
        Ok(page)
    }

    /// Offers one write to the reading lanes, which decide whether it is due.
    /// `false` = no place is free. `content` was just read for the digest.
    fn offer(
        &self,
        bucket: &Bucket,
        file: File,
        input: TaskInput,
        content: Option<Vec<u8>>,
    ) -> Result<bool> {
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            return Ok(false);
        };
        // Before the lanes start, files are only catalogued; the feed follows.
        let Some(intake) = self.intake.get_or_init(|| Intake::open().ok()) else {
            return Ok(true);
        };
        intake.offer(self.work(bucket, file, input, content, slot))?;
        Ok(true)
    }

    fn work(
        &self,
        bucket: &Bucket,
        file: File,
        input: TaskInput,
        content: Option<Vec<u8>>,
        slot: OwnedSemaphorePermit,
    ) -> Work {
        let kept = content.and_then(|content| {
            let kib = content.len().div_ceil(1024) as u32;
            let room = self.kept.clone().try_acquire_many_owned(kib).ok()?;
            Some((content, room))
        });
        let mime = file.mime.clone();
        let queued = Queued {
            db: self.db.clone(),
            runtime: self.runtime.clone(),
            org: bucket.org.clone(),
            instance: bucket.instance.clone(),
            bucket: bucket.name.clone(),
            bucket_id: bucket.id.clone(),
            owner: bucket.owner.clone(),
            file,
            kept,
            _slot: slot,
        };
        Work {
            org: bucket.org.clone(),
            origin: FlowOrigin::System,
            actor: FlowActor::system_component("catalog.s3_objects"),
            input,
            mime,
            load: Box::new(move || queued.load()),
        }
    }
}

/// A write waiting in the lanes. Dropped with the work, it gives its place and
/// its content back.
struct Queued {
    db: DbPool,
    runtime: Handle,
    org: String,
    instance: String,
    bucket: String,
    bucket_id: String,
    owner: String,
    file: File,
    kept: Option<(Vec<u8>, OwnedSemaphorePermit)>,
    _slot: OwnedSemaphorePermit,
}

impl Queued {
    /// The bytes the write was catalogued with. Not one of them is read, nor
    /// given out from memory, once the instance stopped here or the bucket has
    /// another owner, organization or home than when this was queued.
    fn load(&self) -> Result<Vec<u8>> {
        let row = repo::s3_bucket_by_id(&self.db, &self.instance, &self.bucket_id)?;
        let run = super::running(&self.instance).ok_or(Error::Conflict)?;
        let same = row.is_some_and(|row| {
            row.bucket == self.bucket
                && row.org_id == self.org
                && row.owner_subject() == self.owner
                && row.home_node == super::local_node_id()
        });
        if !same {
            return Err(Error::Conflict);
        }
        match (self.file.digest, &self.kept) {
            (Digest::Record(why), _) => Err(Error::Review(why.reason())),
            (Digest::Content, Some((content, _))) => Ok(content.clone()),
            (Digest::Content, None) => self
                .runtime
                .block_on(run.engine.read_held(
                    &self.bucket,
                    &self.bucket_id,
                    &self.file.key,
                    &self.file.write,
                    MAX_SOURCE_BYTES as u64,
                ))
                .map_err(refused),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::s3::live::Live;
    use tentaflow_s3::sign::Unsigned;
    use tokio::task::block_in_place;

    const B: &str = "umowy";
    /// SSE-C: the key, its MD5.
    const CUSTOMER: [(&str, &str); 3] = [
        ("x-amz-server-side-encryption-customer-algorithm", "AES256"),
        (
            "x-amz-server-side-encryption-customer-key",
            "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=",
        ),
        (
            "x-amz-server-side-encryption-customer-key-md5",
            "hRasmdxgYDKV3nvbahU1MA==",
        ),
    ];

    struct Shelf {
        live: Live,
        sweep: Sweep,
        owner: String,
        key: (String, String),
        bucket: String,
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Shown {
        key: String,
        asset: String,
        write: String,
        digest: String,
        basis: Digest,
        versions: i64,
        gone: bool,
    }

    impl Shelf {
        async fn open(instance: &str) -> Self {
            let live = Live::start(instance);
            let owner = live.user("ewa", &["s3.read", "s3.write", "s3.keys"]);
            let bucket = live.bucket(B, &owner, false).await.bucket_id;
            Self {
                sweep: Sweep::new(live.state.db.clone()),
                key: live.key(&owner),
                live,
                owner,
                bucket,
            }
        }

        async fn call(&self, method: &str, key: &str, headers: &[(&str, &str)], body: &[u8]) {
            let call = Unsigned {
                method,
                bucket: B,
                key: Some(key),
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                ..Default::default()
            };
            let got = self.live.s3(&self.key, call, body).await;
            assert!(got.ok(), "{method} {key}: {got:?}");
        }

        async fn put(&self, key: &str, body: &[u8]) {
            self.call("PUT", key, &[], body).await;
        }

        fn rounds(&mut self) -> Vec<Shown> {
            block_in_place(|| while self.sweep.round() {});
            self.shown()
        }

        /// The next pass over the whole bucket, without waiting for its time.
        fn full(&mut self) -> Vec<Shown> {
            self.sweep
                .progress
                .values_mut()
                .for_each(|progress| progress.ended = None);
            self.rounds()
        }

        fn shown(&self) -> Vec<Shown> {
            let conn = self.live.state.db.read().unwrap();
            let mut statement = conn
                .prepare(
                    "SELECT a.native_id,a.asset_id,v.source_version,v.digest,v.manifest,
                       (SELECT count(*) FROM data_versions w WHERE w.asset_id=a.asset_id),
                       a.removed_at IS NOT NULL
                     FROM data_assets a JOIN data_versions v ON v.version_id=a.current_version
                     WHERE a.org_id='org-1' AND a.kind=?1 AND a.namespace_id=?2 AND a.owner_id=?3
                     ORDER BY a.created_at,a.native_id",
                )
                .unwrap();
            let shown = statement
                .query_map(params![KIND, self.bucket, self.owner], |r| {
                    let manifest: String = r.get(4)?;
                    let manifest: Manifest = serde_json::from_str(&manifest).unwrap();
                    Ok(Shown {
                        key: r.get::<_, String>(0)?.split_once('/').unwrap().1.into(),
                        asset: r.get(1)?,
                        write: r.get(2)?,
                        digest: r.get(3)?,
                        basis: manifest.digest,
                        versions: r.get(5)?,
                        gone: r.get(6)?,
                    })
                })
                .unwrap();
            shown.map(rusqlite::Result::unwrap).collect()
        }

        fn sql(&self, sql: &str) {
            let conn = self.live.state.db.write().unwrap();
            conn.execute_batch(sql).unwrap();
        }

        /// Makes the content of a write unreadable; undone by the answer.
        fn hide(&self, write: &str) -> impl FnOnce() {
            let engine = &self.live.run().engine;
            let path = engine
                .volume()
                .data_path(&self.bucket, write, false)
                .unwrap();
            let away = path.with_extension("away");
            std::fs::rename(&path, &away).unwrap();
            move || std::fs::rename(away, path).unwrap()
        }

        async fn current_write(&self, key: &str) -> String {
            let engine = &self.live.run().engine;
            let all = After::Key(String::new());
            let held = engine.held_objects(B, &self.bucket, all, PAGE).await;
            let object = held.unwrap().into_iter().find(|o| o.key == key);
            object.unwrap().write_id
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_object_is_one_asset_from_its_first_write_to_its_deletion() {
        let mut s = Shelf::open("catalogued").await;
        s.put("2026/umowa.txt", b"pierwsza").await;
        let first = s.rounds();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].key, "2026/umowa.txt");
        assert_eq!(first[0].digest, digest(b"pierwsza"));
        assert_eq!((first[0].basis, first[0].versions), (Digest::Content, 1));

        // The same bytes written again are another write.
        s.put("2026/umowa.txt", b"pierwsza").await;
        let second = s.rounds();
        assert_eq!((second.len(), second[0].versions), (1, 2));
        assert_eq!(second[0].asset, first[0].asset);
        assert_ne!(second[0].write, first[0].write);
        assert_eq!(s.full(), second, "a repeated pass adds nothing");

        s.call("DELETE", "2026/umowa.txt", &[], b"").await;
        assert!(s.full()[0].gone);
        s.put("2026/umowa.txt", b"pierwsza").await;
        let again = s.rounds();
        assert_eq!(again.len(), 2);
        assert!(again[0].gone && !again[1].gone);
        assert_ne!(again[1].asset, again[0].asset);

        // What cannot be read here is described by its record, and nothing
        // of its content is told.
        s.call("PUT", "klucz.txt", &CUSTOMER, b"tajne").await;
        s.put("duzy.bin", b"duzy").await;
        let size = MAX_SOURCE_BYTES + 1;
        let sql = format!("UPDATE versions SET size={size} WHERE key='duzy.bin'");
        s.live.in_bucket(B, &sql).await;
        s.rounds();
        let records = s.full();
        for (key, why, content) in [
            ("klucz.txt", Unread::CustomerEncrypted, &b"tajne"[..]),
            ("duzy.bin", Unread::FileSizeLimit, &b"duzy"[..]),
        ] {
            let found = records.iter().find(|r| r.key == key).unwrap();
            assert_eq!((found.basis, found.versions), (Digest::Record(why), 1));
            assert_ne!(found.digest, digest(content));
        }

        // A bucket kept elsewhere is left alone, a deleted one is not.
        s.sql("UPDATE s3_buckets SET home_node='inny'");
        assert_eq!(s.full(), records);
        s.sql("DELETE FROM s3_buckets");
        repo::bump_s3_generation();
        assert!(s.rounds().iter().all(|r| r.gone));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_failing_read_neither_replaces_nor_multiplies_versions() {
        let mut s = Shelf::open("failing").await;
        s.put("a.txt", b"jeden").await;
        let read = s.rounds();
        let back = s.hide(&read[0].write);
        assert_eq!(s.full(), read, "what was read once stays as it was");
        back();

        s.put("a.txt", b"dwa").await;
        let write = s.current_write("a.txt").await;
        let back = s.hide(&write);
        assert_eq!(s.full(), read, "one failure may be a passing one");
        let lasting = s.full();
        let unread = Digest::Record(Unread::StorageUnreadable);
        assert_eq!((lasting.len(), lasting[0].versions), (1, 2));
        assert_eq!((&lasting[0].write, lasting[0].basis), (&write, unread));
        for _ in 0..3 {
            assert_eq!(s.full(), lasting);
        }
        back();
        let healed = s.full();
        assert_eq!((healed.len(), healed[0].versions), (1, 3));
        assert_eq!(healed[0].digest, digest(b"dwa"));
        assert_eq!(s.full(), healed);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn queued_content_is_given_out_only_as_it_was_catalogued() {
        let mut s = Shelf::open("queued").await;
        s.put("a.txt", b"jeden").await;
        s.rounds();
        let desk = s.sweep.desk();
        let queued = |content: Option<Vec<u8>>| {
            let bucket = desk.buckets().unwrap().pop().unwrap();
            let (_, file, input, _) = desk.assets(&bucket, "").unwrap().pop().unwrap();
            let slot = desk.slots.clone().try_acquire_owned().unwrap();
            desk.work(&bucket, file, input, content, slot)
        };
        let works = [queued(None), queued(Some(b"jeden".to_vec()))];
        let given = || -> Vec<_> { block_in_place(|| works.iter().map(|w| (w.load)()).collect()) };
        let refused = || {
            given()
                .iter()
                .all(|got| matches!(got, Err(Error::Conflict)))
        };
        for got in given() {
            assert_eq!(got.unwrap(), b"jeden");
        }
        let own = format!(
            "org_id='org-1', owner_kind='user', owner_id='{}', home_node='{}'",
            s.owner,
            crate::s3::local_node_id()
        );
        for change in [
            "owner_id='ktos'",
            "org_id='org-2'",
            "home_node='inny'",
            "owner_kind='key', owner_id='tentaflow-system'",
        ] {
            s.sql(&format!("UPDATE s3_buckets SET {change}"));
            assert!(refused(), "{change}");
            let taken = desk.buckets().unwrap();
            assert_eq!(
                taken.is_empty(),
                !change.starts_with("owner_id"),
                "{change}"
            );
            s.sql(&format!("UPDATE s3_buckets SET {own}"));
        }
        s.put("a.txt", b"dwa").await;
        assert!(matches!(given()[0], Err(Error::Conflict)), "overwritten");
        block_in_place(|| crate::s3::stop(&s.live.inst));
        assert!(refused(), "stopped");
        drop(works);
        assert_eq!(desk.slots.available_permits(), QUEUED);
        assert_eq!(desk.kept.available_permits(), KEPT_KIB);
    }
}
