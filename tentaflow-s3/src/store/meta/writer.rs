//! The single writer of a bucket database (group commit, see `mod.rs`).

use std::sync::{mpsc, Arc};

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use tokio::sync::oneshot;

use super::{
    cbor_de, cbor_ser, class_columns, load_config, load_policy, object_id, part_from_row,
    upload_from_row, Classified, DataRef, DeleteResult, Deletion, Expects, ObjectRecord,
    PartRecord, PutResult, RetentionChange, UploadRecord, VersionSet, WriteCond, PART_COLS,
    UPLOAD_COLS,
};
use crate::error::{Error, Result};
use crate::platform::{AuditEvent, Principal};
use crate::policy::StoredPolicy;
use crate::store::cors::CorsConfig;
use crate::store::events::{EventsConfig, Origin, Via};
use crate::store::fields::{self, Field};
use crate::store::keeping::{self, Keeping, Leaving, Left, Moving, Progress, Then};
use crate::store::lifecycle::{started_by, LifecycleConfig, LifecycleRule};
use crate::store::lock::{
    lock_from_columns, BucketConfig, DefaultRetention, LockMode, LockRequest, Retention, Tags,
    Versioning,
};
use crate::store::naming::NameRules;
use crate::store::quota::Usage;
use crate::store::security::{BucketEncryption, PublicAccessBlock};
use crate::store::sse::SseRecord;
use crate::store::transfer::{self, Outcome, Transfer, TransferRules};
use crate::store::volume::{now_ms, random_hex};

const MAX_BATCH: usize = 256;

/// So many changes nobody takes over end the following: the list must not
/// outgrow the bucket while the index is away. It is made anew afterwards.
const MAX_UNTAKEN: i64 = 500_000;

/// Changes kept of one file's description, the newest ones.
const MAX_DESCRIBED: i64 = 1000;

/// A change of the bucket settings in `bucket_config`.
#[derive(Debug, Clone)]
pub enum ConfigChange {
    /// PutBucketVersioning (`Enabled` or `Suspended`).
    Versioning(Versioning),
    /// A bucket created with Object Lock: versioning on, lock on, no default.
    CreatedWithLock,
    /// PutObjectLockConfiguration: turns the lock on (versioning must be
    /// enabled) and sets or clears the default retention.
    ObjectLock(Option<DefaultRetention>),
    /// PutBucketTagging / DeleteBucketTagging.
    Tags(Option<Tags>),
    /// PutBucketLifecycleConfiguration / DeleteBucketLifecycle (validated by
    /// the caller).
    Lifecycle(Option<LifecycleConfig>),
    /// PutBucketCors / DeleteBucketCors (validated by the caller).
    Cors(Option<CorsConfig>),
    /// Object events; turning them off drops the undelivered ones.
    Events(Option<EventsConfig>),
    /// PutBucketEncryption / DeleteBucketEncryption, or the administrator's
    /// opt-out.
    Encryption(Option<BucketEncryption>),
    /// PutBucketPolicy / DeleteBucketPolicy (validated by the caller).
    Policy(Option<StoredPolicy>),
    /// PutPublicAccessBlock / DeletePublicAccessBlock.
    PublicAccessBlock(Option<PublicAccessBlock>),
    /// What the files are described with (validated by the caller).
    Fields(Option<Vec<Field>>),
    /// What the bucket asks of those who send files.
    Transfer(Option<TransferRules>),
    /// How the files are named (validated by the caller).
    Naming(Option<NameRules>),
    /// How long the files stay (validated by the caller).
    Keeping(Option<Keeping>),
}

/// What a settings change is for. The writer checks it in the transaction
/// that makes the change, and refuses with `PreconditionFailed`.
#[derive(Debug, Clone)]
pub enum ConfigCond {
    /// The part that changes still has this [`super::revision`].
    Revision(String),
    /// The stored policy does not read.
    PolicyUnreadable,
}

/// One re-wrapped data key (KEK rotation, plan §7.6): the writer replaces it
/// only while the row still names the old KEK, so a version deleted or
/// rewritten meanwhile is left alone.
#[derive(Debug, Clone)]
pub enum Rewrap {
    Version {
        key: String,
        seq: i64,
        old_kek: String,
        new_kek: String,
        wrapped: Vec<u8>,
    },
    Upload {
        upload_id: String,
        old_kek: String,
        sse: SseRecord,
    },
}

/// One removal the lifecycle asks for. The writer checks again, inside the
/// transaction, that the version is still in the state it was selected in
/// and still due at `at` (the rule's clock); the lock check itself always
/// runs on the wall clock.
#[derive(Debug, Clone)]
pub enum LifecycleTarget {
    /// Expire the current version (a delete marker when versioned).
    Current {
        key: String,
        seq: i64,
        rule: Arc<LifecycleRule>,
        at: i64,
    },
    /// Remove a noncurrent version for good.
    Noncurrent {
        key: String,
        seq: i64,
        rule: Arc<LifecycleRule>,
        at: i64,
    },
    /// Remove a delete marker that is the only version of its key.
    ExpiredMarker {
        key: String,
        seq: i64,
        rule: Arc<LifecycleRule>,
    },
}

pub(super) enum Op {
    Put {
        rec: ObjectRecord,
        cond: WriteCond,
        lock: LockRequest,
        origin: Origin,
    },
    Delete {
        item: Deletion,
        origin: Origin,
    },
    /// Deletions of versions of one file, all or none of them begun: none
    /// when the file does not have the versions any more.
    DeleteMany {
        items: Vec<Deletion>,
        versions: VersionSet,
        origin: Origin,
    },
    Lifecycle(LifecycleTarget),
    /// Drops the outbox rows up to and including the sequence number.
    AckEvents(i64),
    /// Drops the audit outbox rows up to and including the sequence number
    /// (delivered to the host's audit log).
    AckAudit(i64),
    /// `wal_checkpoint(TRUNCATE)`, outside any transaction (quiesce).
    Checkpoint,
    /// A settings change; `audit` is written into the audit outbox in the
    /// same transaction (a change is never committed without its entry).
    SetConfig {
        change: ConfigChange,
        audit: Option<AuditEvent>,
        cond: Option<ConfigCond>,
    },
    /// The writer completes `audit` with the version id and the old and
    /// new retention.
    SetRetention {
        key: String,
        version_id: Option<String>,
        retention: Option<Retention>,
        bypass_governance: bool,
        audit: Option<AuditEvent>,
    },
    /// The writer completes `audit` with the version id and the previous
    /// state of the hold.
    SetLegalHold {
        key: String,
        version_id: Option<String>,
        on: bool,
        audit: Option<AuditEvent>,
    },
    /// Records the bucket's registration (JSON of `BucketRecord`) in the
    /// database itself, for a later re-registration (P12).
    SetIdentity(String),
    SetTags {
        key: String,
        version_id: Option<String>,
        tags: Tags,
        expects: Option<Expects>,
    },
    /// Sets fields of a version's description, or takes them away (`None`).
    Describe {
        key: String,
        version_id: Option<String>,
        set: Vec<(String, Option<String>)>,
        actor: Option<String>,
        expects: Option<Expects>,
    },
    Classify(Vec<Classified>),
    NoteTransfer(Transfer, Option<AuditEvent>),
    ForgetTransfers(i64),
    SumEverything(bool),
    SumsDone(i64),
    Summed {
        key: String,
        seq: i64,
        sha256: String,
    },
    Moved {
        key: String,
        seq: i64,
        moving: Moving,
    },
    KeepingRan(Progress),
    /// Takes away files whose time is over at `at`, with the entry of the
    /// audit log about them; the bucket is named in it.
    Leave {
        bucket: String,
        keeping: Keeping,
        files: Vec<Leaving>,
        at: i64,
    },
    /// Begins to write down what changes, for the one who holds the token.
    /// Changes written down before are dropped.
    Follow(String),
    /// Drops the changes up to and including the number and hands the
    /// following on from the token `was` to `now`; `PreconditionFailed` when
    /// somebody else follows.
    TakeChanges {
        upto: i64,
        was: String,
        now: String,
    },
    CreateUpload(UploadRecord),
    PutPart {
        upload_id: String,
        part: PartRecord,
    },
    BeginComplete {
        upload_id: String,
        key: String,
    },
    FinishComplete {
        upload_id: String,
        rec: ObjectRecord,
        cond: WriteCond,
        lock: LockRequest,
        origin: Origin,
    },
    CancelComplete {
        upload_id: String,
    },
    Abort {
        upload_id: String,
    },
    /// Refuses with `BucketNotEmpty` while the bucket has any version (delete
    /// markers and locked versions included) or an upload is being completed; otherwise every later operation fails with
    /// `NoSuchBucket`. Open multipart uploads do not keep the bucket (as in
    /// AWS and Ceph RGW): they go away with it. Checked inside the writer, so
    /// no write can slip in between.
    CloseIfEmpty,
    /// Undoes `CloseIfEmpty` (the bucket could not be unregistered).
    Reopen,
    /// Replaces wrapped data keys after a KEK rotation; the result counts
    /// the rows changed.
    Rewrap(Vec<Rewrap>),
}

// Results live for one round trip through a oneshot channel; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
pub(super) enum OpResult {
    Put(PutResult),
    Deleted(DeleteResult),
    DeletedMany(Vec<Result<DeleteResult>>),
    Config(BucketConfig),
    Retention(RetentionChange),
    /// Version id of the version a metadata change applied to.
    Version(String),
    Path(Option<String>),
    Upload(UploadRecord, Vec<PartRecord>),
    Parts(Vec<PartRecord>),
    Lifecycle(Option<DeleteResult>),
    Left(Option<Vec<Left>>),
    Count(u64),
    Done,
}

pub(super) struct Job {
    pub op: Op,
    pub reply: oneshot::Sender<Result<OpResult>>,
}

/// Quota usage of a bucket: the bytes of every version plus the parts of
/// incomplete uploads, and the number of versions.
pub(super) fn read_usage(c: &Connection) -> Result<(u64, u64)> {
    let (b, v): (i64, i64) = c.query_row(
        "SELECT version_bytes + mpu_bytes, versions FROM stats WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((b.max(0) as u64, v.max(0) as u64))
}

fn checkpoint(conn: &Connection) -> Result<()> {
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy != 0 {
        // A reader kept part of the WAL; the files are still consistent
        // together (the WAL is replayed on open), only larger.
        tracing::warn!("s3: WAL checkpoint could not truncate (readers active)");
    }
    Ok(())
}

thread_local! {
    /// The audit key of the database this writer thread serves.
    static AUDIT_KEY: std::cell::Cell<[u8; 32]> = const { std::cell::Cell::new([0; 32]) };
    /// The versions the open transaction changed, some of them more than once.
    static TOUCHED: std::cell::RefCell<Vec<(String, i64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn mac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    use hmac::{Hmac, Mac};
    let mut m = <Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key)
        .expect("HMAC takes any key size");
    m.update(data);
    m.finalize().into_bytes().into()
}

fn seal_input(seq: i64, time_ms: i64, json: &str) -> Vec<u8> {
    let mut v = seq.to_be_bytes().to_vec();
    v.extend_from_slice(&time_ms.to_be_bytes());
    v.extend_from_slice(json.as_bytes());
    v
}

/// The stored form of a queued audit entry: the entry's JSON with a seal
/// over it, its number and its time (audits S3-6-3 N25, S3-6-5 N39).
#[derive(serde::Serialize, serde::Deserialize)]
struct Sealed {
    sealed: String,
    mac: String,
}

/// (entry JSON, its seal). A row of an older build or with a seal that does
/// not check is returned without one.
pub(super) fn unseal(
    key: &[u8; 32],
    seq: i64,
    time_ms: i64,
    stored: &str,
) -> (String, Option<String>) {
    match serde_json::from_str::<Sealed>(stored) {
        Ok(s) => {
            let ok = hex::decode(&s.mac).is_ok_and(|m| {
                use hmac::{Hmac, Mac};
                let mut v = <Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key)
                    .expect("HMAC takes any key size");
                v.update(&seal_input(seq, time_ms, &s.sealed));
                v.verify_slice(&m).is_ok()
            });
            (s.sealed, ok.then_some(s.mac))
        }
        Err(_) => (stored.to_string(), None),
    }
}

pub(super) fn run(
    mut conn: Connection,
    rx: mpsc::Receiver<Job>,
    usage: Arc<Usage>,
    audit_key: [u8; 32],
) {
    AUDIT_KEY.with(|k| k.set(audit_key));
    let mut last_seq: i64 = conn
        .query_row("SELECT last_seq FROM stats WHERE id = 1", [], |r| r.get(0))
        .unwrap_or(0);
    let mut closed = false;
    let mut pending: Option<Job> = None;
    loop {
        let first = match pending.take() {
            Some(j) => j,
            None => match rx.recv() {
                Ok(j) => j,
                Err(_) => break,
            },
        };
        if matches!(first.op, Op::Checkpoint) {
            let _ = first.reply.send(checkpoint(&conn).map(|_| OpResult::Done));
            continue;
        }
        let mut batch = vec![first];
        while batch.len() < MAX_BATCH {
            match rx.try_recv() {
                Ok(j) if matches!(j.op, Op::Checkpoint) => {
                    pending = Some(j);
                    break;
                }
                Ok(j) => batch.push(j),
                Err(_) => break,
            }
        }
        let seq_before = last_seq;
        let closed_before = closed;
        let outcome = apply_batch(&mut conn, &mut batch, &mut last_seq, &mut closed);
        match outcome {
            Ok((results, (bytes, objects))) => {
                // Before the replies: a quota reservation is released only
                // after the usage it turned into is visible.
                usage.set(bytes, objects);
                for (job, res) in batch.into_iter().zip(results) {
                    let _ = job.reply.send(res);
                }
            }
            Err(e) => {
                last_seq = seq_before;
                closed = closed_before;
                let msg = e.to_string();
                tracing::error!(error = %msg, "s3 bucket database commit failed");
                for job in batch {
                    let _ = job.reply.send(Err(Error::Internal(format!(
                        "metadata commit failed: {msg}"
                    ))));
                }
            }
        }
    }
    // All senders gone: checkpoint so the WAL does not outlive the store.
    let _ = conn.pragma_update(None, "wal_checkpoint", "TRUNCATE");
}

/// Per-job results of a batch and the bucket usage (bytes, versions) after it.
type BatchOutcome = (Vec<Result<OpResult>>, (u64, u64));

fn apply_batch(
    conn: &mut Connection,
    batch: &mut [Job],
    last_seq: &mut i64,
    closed: &mut bool,
) -> Result<BatchOutcome> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut results = Vec::with_capacity(batch.len());
    // A batch that failed leaves its own behind.
    TOUCHED.take();
    for job in batch.iter_mut() {
        tx.execute_batch("SAVEPOINT op")?;
        let touched = TOUCHED.with_borrow(Vec::len);
        let op = std::mem::replace(
            &mut job.op,
            Op::CancelComplete {
                upload_id: String::new(),
            },
        );
        let mut seq = *last_seq;
        let r = match op {
            Op::Reopen => {
                *closed = false;
                Ok(OpResult::Done)
            }
            _ if *closed => Err(Error::NoSuchBucket),
            Op::CloseIfEmpty => {
                let versions: bool =
                    tx.query_row("SELECT EXISTS(SELECT 1 FROM versions)", [], |r| r.get(0))?;
                let completing: i64 =
                    tx.query_row("SELECT count(*) FROM uploads WHERE state <> 0", [], |r| {
                        r.get(0)
                    })?;
                // The database goes with the bucket: an audit entry not yet
                // delivered would go with it (review S3-6-3 W13).
                let undelivered: bool =
                    tx.query_row("SELECT EXISTS(SELECT 1 FROM audit_outbox)", [], |r| {
                        r.get(0)
                    })?;
                if versions || completing > 0 {
                    Err(Error::BucketNotEmpty)
                } else if undelivered {
                    Err(Error::ConditionalRequestConflict(
                        "audit entries of this bucket wait for delivery to the audit log; \
                         the bucket is deleted once they are delivered"
                            .into(),
                    ))
                } else {
                    *closed = true;
                    Ok(OpResult::Done)
                }
            }
            op => apply(&tx, op, &mut seq),
        };
        if r.is_ok() {
            tx.execute_batch("RELEASE op")?;
            *last_seq = seq;
        } else {
            tx.execute_batch("ROLLBACK TO op; RELEASE op")?;
            TOUCHED.with_borrow_mut(|t| t.truncate(touched));
        }
        results.push(r);
    }
    note_touched(&tx, TOUCHED.take())?;
    tx.execute("UPDATE stats SET last_seq = ?1 WHERE id = 1", [*last_seq])?;
    let usage = read_usage(&tx)?;
    tx.commit()?;
    Ok((results, usage))
}

fn apply(tx: &Transaction<'_>, op: Op, seq: &mut i64) -> Result<OpResult> {
    let now = now_ms();
    match op {
        Op::Put {
            rec,
            cond,
            lock,
            origin,
        } => put(tx, rec, &cond, &lock, &origin, seq, now).map(OpResult::Put),
        Op::Delete { item, origin } => delete(tx, item, &origin, seq, now).map(OpResult::Deleted),
        Op::DeleteMany {
            items,
            versions,
            origin,
        } => {
            check_versions(tx, &versions)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                tx.execute_batch("SAVEPOINT item")?;
                let r = delete(tx, item, &origin, seq, now);
                tx.execute_batch(match r {
                    Ok(_) => "RELEASE item",
                    Err(_) => "ROLLBACK TO item; RELEASE item",
                })?;
                out.push(r);
            }
            Ok(OpResult::DeletedMany(out))
        }
        Op::Lifecycle(target) => lifecycle(tx, target, seq, now).map(OpResult::Lifecycle),
        Op::AckEvents(up_to) => {
            tx.execute("DELETE FROM events WHERE seq <= ?1", [up_to])?;
            Ok(OpResult::Done)
        }
        Op::AckAudit(up_to) => {
            tx.execute("DELETE FROM audit_outbox WHERE seq <= ?1", [up_to])?;
            Ok(OpResult::Done)
        }
        Op::Checkpoint => unreachable!("handled by run"),
        Op::SetConfig {
            change,
            audit,
            cond,
        } => {
            if let Some(cond) = &cond {
                check_config(tx, &change, cond)?;
            }
            let previous_policy = match (&change, &audit) {
                (ConfigChange::Policy(_), Some(_)) => {
                    tx.query_row("SELECT policy FROM bucket_config WHERE id = 1", [], |r| {
                        r.get::<_, Option<String>>(0)
                    })?
                }
                _ => None,
            };
            // The column an audited security change writes, and the text it
            // must hold afterwards.
            let wanted = match (&change, &audit) {
                (ConfigChange::Policy(p), Some(_)) => {
                    Some(("policy", p.as_ref().map(|p| p.text.clone())))
                }
                (ConfigChange::PublicAccessBlock(p), Some(_)) => Some((
                    "public_access_block",
                    p.as_ref()
                        .map(serde_json::to_string)
                        .transpose()
                        .map_err(|e| Error::Internal(e.to_string()))?,
                )),
                _ => None,
            };
            let cfg = set_config(tx, change)?;
            if let Some((column, wanted)) = wanted {
                // Read back in the same transaction: a schema that keeps
                // another value (a database copied in from elsewhere, audit
                // S3-6-5 N38) fails the change, and its entry never records
                // what did not happen.
                let stored: Option<String> = tx.query_row(
                    &format!("SELECT {column} FROM bucket_config WHERE id = 1"),
                    [],
                    |r| r.get(0),
                )?;
                if stored != wanted {
                    return Err(Error::Internal(format!(
                        "the bucket database did not keep the new {column}; nothing was changed"
                    )));
                }
            }
            if let Some(mut ev) = audit {
                if let Some(old) = previous_policy {
                    // The document as it was stored, also one the parser
                    // no longer accepts (the repair of audit W5).
                    ev.details["previous_policy"] = serde_json::Value::String(old);
                }
                write_audit(tx, &ev, now)?;
            }
            Ok(OpResult::Config(cfg))
        }
        Op::SetRetention {
            key,
            version_id,
            retention,
            bypass_governance,
            audit,
        } => {
            let ch = set_retention(
                tx,
                &key,
                version_id.as_deref(),
                retention,
                bypass_governance,
                now,
            )?;
            if let Some(mut ev) = audit {
                ev.version_id = Some(ch.version_id.clone());
                ev.details = serde_json::json!({
                    "old": ch.old.map(retention_json),
                    "new": ch.new.map(retention_json),
                    "bypass_governance": ch.bypassed,
                });
                write_audit(tx, &ev, now)?;
            }
            Ok(OpResult::Retention(ch))
        }
        Op::SetLegalHold {
            key,
            version_id,
            on,
            audit,
        } => {
            require_lock_bucket(tx)?;
            let (s, vid) = target_version(tx, &key, version_id.as_deref())?;
            let (_, before) = read_lock(tx, &key, s)?;
            tx.execute(
                "UPDATE versions SET legal_hold = ?3 WHERE key = ?1 AND seq = ?2",
                params![key, s, on as i64],
            )?;
            if let Some(mut ev) = audit {
                ev.version_id = Some(vid.clone());
                ev.details["legal_hold"] = serde_json::Value::Bool(on);
                ev.details["previous"] = serde_json::Value::Bool(before);
                write_audit(tx, &ev, now)?;
            }
            Ok(OpResult::Version(vid))
        }
        Op::SetIdentity(record) => {
            tx.execute(
                "INSERT INTO identity (id, record) VALUES (1, ?1) \
                 ON CONFLICT(id) DO UPDATE SET record = excluded.record",
                [record],
            )?;
            Ok(OpResult::Done)
        }
        Op::SetTags {
            key,
            version_id,
            tags,
            expects,
        } => {
            let (s, vid) = target_version(tx, &key, version_id.as_deref())?;
            if let Some(e) = &expects {
                check_version(tx, &key, Some(s), e)?;
            }
            let blob = (!tags.is_empty()).then(|| cbor_ser(&tags));
            tx.execute(
                "UPDATE versions SET tags = ?3 WHERE key = ?1 AND seq = ?2",
                params![key, s, blob],
            )?;
            keeping::described_anew(tx, &key, s)?;
            touch(&key, s);
            Ok(OpResult::Version(vid))
        }
        Op::Describe {
            key,
            version_id,
            set,
            actor,
            expects,
        } => {
            let (s, vid) = target_version(tx, &key, version_id.as_deref())?;
            if let Some(e) = &expects {
                check_version(tx, &key, Some(s), e)?;
            }
            let fields = load_config(tx)?.settable();
            let old = user_meta(tx, &key, s)?;
            let new = fields::describe(&fields, &old, &set)?;
            let changed = fields::changed(&fields, &old, &new);
            let retimed = changed.iter().any(|(name, ..)| name == keeping::KEEP_DAYS);
            tx.execute(
                "UPDATE versions SET user_meta = ?3, keep_days = ?4, \
                 keep_set_ms = COALESCE(?5, keep_set_ms) WHERE key = ?1 AND seq = ?2",
                params![
                    key,
                    s,
                    (!new.is_empty()).then(|| cbor_ser(&new)),
                    keeping::own_term(&new).map(u32::from),
                    retimed.then_some(now)
                ],
            )?;
            // How long the original stays is not part of its copy.
            if changed.iter().any(|(name, ..)| name != keeping::KEEP_DAYS) {
                keeping::described_anew(tx, &key, s)?;
            }
            write_described(tx, &key, &vid, None, actor.as_deref(), changed, now)?;
            touch(&key, s);
            Ok(OpResult::Version(vid))
        }
        Op::CloseIfEmpty | Op::Reopen => unreachable!("handled by apply_batch"),
        Op::Classify(found) => {
            for f in found {
                let (kind, packing, doubt) = class_columns(Some(&f.class));
                let said = tx
                    .prepare_cached(
                        "UPDATE versions SET kind = ?3, packing = ?4, doubt = ?5 \
                         WHERE key = ?1 AND seq = ?2 AND kind IS NULL",
                    )?
                    .execute(params![f.key, f.seq, kind, packing, doubt])?;
                if said > 0 {
                    touch(&f.key, f.seq);
                }
            }
            Ok(OpResult::Done)
        }
        Op::NoteTransfer(line, audit) => {
            transfer::write(tx, &line)?;
            if let Some(ev) = audit {
                write_audit(tx, &ev, now)?;
            }
            Ok(OpResult::Done)
        }
        Op::ForgetTransfers(before) => {
            // Lines are written in the order of time.
            let first: Option<i64> = tx
                .query_row(
                    "SELECT id FROM transfers WHERE time_ms >= ?1 ORDER BY id LIMIT 1",
                    [before],
                    |r| r.get(0),
                )
                .optional()?;
            tx.execute(
                "DELETE FROM transfers WHERE id < ?1",
                [first.unwrap_or(i64::MAX)],
            )?;
            Ok(OpResult::Done)
        }
        Op::SumEverything(on) => {
            tx.execute("UPDATE summing SET everything = ?1 WHERE id = 1", [on])?;
            Ok(OpResult::Done)
        }
        Op::SumsDone(seq) => {
            if transfer::next_unsummed(tx, seq)?.is_none() {
                tx.execute("UPDATE summing SET everything = 0 WHERE id = 1", [])?;
            }
            Ok(OpResult::Done)
        }
        Op::Summed { key, seq, sha256 } => {
            let said = tx.execute(
                "UPDATE versions SET sha256 = ?3 WHERE key = ?1 AND seq = ?2 AND sha256 IS NULL",
                params![key, seq, sha256],
            )?;
            if said > 0 {
                touch(&key, seq);
            }
            Ok(OpResult::Done)
        }
        Op::Moved { key, seq, moving } => {
            keeping::write_moving(tx, &key, seq, &moving, now)?;
            Ok(OpResult::Done)
        }
        Op::KeepingRan(progress) => {
            keeping::write_progress(tx, &progress)?;
            Ok(OpResult::Done)
        }
        Op::Leave {
            bucket,
            keeping,
            files,
            at,
        } => leave(tx, bucket, &keeping, files, at, seq, now).map(OpResult::Left),
        Op::Follow(token) => {
            tx.execute("DELETE FROM changed", [])?;
            tx.execute(
                "UPDATE follower SET token = ?1, taken = mark WHERE id = 1",
                [token],
            )?;
            Ok(OpResult::Done)
        }
        Op::TakeChanges { upto, was, now } => {
            let same = tx.execute(
                "UPDATE follower SET token = ?3, taken = MAX(taken, ?1) WHERE id = 1 AND token = ?2",
                params![upto, was, now],
            )?;
            if same == 0 {
                return Err(Error::PreconditionFailed);
            }
            tx.execute("DELETE FROM changed WHERE mark <= ?1", [upto])?;
            Ok(OpResult::Done)
        }
        Op::CreateUpload(up) => {
            let lock = (!up.lock.is_empty()).then(|| cbor_ser(&up.lock));
            let tags = (!up.tags.is_empty()).then(|| cbor_ser(&up.tags));
            let sse = up.sse.as_ref().map(cbor_ser);
            tx.execute(
                "INSERT INTO uploads (upload_id, key, initiated_ms, meta, checksum_alg, checksum_type, lock, tags, sse, state) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0)",
                params![up.upload_id, up.key, up.initiated_ms, cbor_ser(&up.meta), up.checksum_alg, up.checksum_type, lock, tags, sse],
            )?;
            Ok(OpResult::Done)
        }
        Op::Rewrap(items) => {
            let mut n = 0u64;
            for item in items {
                n += match item {
                    Rewrap::Version {
                        key,
                        seq,
                        old_kek,
                        new_kek,
                        wrapped,
                    } => tx.execute(
                        "UPDATE versions SET sse_wrapped_dek = ?4, sse_kek_id = ?5 \
                         WHERE key = ?1 AND seq = ?2 AND sse_mode = 'sse-s3' AND sse_kek_id = ?3",
                        params![key, seq, old_kek, wrapped, new_kek],
                    )? as u64,
                    Rewrap::Upload {
                        upload_id,
                        old_kek,
                        sse,
                    } => {
                        let cur: Option<Option<Vec<u8>>> = tx
                            .query_row(
                                "SELECT sse FROM uploads WHERE upload_id = ?1",
                                [&upload_id],
                                |r| r.get(0),
                            )
                            .optional()?;
                        let still_old = cur
                            .flatten()
                            .and_then(|b| cbor_de::<SseRecord>(&b))
                            .is_some_and(|r| r.kek_id.as_deref() == Some(old_kek.as_str()));
                        if still_old {
                            tx.execute(
                                "UPDATE uploads SET sse = ?2 WHERE upload_id = ?1",
                                params![upload_id, cbor_ser(&sse)],
                            )? as u64
                        } else {
                            0
                        }
                    }
                };
            }
            Ok(OpResult::Count(n))
        }
        Op::PutPart { upload_id, part } => {
            upload_state(tx, &upload_id, 0)?;
            let old: Option<(String, i64)> = tx
                .query_row(
                    "SELECT tmp_path, size FROM parts WHERE upload_id = ?1 AND part_number = ?2",
                    params![upload_id, part.part_number],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            tx.execute(
                "INSERT OR REPLACE INTO parts (upload_id, part_number, size, etag, checksum_value, tmp_path, uploaded_ms, claimed) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    upload_id,
                    part.part_number,
                    part.size as i64,
                    part.etag,
                    part.checksum_value,
                    part.file_name,
                    part.uploaded_ms,
                    part.claimed
                ],
            )?;
            let delta = part.size as i64 - old.as_ref().map(|o| o.1).unwrap_or(0);
            tx.execute(
                "UPDATE stats SET mpu_bytes = mpu_bytes + ?1 WHERE id = 1",
                [delta],
            )?;
            Ok(OpResult::Path(old.map(|o| o.0)))
        }
        Op::BeginComplete { upload_id, key } => {
            let up = tx
                .query_row(
                    &format!("SELECT {UPLOAD_COLS}, state FROM uploads WHERE upload_id = ?1"),
                    [&upload_id],
                    |r| Ok((upload_from_row(r)?, r.get::<_, i64>(9)?)),
                )
                .optional()?;
            let (up, state) = up.ok_or(Error::NoSuchUpload)?;
            if up.key != key {
                return Err(Error::NoSuchUpload);
            }
            if state != 0 {
                return Err(Error::ConditionalRequestConflict(
                    "upload is already being completed".into(),
                ));
            }
            tx.execute(
                "UPDATE uploads SET state = 1 WHERE upload_id = ?1",
                [&upload_id],
            )?;
            let parts = list_parts(tx, &upload_id)?;
            Ok(OpResult::Upload(up, parts))
        }
        Op::FinishComplete {
            upload_id,
            rec,
            cond,
            lock,
            origin,
        } => {
            upload_state(tx, &upload_id, 1)?;
            let r = put(tx, rec, &cond, &lock, &origin, seq, now)?;
            remove_upload(tx, &upload_id)?;
            Ok(OpResult::Put(r))
        }
        Op::CancelComplete { upload_id } => {
            tx.execute(
                "UPDATE uploads SET state = 0 WHERE upload_id = ?1",
                [&upload_id],
            )?;
            Ok(OpResult::Done)
        }
        Op::Abort { upload_id } => {
            upload_state(tx, &upload_id, 0)?;
            let parts = list_parts(tx, &upload_id)?;
            remove_upload(tx, &upload_id)?;
            Ok(OpResult::Parts(parts))
        }
    }
}

fn upload_state(tx: &Transaction<'_>, upload_id: &str, want: i64) -> Result<()> {
    let state: Option<i64> = tx
        .query_row(
            "SELECT state FROM uploads WHERE upload_id = ?1",
            [upload_id],
            |r| r.get(0),
        )
        .optional()?;
    match state {
        None => Err(Error::NoSuchUpload),
        Some(s) if s == want => Ok(()),
        Some(_) => Err(Error::ConditionalRequestConflict(
            "upload is being completed".into(),
        )),
    }
}

fn list_parts(tx: &Transaction<'_>, upload_id: &str) -> Result<Vec<PartRecord>> {
    let mut st = tx.prepare_cached(&format!(
        "SELECT {PART_COLS} FROM parts WHERE upload_id = ?1 ORDER BY part_number"
    ))?;
    let rows = st.query_map([upload_id], part_from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn remove_upload(tx: &Transaction<'_>, upload_id: &str) -> Result<()> {
    let bytes: i64 = tx.query_row(
        "SELECT COALESCE(SUM(size), 0) FROM parts WHERE upload_id = ?1",
        [upload_id],
        |r| r.get(0),
    )?;
    tx.execute("DELETE FROM parts WHERE upload_id = ?1", [upload_id])?;
    tx.execute("DELETE FROM uploads WHERE upload_id = ?1", [upload_id])?;
    tx.execute(
        "UPDATE stats SET mpu_bytes = mpu_bytes - ?1 WHERE id = 1",
        [bytes],
    )?;
    Ok(())
}

fn check_cond(tx: &Transaction<'_>, key: &str, cond: &WriteCond) -> Result<()> {
    if *cond == WriteCond::None {
        return Ok(());
    }
    let cur: Option<Option<String>> = tx
        .query_row("SELECT etag FROM current WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?;
    match (cond, cur) {
        (WriteCond::IfNoneMatchAny, Some(_)) => Err(Error::PreconditionFailed),
        (WriteCond::IfMatch(_) | WriteCond::IfMatchAny, None) => Err(Error::NoSuchKey),
        (WriteCond::IfMatch(want), Some(have)) if have.as_deref() != Some(want.as_str()) => {
            Err(Error::PreconditionFailed)
        }
        (WriteCond::IfNoneMatch(e), Some(have)) if have.as_deref() == Some(e.as_str()) => {
            Err(Error::PreconditionFailed)
        }
        _ => Ok(()),
    }
}

/// Whether the version meant is the expected one; `seq` `None` = there is
/// none.
fn check_version(
    tx: &Transaction<'_>,
    key: &str,
    seq: Option<i64>,
    expects: &Expects,
) -> Result<()> {
    let same = match (expects, seq) {
        (_, None) => false,
        (Expects::Write(want), Some(s)) => *want == s,
        (Expects::File { version_id, etag }, Some(s)) => {
            let (vid, tag): (String, Option<String>) = tx.query_row(
                "SELECT version_id, etag FROM versions WHERE key = ?1 AND seq = ?2",
                params![key, s],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            version_id.as_ref().is_none_or(|v| *v == vid)
                && etag.as_ref().is_none_or(|e| Some(e) == tag.as_ref())
        }
    };
    same.then_some(()).ok_or(Error::PreconditionFailed)
}

/// Whether the file has the versions still, and no others when they were
/// all. Sequence numbers are never used twice in a bucket.
fn check_versions(tx: &Transaction<'_>, set: &VersionSet) -> Result<()> {
    let now: std::collections::BTreeSet<i64> = tx
        .prepare_cached("SELECT seq FROM versions WHERE key = ?1")?
        .query_map([&set.key], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let kept = set.seqs.iter().all(|s| now.contains(s));
    let grown = set.all && now.len() != set.seqs.len();
    if kept && !grown {
        Ok(())
    } else {
        Err(Error::PreconditionFailed)
    }
}

/// Whether the settings are still what a change of them is for.
fn check_config(tx: &Transaction<'_>, change: &ConfigChange, cond: &ConfigCond) -> Result<()> {
    let same = match cond {
        ConfigCond::Revision(want) => {
            let cfg = load_config(tx)?;
            *want
                == match change {
                    ConfigChange::Tags(_) => super::revision(&cfg.tags),
                    ConfigChange::Lifecycle(_) => super::revision(&cfg.lifecycle),
                    ConfigChange::Cors(_) => super::revision(&cfg.cors),
                    ConfigChange::Fields(_) => super::revision(&cfg.fields),
                    ConfigChange::Transfer(_) => super::revision(&cfg.transfer),
                    ConfigChange::Naming(_) => super::revision(&cfg.naming),
                    ConfigChange::Keeping(_) => super::revision(&cfg.keeping),
                    _ => return Err(Error::Internal("a revision of a part that has none".into())),
                }
        }
        ConfigCond::PolicyUnreadable => match load_policy(tx) {
            Ok(_) => false,
            Err(e) if super::unreadable_part(&e).is_some() => true,
            Err(e) => return Err(e),
        },
    };
    same.then_some(()).ok_or(Error::PreconditionFailed)
}

// ------------------------------------------------------------ Object Lock

/// The lock of one version. Columns that do not form a valid lock refuse
/// every caller: a version is never treated as unlocked because its lock
/// could not be read (plan §6.5, RS7; RustFS CVE-2026-73288).
fn read_lock(tx: &Transaction<'_>, key: &str, seq: i64) -> Result<(Option<Retention>, bool)> {
    let refused = |what: String| {
        tracing::error!(
            key,
            seq,
            "s3: Object Lock metadata unreadable ({what}); refused"
        );
        Error::AccessDenied(
            "The Object Lock metadata of this object version cannot be read; the version is kept."
                .into(),
        )
    };
    let cols = tx.query_row(
        "SELECT lock_mode, lock_until_ms, legal_hold FROM versions WHERE key = ?1 AND seq = ?2",
        params![key, seq],
        |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    );
    let (mode, until, hold) = cols.map_err(|e| refused(e.to_string()))?;
    lock_from_columns(mode, until, hold).map_err(refused)
}

/// The single check every removal and replacement of a version goes
/// through, inside the transaction that removes it: DELETE of a version,
/// DeleteObjects, an overwrite or delete of the `null` version, and the
/// lifecycle (S3-5) through `Engine::delete_version`. A bucket is removed
/// only when it holds no version at all (`CloseIfEmpty`).
///
/// Legal hold and an active COMPLIANCE retention always refuse; an active
/// GOVERNANCE retention refuses unless `bypass` (the caller checked the
/// permission and wrote the audit entry). Returns whether it was bypassed.
fn ensure_removable(
    tx: &Transaction<'_>,
    key: &str,
    seq: i64,
    bypass: bool,
    now: i64,
) -> Result<bool> {
    let (retention, hold) = read_lock(tx, key, seq)?;
    if hold {
        return Err(Error::AccessDenied(
            "The object version is under legal hold.".into(),
        ));
    }
    match retention.filter(|r| r.active(now)) {
        None => Ok(false),
        Some(r) if r.mode == LockMode::Compliance => Err(Error::AccessDenied(
            "The object version is under COMPLIANCE retention.".into(),
        )),
        Some(_) if !bypass => Err(Error::AccessDenied(
            "The object version is under GOVERNANCE retention.".into(),
        )),
        Some(_) => Ok(true),
    }
}

/// Puts a main audit entry into the outbox, inside the transaction of the
/// change it records. The engine delivers it to the host afterwards.
fn write_audit(tx: &Transaction<'_>, ev: &AuditEvent, now: i64) -> Result<()> {
    let json = serde_json::to_string(ev).map_err(|e| Error::Internal(e.to_string()))?;
    let key = AUDIT_KEY.with(|k| k.get());
    // The seal covers the row's number, so the row is there first.
    tx.execute(
        "INSERT INTO audit_outbox (time_ms, event) VALUES (?1, '')",
        params![now],
    )?;
    let seq = tx.last_insert_rowid();
    let stored = serde_json::to_string(&Sealed {
        mac: hex::encode(mac(&key, &seal_input(seq, now, &json))),
        sealed: json,
    })
    .map_err(|e| Error::Internal(e.to_string()))?;
    tx.execute(
        "UPDATE audit_outbox SET event = ?2 WHERE seq = ?1",
        params![seq, stored],
    )?;
    Ok(())
}

fn retention_json(r: Retention) -> serde_json::Value {
    serde_json::json!({ "mode": r.mode.as_str(), "until_ms": r.until_ms })
}

fn require_lock_bucket(tx: &Transaction<'_>) -> Result<BucketConfig> {
    let cfg = load_config(tx)?;
    if !cfg.object_lock {
        return Err(Error::InvalidRequest(
            "Bucket is missing Object Lock Configuration".into(),
        ));
    }
    Ok(cfg)
}

/// Retention and legal hold of a new version: the request, else the
/// bucket's default retention.
fn resolve_lock(
    cfg: &BucketConfig,
    lock: &LockRequest,
    now: i64,
) -> Result<(Option<Retention>, bool)> {
    if !cfg.object_lock {
        if !lock.is_empty() {
            return Err(Error::InvalidRequest(
                "Bucket is missing Object Lock Configuration".into(),
            ));
        }
        return Ok((None, false));
    }
    let retention = match lock.retention {
        Some(r) if !r.active(now) => {
            return Err(Error::InvalidArgument(
                "The retain until date must be in the future!".into(),
            ))
        }
        Some(r) => Some(r),
        None => cfg.default_retention.map(|d| d.retention_from(now)),
    };
    Ok((retention, lock.legal_hold.unwrap_or(false)))
}

fn set_retention(
    tx: &Transaction<'_>,
    key: &str,
    version_id: Option<&str>,
    new: Option<Retention>,
    bypass: bool,
    now: i64,
) -> Result<RetentionChange> {
    require_lock_bucket(tx)?;
    let (s, vid) = target_version(tx, key, version_id)?;
    let (old, _) = read_lock(tx, key, s)?;
    if new.is_some_and(|n| !n.active(now)) {
        return Err(Error::InvalidArgument(
            "The retain until date must be in the future!".into(),
        ));
    }
    let mut bypassed = false;
    if let Some(o) = old.filter(|o| o.active(now)) {
        // Only the same mode with the same or a later date keeps the lock.
        let extends = new.is_some_and(|n| n.mode == o.mode && n.until_ms >= o.until_ms);
        if !extends {
            match o.mode {
                LockMode::Compliance => {
                    return Err(Error::AccessDenied(
                        "A COMPLIANCE retention can only be extended.".into(),
                    ))
                }
                LockMode::Governance if !bypass => {
                    return Err(Error::AccessDenied(
                        "Shortening, removing or changing a GOVERNANCE retention needs x-amz-bypass-governance-retention.".into(),
                    ))
                }
                LockMode::Governance => bypassed = true,
            }
        }
    }
    tx.execute(
        "UPDATE versions SET lock_mode = ?3, lock_until_ms = ?4 WHERE key = ?1 AND seq = ?2",
        params![
            key,
            s,
            new.map(|n| n.mode.as_str()),
            new.map(|n| n.until_ms)
        ],
    )?;
    Ok(RetentionChange {
        version_id: vid,
        old,
        new,
        bypassed,
    })
}

// ------------------------------------------------------------- changes

/// A version changed, came or went: whoever follows the bucket (`feed.rs`) is
/// told with [`note_touched`], in the transaction that did it.
fn touch(key: &str, seq: i64) {
    TOUCHED.with_borrow_mut(|t| t.push((key.to_string(), seq)));
}

/// Writes the versions of a batch down, each once and all with one step of the
/// counter: one file written touches its version two or three times.
fn note_touched(tx: &Transaction<'_>, mut touched: Vec<(String, i64)>) -> Result<()> {
    touched.sort_unstable();
    touched.dedup();
    if touched.is_empty() {
        return Ok(());
    }
    let count = touched.len() as i64;
    let followed: Option<(i64, i64)> = tx
        .prepare_cached(
            "UPDATE follower SET mark = mark + ?1 WHERE id = 1 AND token IS NOT NULL \
             RETURNING mark, taken",
        )?
        .query_row([count], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((mark, taken)) = followed else {
        return Ok(());
    };
    if mark - taken > MAX_UNTAKEN {
        tracing::warn!("s3: the index fell too far behind a bucket; it will be made anew");
        tx.execute("UPDATE follower SET token = NULL WHERE id = 1", [])?;
        tx.execute("DELETE FROM changed", [])?;
        return Ok(());
    }
    let mut note = tx.prepare_cached(
        "INSERT INTO changed (key, seq, mark) VALUES (?1, ?2, ?3) \
         ON CONFLICT(key, seq) DO UPDATE SET mark = excluded.mark",
    )?;
    for (mark, (key, seq)) in (mark - count + 1..).zip(touched) {
        note.execute(params![key, seq, mark])?;
    }
    Ok(())
}

// --------------------------------------------------------- descriptions

type UserMeta = Vec<(String, String)>;

fn user_meta(tx: &Transaction<'_>, key: &str, seq: i64) -> Result<UserMeta> {
    let stored: Option<Vec<u8>> = tx
        .prepare_cached("SELECT user_meta FROM versions WHERE key = ?1 AND seq = ?2")?
        .query_row(params![key, seq], |r| r.get(0))?;
    Ok(stored.and_then(|b| cbor_de(&b)).unwrap_or_default())
}

/// The id and the description of the current version, when there is one.
fn current_meta(tx: &Transaction<'_>, key: &str) -> Result<Option<(String, UserMeta)>> {
    let current: Option<(String, Option<Vec<u8>>)> = tx
        .prepare_cached(
            "SELECT v.version_id, v.user_meta FROM current c \
             JOIN versions v ON v.key = c.key AND v.seq = c.seq WHERE c.key = ?1",
        )?
        .query_row([key], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(current.map(|(id, meta)| (id, meta.and_then(|b| cbor_de(&b)).unwrap_or_default())))
}

/// Notes how a description changed, in the transaction of the change. The old
/// values are those of `old_version`, when that is another one.
fn write_described(
    tx: &Transaction<'_>,
    key: &str,
    version_id: &str,
    old_version: Option<&str>,
    actor: Option<&str>,
    changed: Vec<(String, Option<String>, Option<String>)>,
    now: i64,
) -> Result<()> {
    if changed.is_empty() {
        return Ok(());
    }
    for (name, old, new) in changed {
        tx.prepare_cached(
            "INSERT INTO described (key, version_id, time_ms, actor, name, old, new, old_version) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?
        .execute(params![
            key,
            version_id,
            now,
            actor,
            name,
            old,
            new,
            old_version
        ])?;
    }
    tx.prepare_cached(
        "DELETE FROM described WHERE key = ?1 AND id <= \
         (SELECT id FROM described WHERE key = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
    )?
    .execute(params![key, MAX_DESCRIBED])?;
    Ok(())
}

// ------------------------------------------------------------- versions

/// Version ids carry their sequence number first (16 hex digits), so a
/// `version-id-marker` resumes a listing without a lookup; the random rest
/// keeps them unguessable.
pub(crate) fn new_version_id(seq: i64) -> String {
    format!("{seq:016x}{}", random_hex(8))
}

/// The version a request names, or the latest one: (seq, version id).
fn target_version(
    tx: &Transaction<'_>,
    key: &str,
    version_id: Option<&str>,
) -> Result<(i64, String)> {
    match version_id {
        Some(v) => {
            let row: Option<(i64, bool)> = tx
                .query_row(
                    "SELECT seq, is_delete_marker FROM versions WHERE key = ?1 AND version_id = ?2",
                    params![key, v],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match row {
                None => Err(Error::NoSuchVersion),
                Some((_, true)) => Err(Error::DeleteMarker {
                    version_id: v.to_string(),
                    by_version: true,
                }),
                Some((s, false)) => Ok((s, v.to_string())),
            }
        }
        None => {
            let row: Option<(i64, String, bool)> = tx
                .query_row(
                    "SELECT seq, version_id, is_delete_marker FROM versions WHERE key = ?1 \
                     ORDER BY seq DESC LIMIT 1",
                    [key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            match row {
                None => Err(Error::NoSuchKey),
                Some((_, v, true)) => Err(Error::DeleteMarker {
                    version_id: v,
                    by_version: false,
                }),
                Some((s, v, false)) => Ok((s, v)),
            }
        }
    }
}

/// `refresh_latest` follows and makes the version the latest one, which also
/// writes the change down.
fn insert_version(
    tx: &Transaction<'_>,
    rec: &ObjectRecord,
    retention: Option<Retention>,
    legal_hold: bool,
    written_by: Option<&str>,
    object_id: Option<&str>,
) -> Result<()> {
    let m = &rec.meta;
    let (calg, cty, cval) = match &rec.checksum {
        Some(c) => (
            Some(c.algorithm.as_str()),
            Some(c.checksum_type.as_str()),
            Some(c.value.as_str()),
        ),
        None => (None, None, None),
    };
    let sse = rec.sse.as_ref();
    let (kind, packing, doubt) = class_columns(rec.class.as_ref());
    tx.prepare_cached(
        "INSERT INTO versions (key, seq, version_id, is_latest, is_delete_marker, size, etag, last_modified_ms, \
         data_id, segments, content_type, content_encoding, content_disposition, content_language, cache_control, \
         expires, user_meta, storage_class, checksum_alg, checksum_type, checksum_value, part_checksums, \
         lock_mode, lock_until_ms, legal_hold, tags, sse_mode, sse_wrapped_dek, sse_kek_id, sse_c_key_hmac, \
         sse_parts, written_by, object_id, kind, packing, doubt, sha256, source_id, keep_days) \
         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, \
         ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37, ?38)",
    )?
    .execute(params![
        rec.key,
        rec.seq,
        rec.version_id,
        rec.is_delete_marker as i64,
        rec.size as i64,
        (!rec.is_delete_marker).then_some(rec.etag.as_str()),
        rec.last_modified_ms,
        rec.data_id,
        rec.segments.as_ref().map(cbor_ser),
        m.content_type,
        m.content_encoding,
        m.content_disposition,
        m.content_language,
        m.cache_control,
        m.expires,
        if m.user_meta.is_empty() { None } else { Some(cbor_ser(&m.user_meta)) },
        m.storage_class,
        calg,
        cty,
        cval,
        rec.part_checksums.as_ref().map(cbor_ser),
        retention.map(|r| r.mode.as_str()),
        retention.map(|r| r.until_ms),
        legal_hold as i64,
        (!rec.tags.is_empty()).then(|| cbor_ser(&rec.tags)),
        sse.map(|e| e.mode.as_str()),
        sse.map(|e| e.wrapped_dek.as_slice()),
        sse.and_then(|e| e.kek_id.as_deref()),
        sse.and_then(|e| e.key_check.as_deref()),
        sse.and_then(|e| e.parts.as_ref()).map(cbor_ser),
        written_by,
        object_id,
        kind,
        packing,
        doubt,
        rec.sha256,
        transfer::source_id(&rec.meta),
        keeping::own_term(&m.user_meta).map(u32::from),
    ])?;
    tx.prepare_cached(
        "UPDATE stats SET versions = versions + 1, version_bytes = version_bytes + ?1 WHERE id = 1",
    )?
    .execute([rec.size as i64])?;
    Ok(())
}

/// Deletes one version row (the caller ran `ensure_removable`); returns
/// its data, if any, and its size.
fn remove_version(tx: &Transaction<'_>, key: &str, seq: i64) -> Result<(Option<DataRef>, u64)> {
    let (data_id, mp, size): (Option<String>, bool, i64) = tx.query_row(
        "SELECT data_id, segments IS NOT NULL, size FROM versions WHERE key = ?1 AND seq = ?2",
        params![key, seq],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    tx.execute(
        "DELETE FROM versions WHERE key = ?1 AND seq = ?2",
        params![key, seq],
    )?;
    keeping::forget_moving(tx, key, seq)?;
    touch(key, seq);
    tx.prepare_cached(
        "UPDATE stats SET versions = versions - 1, version_bytes = version_bytes - ?1 WHERE id = 1",
    )?
    .execute([size])?;
    let data = data_id.map(|data_id| DataRef {
        data_id,
        multipart: mp,
    });
    Ok((data, size.max(0) as u64))
}

/// What removing the `null` version did.
#[derive(Default)]
struct NullRemoved {
    existed: bool,
    data: Option<DataRef>,
    bytes: u64,
    bypassed: bool,
}

/// Removes the `null` version of `key`, if any, through the lock check.
fn remove_null(tx: &Transaction<'_>, key: &str, bypass: bool, now: i64) -> Result<NullRemoved> {
    let seq: Option<i64> = tx
        .query_row(
            "SELECT seq FROM versions WHERE key = ?1 AND version_id = 'null'",
            [key],
            |r| r.get(0),
        )
        .optional()?;
    let Some(seq) = seq else {
        return Ok(NullRemoved::default());
    };
    let bypassed = ensure_removable(tx, key, seq, bypass, now)?;
    let (data, bytes) = remove_version(tx, key, seq)?;
    Ok(NullRemoved {
        existed: true,
        data,
        bytes,
        bypassed,
    })
}

// --------------------------------------------------------------- events

fn events_config(tx: &Transaction<'_>) -> Result<Option<EventsConfig>> {
    let j: Option<String> =
        tx.query_row("SELECT events FROM bucket_config WHERE id = 1", [], |r| {
            r.get(0)
        })?;
    j.map(|j| {
        serde_json::from_str(&j)
            .map_err(|_| Error::Internal("bucket settings unreadable (events)".into()))
    })
    .transpose()
}

/// Adds an outbox row for a change, in its transaction, when the bucket
/// reports this kind of event for this key.
#[allow(clippy::too_many_arguments)]
fn emit(
    tx: &Transaction<'_>,
    kind: &str,
    key: &str,
    version_id: &str,
    size: u64,
    etag: Option<&str>,
    origin: &Origin,
    now: i64,
) -> Result<()> {
    let Some(cfg) = events_config(tx)? else {
        return Ok(());
    };
    if !cfg.wants(kind, key) {
        return Ok(());
    }
    tx.prepare_cached(
        "INSERT INTO events (time_ms, kind, key, version_id, size, etag, actor) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![
        now,
        kind,
        key,
        (version_id != "null").then_some(version_id),
        size as i64,
        etag,
        origin.actor
    ])?;
    Ok(())
}

/// Makes the newest version of `key` the latest one and `current` follow it
/// (no row when it is a delete marker or there is no version left), with the
/// object counters.
fn refresh_latest(tx: &Transaction<'_>, key: &str, now: i64) -> Result<()> {
    type Top = (i64, bool, i64, Option<String>, i64, Option<String>);
    let top: Option<Top> = tx
        .prepare_cached(
            "SELECT seq, is_delete_marker, size, etag, last_modified_ms, storage_class \
             FROM versions WHERE key = ?1 ORDER BY seq DESC LIMIT 1",
        )?
        .query_row([key], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .optional()?;
    let top_seq = top.as_ref().map(|t| t.0).unwrap_or(-1);
    let outdated = tx
        .prepare_cached(
            "UPDATE versions SET is_latest = 0, \
             noncurrent_since_ms = COALESCE(noncurrent_since_ms, ?2) \
             WHERE key = ?1 AND is_latest = 1 AND seq <> ?3 RETURNING seq",
        )?
        .query_map(params![key, now, top_seq], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for seq in outdated {
        touch(key, seq);
    }
    if top.is_some() {
        let new = tx
            .prepare_cached(
                // Brought back by somebody who took away what was newer, it
                // does not go by its age at once.
                "UPDATE versions SET is_latest = 1, noncurrent_since_ms = NULL, \
                 keep_set_ms = iif(noncurrent_since_ms IS NULL, keep_set_ms, ?3) \
                 WHERE key = ?1 AND seq = ?2 AND is_latest = 0",
            )?
            .execute(params![key, top_seq, now])?;
        if new > 0 {
            touch(key, top_seq);
        }
    }
    if top.is_none() {
        // The file is gone: what is written there next is another one.
        tx.prepare_cached("DELETE FROM described WHERE key = ?1")?
            .execute([key])?;
    }
    let old: Option<i64> = tx
        .prepare_cached("SELECT size FROM current WHERE key = ?1")?
        .query_row([key], |r| r.get(0))
        .optional()?;
    let new = match top {
        Some((seq, false, size, etag, lm, sc)) => {
            tx.prepare_cached(
                "INSERT OR REPLACE INTO current (key, seq, size, etag, last_modified_ms, storage_class) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![key, seq, size, etag, lm, sc])?;
            Some(size)
        }
        _ => {
            if old.is_some() {
                tx.execute("DELETE FROM current WHERE key = ?1", [key])?;
            }
            None
        }
    };
    let d_obj = new.is_some() as i64 - old.is_some() as i64;
    let d_bytes = new.unwrap_or(0) - old.unwrap_or(0);
    if d_obj != 0 || d_bytes != 0 {
        tx.prepare_cached(
            "UPDATE stats SET objects = objects + ?1, bytes = bytes + ?2 WHERE id = 1",
        )?
        .execute(params![d_obj, d_bytes])?;
    }
    Ok(())
}

/// A new version of `rec.key`. Without versioning (and when suspended) it
/// replaces the `null` version, which must pass the lock check.
fn put(
    tx: &Transaction<'_>,
    mut rec: ObjectRecord,
    cond: &WriteCond,
    lock: &LockRequest,
    origin: &Origin,
    seq: &mut i64,
    now: i64,
) -> Result<PutResult> {
    let cfg = load_config(tx)?;
    check_cond(tx, &rec.key, cond)?;
    let rules = cfg.transfer();
    if !origin.in_place {
        // Asked before the data came as well; the rules or the files may have
        // changed since.
        if rules.checksum_required && origin.checked.is_none() {
            return Err(Error::ChecksumMissing);
        }
        let source_id = transfer::source_id(&rec.meta);
        let there = transfer::repeated(tx, &rules, source_id, rec.sha256.as_deref())?;
        if let Some(there) = there {
            return Err(Error::AlreadyStored(Box::new(there)));
        }
    }
    let (retention, hold) = resolve_lock(&cfg, lock, now)?;
    let object = object_id(tx, &rec.key)?.or_else(|| rec.data_id.clone());
    let before = current_meta(tx, &rec.key)?;
    let described = before
        .as_ref()
        .map(|(_, old)| fields::changed(&cfg.settable(), old, &rec.meta.user_meta));
    let replaced = match cfg.versioning {
        Versioning::Enabled => None,
        Versioning::Off | Versioning::Suspended => remove_null(tx, &rec.key, false, now)?.data,
    };
    *seq += 1;
    rec.seq = *seq;
    rec.version_id = match cfg.versioning {
        Versioning::Enabled => new_version_id(*seq),
        _ => "null".into(),
    };
    rec.is_delete_marker = false;
    insert_version(
        tx,
        &rec,
        retention,
        hold,
        origin.actor.as_deref(),
        object.as_deref(),
    )?;
    refresh_latest(tx, &rec.key, now)?;
    write_described(
        tx,
        &rec.key,
        &rec.version_id,
        before
            .as_ref()
            .map(|(id, _)| id.as_str())
            .filter(|id| *id != rec.version_id),
        origin.actor.as_deref(),
        described.unwrap_or_default(),
        now,
    )?;
    if let Some(checked) = origin.checked.as_ref().filter(|_| rules.checksum_required) {
        let line = Transfer {
            id: 0,
            time_ms: now,
            key: rec.key.clone(),
            size: Some(rec.size),
            outcome: Outcome::Match,
            algorithm: Some(checked.algorithm.to_string()),
            claimed: Some(checked.claimed.clone()),
            computed: None,
            source_id: transfer::source_id(&rec.meta).map(str::to_string),
            actor: origin.actor.clone(),
            part: None,
            version_id: Some(rec.version_id.clone()),
            stored_as: None,
        };
        transfer::write(tx, &line)?;
    }
    emit(
        tx,
        origin.created_kind(),
        &rec.key,
        &rec.version_id,
        rec.size,
        Some(&rec.etag),
        origin,
        now,
    )?;
    Ok(PutResult {
        seq: rec.seq,
        version_id: rec.version_id,
        versioning: cfg.versioning,
        replaced,
    })
}

fn delete(
    tx: &Transaction<'_>,
    item: Deletion,
    origin: &Origin,
    seq: &mut i64,
    now: i64,
) -> Result<DeleteResult> {
    let Deletion {
        key,
        version_id,
        bypass,
        expects,
    } = item;
    let key = key.as_str();
    if let (Some(e), None) = (&expects, &version_id) {
        let current = "SELECT seq FROM current WHERE key = ?1";
        let current = tx.query_row(current, [key], |r| r.get(0)).optional()?;
        check_version(tx, key, current, e)?;
    }
    if let Some(vid) = version_id {
        let row: Option<(i64, bool)> = tx
            .query_row(
                "SELECT seq, is_delete_marker FROM versions WHERE key = ?1 AND version_id = ?2",
                params![key, vid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        // Deleting a version that does not exist succeeds (S3).
        let Some((s, marker)) = row else {
            return Ok(DeleteResult {
                version_id: Some(vid),
                ..Default::default()
            });
        };
        if let Some(e) = &expects {
            check_version(tx, key, Some(s), e)?;
        }
        let bypassed = ensure_removable(tx, key, s, bypass, now)?;
        let (removed, bytes) = remove_version(tx, key, s)?;
        refresh_latest(tx, key, now)?;
        emit(
            tx,
            origin.removed_kind(false),
            key,
            &vid,
            bytes,
            None,
            origin,
            now,
        )?;
        return Ok(DeleteResult {
            version_id: Some(vid),
            delete_marker: marker,
            removed,
            bypassed,
            bytes,
        });
    }
    let cfg = load_config(tx)?;
    let null = match cfg.versioning {
        Versioning::Enabled => NullRemoved::default(),
        Versioning::Off | Versioning::Suspended => remove_null(tx, key, bypass, now)?,
    };
    if cfg.versioning == Versioning::Off {
        refresh_latest(tx, key, now)?;
        if null.existed {
            emit(
                tx,
                origin.removed_kind(false),
                key,
                "null",
                null.bytes,
                None,
                origin,
                now,
            )?;
        }
        return Ok(DeleteResult {
            removed: null.data,
            bypassed: null.bypassed,
            bytes: null.bytes,
            ..Default::default()
        });
    }
    *seq += 1;
    let id = match cfg.versioning {
        Versioning::Enabled => new_version_id(*seq),
        _ => "null".into(),
    };
    let version_id = insert_marker(tx, key, id, origin, *seq, now)?;
    Ok(DeleteResult {
        version_id: Some(version_id),
        delete_marker: true,
        removed: null.data,
        bypassed: null.bypassed,
        bytes: null.bytes,
    })
}

/// Hides the versions of `key` behind a delete marker. Returns its id.
fn insert_marker(
    tx: &Transaction<'_>,
    key: &str,
    version_id: String,
    origin: &Origin,
    seq: i64,
    now: i64,
) -> Result<String> {
    let marker = ObjectRecord {
        key: key.to_string(),
        seq,
        version_id,
        size: 0,
        etag: String::new(),
        last_modified_ms: now,
        data_id: None,
        segments: None,
        meta: Default::default(),
        checksum: None,
        part_checksums: None,
        is_latest: true,
        is_delete_marker: true,
        retention: None,
        legal_hold: false,
        tags: Vec::new(),
        sse: None,
        class: None,
        sha256: None,
    };
    insert_version(tx, &marker, None, false, origin.actor.as_deref(), None)?;
    refresh_latest(tx, key, now)?;
    emit(
        tx,
        origin.removed_kind(true),
        key,
        &marker.version_id,
        0,
        None,
        origin,
        now,
    )?;
    Ok(marker.version_id)
}

// -------------------------------------------------- files whose time is over

/// `None`: the bucket keeps its files in another way by now, and nothing was
/// done. Otherwise what came of each of `files`, in their order; those that
/// went and the entry about them are one transaction.
fn leave(
    tx: &Transaction<'_>,
    bucket: String,
    keeping: &Keeping,
    files: Vec<Leaving>,
    at: i64,
    seq: &mut i64,
    now: i64,
) -> Result<Option<Vec<Left>>> {
    if load_config(tx)?.keeping.as_ref() != Some(keeping) {
        return Ok(None);
    }
    let origin = Origin::new(Via::Lifecycle, None);
    let mut out = Vec::with_capacity(files.len());
    let (mut gone, mut size) = (0u64, 0u64);
    for f in files {
        let left = leave_one(tx, keeping, f, at, &origin, seq, now)?;
        if let Left::Gone { bytes, .. } = &left {
            gone += 1;
            size += bytes;
        }
        out.push(left);
    }
    if gone > 0 {
        keeping::note_gone(tx, keeping, gone)?;
        let archive = match &keeping.then {
            Then::Remove => None,
            Then::Archive(archive) => Some(archive),
        };
        let ev = AuditEvent {
            action: keeping::APPLIED.into(),
            principal: Some(Principal {
                owner_id: keeping.by.clone(),
                ..Default::default()
            }),
            bucket,
            key: None,
            version_id: None,
            details: serde_json::json!({
                "files": gone,
                "bytes": size,
                "then": if archive.is_some() { "archived" } else { "deleted" },
                "archive": archive,
            }),
        };
        write_audit(tx, &ev, now)?;
    }
    Ok(Some(out))
}

fn leave_one(
    tx: &Transaction<'_>,
    keeping: &Keeping,
    f: Leaving,
    at: i64,
    origin: &Origin,
    seq: &mut i64,
    now: i64,
) -> Result<Left> {
    let Some(version_id) = keeping::may_leave(tx, keeping, &f, at)? else {
        return Ok(Left::Changed);
    };
    // A clock set ahead since the pass began ends no lock.
    match ensure_removable(tx, &f.key, f.seq, false, now.min(at)) {
        Ok(_) => {}
        Err(Error::AccessDenied(_)) => return Ok(Left::Locked),
        Err(e) => return Err(e),
    }
    let earlier: Option<bool> = tx
        .prepare_cached(
            "SELECT is_delete_marker FROM versions WHERE key = ?1 AND seq < ?2 \
             ORDER BY seq DESC LIMIT 1",
        )?
        .query_row(params![f.key, f.seq], |r| r.get(0))
        .optional()?;
    if earlier == Some(false) {
        // The marker comes first, so the earlier version is not the current
        // one at any time and stays as long as it would have. Its id is one
        // of its own also while versioning is suspended: a `null` one would
        // take the place of an earlier version.
        *seq += 1;
        insert_marker(tx, &f.key, new_version_id(*seq), origin, *seq, now)?;
    }
    let item = Deletion {
        key: f.key,
        version_id: Some(version_id),
        bypass: false,
        expects: Some(Expects::Write(f.seq)),
    };
    let done = delete(tx, item, origin, seq, now)?;
    Ok(Left::Gone {
        data: done.removed,
        bytes: done.bytes,
    })
}

// ------------------------------------------------------------ lifecycle

/// One lifecycle removal after checking again that it is still due; a
/// version that changed since it was selected is skipped (`None`). The
/// removal itself is an ordinary delete: same lock check, same events.
fn lifecycle(
    tx: &Transaction<'_>,
    target: LifecycleTarget,
    seq: &mut i64,
    now: i64,
) -> Result<Option<DeleteResult>> {
    type Row = (bool, bool, i64, i64, Option<i64>, String, Option<Vec<u8>>);
    let row = |key: &str, s: i64| -> Result<Option<Row>> {
        Ok(tx
            .query_row(
                "SELECT is_latest, is_delete_marker, size, last_modified_ms, \
                 COALESCE(noncurrent_since_ms, last_modified_ms), version_id, tags \
                 FROM versions WHERE key = ?1 AND seq = ?2",
                params![key, s],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()?)
    };
    let tags_of =
        |b: Option<Vec<u8>>| -> Tags { b.and_then(|b| cbor_de::<Tags>(&b)).unwrap_or_default() };
    let origin = Origin::new(Via::Lifecycle, None);
    match target {
        LifecycleTarget::Current {
            key,
            seq: s,
            rule,
            at,
        } => {
            let Some((latest, marker, size, lm, _, _, tags)) = row(&key, s)? else {
                return Ok(None);
            };
            let size = size.max(0) as u64;
            let due =
                rule.current_due(lm).is_some_and(|d| d <= at) && load_config(tx)?.keeping.is_none();
            if !latest || marker || !due || !rule.matches(&key, &tags_of(tags), size) {
                return Ok(None);
            }
            let item = Deletion {
                key,
                ..Default::default()
            };
            delete(tx, item, &origin, seq, now).map(Some)
        }
        LifecycleTarget::Noncurrent {
            key,
            seq: s,
            rule,
            at,
        } => {
            let Some((latest, _, size, _, since, vid, tags)) = row(&key, s)? else {
                return Ok(None);
            };
            let Some(n) = &rule.noncurrent else {
                return Ok(None);
            };
            let size = size.max(0) as u64;
            let due = since.is_some_and(|t| t <= started_by(at, n.days));
            if latest || !due || !rule.matches(&key, &tags_of(tags), size) {
                return Ok(None);
            }
            if let Some(keep) = n.newer_versions {
                let newer: i64 = tx.query_row(
                    "SELECT count(*) FROM versions WHERE key = ?1 AND seq > ?2 \
                     AND is_latest = 0 AND is_delete_marker = 0",
                    params![key, s],
                    |r| r.get(0),
                )?;
                if newer < i64::from(keep) {
                    return Ok(None);
                }
            }
            let item = Deletion {
                key,
                version_id: Some(vid),
                ..Default::default()
            };
            delete(tx, item, &origin, seq, now).map(Some)
        }
        LifecycleTarget::ExpiredMarker { key, seq: s, rule } => {
            let Some((latest, marker, _, _, _, vid, _)) = row(&key, s)? else {
                return Ok(None);
            };
            let only: i64 = tx.query_row(
                "SELECT count(*) FROM versions WHERE key = ?1",
                [&key],
                |r| r.get(0),
            )?;
            if !latest || !marker || only != 1 || !key.starts_with(rule.key_prefix()) {
                return Ok(None);
            }
            let item = Deletion {
                key,
                version_id: Some(vid),
                ..Default::default()
            };
            delete(tx, item, &origin, seq, now).map(Some)
        }
    }
}

fn store_config(tx: &Transaction<'_>, cfg: &BucketConfig) -> Result<()> {
    let default = cfg
        .default_retention
        .map(|d| serde_json::to_string(&d))
        .transpose()
        .map_err(|e| Error::Internal(e.to_string()))?;
    let ser = |e: serde_json::Error| Error::Internal(e.to_string());
    let lifecycle = cfg
        .lifecycle
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let cors = cfg
        .cors
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let events = cfg
        .events
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let pab = cfg
        .public_access_block
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let fields = cfg
        .fields
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let transfer = cfg
        .transfer
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let naming = cfg
        .naming
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let keeping = cfg
        .keeping
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(ser)?;
    let principals = cfg
        .policy
        .as_ref()
        .map(|p| serde_json::to_string(p.parsed.bindings()))
        .transpose()
        .map_err(ser)?;
    tx.execute(
        "UPDATE bucket_config SET versioning = ?1, object_lock = ?2, default_retention = ?3, tags = ?4, \
         lifecycle = ?5, cors = ?6, events = ?7, encryption = ?8, policy = ?9, public_access_block = ?10, \
         policy_principals = ?11, fields = ?12, transfer = ?13, naming = ?14, keeping = ?15 \
         WHERE id = 1",
        params![
            cfg.versioning.as_str(),
            cfg.object_lock as i64,
            default,
            cfg.tags.as_ref().map(cbor_ser),
            lifecycle,
            cors,
            events,
            cfg.encryption.map(|e| e.as_str()),
            cfg.policy.as_ref().map(|p| p.text.as_str()),
            pab,
            principals,
            fields,
            transfer,
            naming,
            keeping
        ],
    )?;
    Ok(())
}

fn set_config(tx: &Transaction<'_>, change: ConfigChange) -> Result<BucketConfig> {
    if let ConfigChange::Policy(p) = change {
        // Only the policy columns: a stored policy that no longer parses
        // (audit W5) must not block its own replacement or removal.
        let principals = p
            .as_ref()
            .map(|p| serde_json::to_string(p.parsed.bindings()))
            .transpose()
            .map_err(|e| Error::Internal(e.to_string()))?;
        tx.execute(
            "UPDATE bucket_config SET policy = ?1, policy_principals = ?2 WHERE id = 1",
            params![p.as_ref().map(|p| p.text.as_str()), principals],
        )?;
        return load_config(tx);
    }
    let mut cfg = load_config(tx)?;
    match change {
        ConfigChange::Versioning(v) => {
            if v == Versioning::Off {
                return Err(Error::MalformedXml(
                    "Versioning can only be Enabled or Suspended".into(),
                ));
            }
            if cfg.object_lock && v != Versioning::Enabled {
                return Err(Error::InvalidBucketState(
                    "An Object Lock configuration is present on this bucket, so the versioning state cannot be changed."
                        .into(),
                ));
            }
            cfg.versioning = v;
        }
        ConfigChange::CreatedWithLock => {
            cfg.versioning = Versioning::Enabled;
            cfg.object_lock = true;
        }
        ConfigChange::ObjectLock(default) => {
            if !cfg.object_lock && cfg.versioning != Versioning::Enabled {
                return Err(Error::InvalidBucketState(
                    "Versioning must be 'Enabled' on the bucket to apply a Object Lock configuration"
                        .into(),
                ));
            }
            cfg.object_lock = true;
            cfg.default_retention = default;
        }
        ConfigChange::Tags(t) => cfg.tags = t,
        ConfigChange::Lifecycle(l) => cfg.lifecycle = l,
        ConfigChange::Cors(c) => cfg.cors = c,
        ConfigChange::Events(e) => {
            if e.is_none() {
                tx.execute("DELETE FROM events", [])?;
            }
            cfg.events = e;
        }
        ConfigChange::Encryption(e) => cfg.encryption = e,
        ConfigChange::Policy(_) => unreachable!("handled above"),
        ConfigChange::PublicAccessBlock(p) => cfg.public_access_block = p,
        ConfigChange::Fields(f) => cfg.fields = f,
        ConfigChange::Naming(n) => cfg.naming = n,
        ConfigChange::Keeping(k) => cfg.keeping = k,
        ConfigChange::Transfer(t) => {
            cfg.transfer = t;
            // Only this rule looks a file up by its content.
            tx.execute_batch(if cfg.transfer().refuse_same_content {
                "CREATE INDEX IF NOT EXISTS versions_content ON versions(sha256) \
                 WHERE sha256 IS NOT NULL"
            } else {
                "DROP INDEX IF EXISTS versions_content"
            })?;
        }
    }
    store_config(tx, &cfg)?;
    Ok(cfg)
}
