//! How long the current files of a bucket stay in it, and where they go then:
//! away, or to the archive, which is another bucket of the instance on any of
//! its nodes. [`crate::carry`] takes them there and lets them go.
//!
//! A file's time is its own (`x-amz-meta-keep-days`, given by the sender or
//! by a person at the console), else that of its kind, else the bucket's. So
//! every file has one, and a new time of the bucket holds for the files that
//! are there already. Because of them nothing happens sooner than a day after
//! a time was saved, of the bucket or of a single file.
//!
//! A bucket nobody set this in goes by its lifecycle rules alone. In any
//! other the time of a file decides, and no rule takes a current file away.
//! A lock always wins over both.

use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};

use super::engine::BucketHandle;
use super::fields::{Field, Holds};
use super::kind::Kind;
use super::lock::DAY_MS;
use super::meta::DataRef;
use super::volume::now_ms;
use super::Engine;
use crate::error::{Error, Result};
use crate::platform::Principal;

/// `x-amz-meta-` name of a file's own time: `30`, `60`, `90` or `forever`.
pub const KEEP_DAYS: &str = "keep-days";
/// The times to choose from, in days, besides "forever".
pub const TERMS: [u32; 3] = [30, 60, 90];
const FOREVER: &str = "forever";

pub(crate) const HOUR_MS: i64 = 3_600_000;

/// The entry of the audit log about files that went together.
pub const APPLIED: &str = "s3.keeping.apply";

/// How long: one of [`TERMS`] or, as 0, forever, which is the longest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u32", try_from = "u32")]
pub struct Term(u32);

impl Ord for Term {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let of = |t: &Self| t.days().unwrap_or(u32::MAX);
        of(self).cmp(&of(other))
    }
}

impl PartialOrd for Term {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Term {
    pub const FOREVER: Term = Term(0);

    /// `None` = forever.
    pub fn days(self) -> Option<u32> {
        (self.0 > 0).then_some(self.0)
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            FOREVER => Some(Self::FOREVER),
            days => Self::try_from(days.parse::<u32>().ok().filter(|d| *d > 0)?).ok(),
        }
    }
}

impl TryFrom<u32> for Term {
    type Error = String;

    fn try_from(days: u32) -> std::result::Result<Self, String> {
        if days == 0 || TERMS.contains(&days) {
            Ok(Self(days))
        } else {
            Err(format!("files are not kept for {days} days"))
        }
    }
}

impl From<Term> for u32 {
    fn from(t: Term) -> u32 {
        t.0
    }
}

impl std::fmt::Display for Term {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.days() {
            Some(days) => write!(f, "{days}"),
            None => f.write_str(FOREVER),
        }
    }
}

/// What comes after the time of a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Then {
    Remove,
    /// To this bucket.
    Archive(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keeping {
    pub term: Term,
    /// Other times for some kinds of files.
    pub kinds: Vec<(Kind, Term)>,
    pub then: Then,
    /// When and by whom it was set (`Principal::owner_id`): the archive is
    /// written with the rights of that person.
    pub since_ms: i64,
    pub by: String,
}

impl Keeping {
    /// As `who` sets it now.
    pub fn new(term: Term, kinds: Vec<(Kind, Term)>, then: Then, who: &Principal) -> Self {
        Self {
            term,
            kinds,
            then,
            since_ms: now_ms(),
            by: who.owner_id.clone(),
        }
    }

    pub fn validate(&self, bucket: &str) -> Result<()> {
        let refuse = |what: String| Err(Error::InvalidArgument(what));
        for (i, (kind, _)) in self.kinds.iter().enumerate() {
            if self.kinds[..i].iter().any(|(k, _)| k == kind) {
                return refuse(format!("the kind {} is there twice", kind.as_str()));
            }
        }
        match &self.then {
            Then::Archive(to) if to == bucket => {
                refuse("a bucket cannot be its own archive".into())
            }
            Then::Archive(to) if to.is_empty() => refuse("the archive has no name".into()),
            _ => Ok(()),
        }
    }

    /// A file nobody has looked at yet (`kind` is `None`) may be of any kind,
    /// so it has the longest of the times.
    pub fn term_of(&self, kind: Option<&str>, own: Option<Term>) -> Term {
        let mut kinds = self.kinds.iter();
        own.unwrap_or_else(|| match kind {
            Some(kind) => {
                let of_kind = kinds.find(|(k, _)| k.as_str() == kind);
                of_kind.map_or(self.term, |(_, t)| *t)
            }
            None => kinds.fold(self.term, |longest, (_, t)| longest.max(*t)),
        })
    }

    /// The full hour at which the first file may go.
    pub fn starts_ms(&self) -> i64 {
        Self::starts_after(self.since_ms)
    }

    /// [`Self::starts_ms`] of a setting saved then: a day later at the soonest.
    pub fn starts_after(since_ms: i64) -> i64 {
        (since_ms.saturating_add(DAY_MS)).div_euclid(HOUR_MS) * HOUR_MS + HOUR_MS
    }

    /// When a file goes; `None` = never.
    pub(crate) fn due_ms(&self, of: &Timed) -> Option<i64> {
        let days = self.term_of(of.kind.as_deref(), of.own).days()?;
        let due = of.written_ms.saturating_add(i64::from(days) * DAY_MS);
        let set = of.touched_ms.map_or(i64::MIN, Self::starts_after);
        Some(due.max(self.starts_ms()).max(set))
    }
}

/// What the time of a file goes by.
#[derive(Debug, Clone, Default)]
pub(crate) struct Timed {
    pub kind: Option<String>,
    pub own: Option<Term>,
    /// When a person last gave it its own time, took it away or brought the
    /// file back. `None`: it is there as it was written.
    pub touched_ms: Option<i64>,
    pub written_ms: i64,
}

/// The columns [`timed_from`] reads.
const TIMED_COLS: &str = "v.kind, v.keep_days, v.keep_set_ms, v.last_modified_ms";

fn timed_from(r: &Row<'_>, at: usize) -> rusqlite::Result<Timed> {
    Ok(Timed {
        kind: r.get(at)?,
        own: term_from(r.get(at + 1)?),
        touched_ms: r.get(at + 2)?,
        written_ms: r.get(at + 3)?,
    })
}

/// The file's own time, when it was given one. One that does not read is
/// taken for "forever": it would cost the file otherwise.
pub fn own_term(meta: &[(String, String)]) -> Option<Term> {
    let (_, text) = meta.iter().find(|(n, _)| n == KEEP_DAYS)?;
    Some(Term::parse(text).unwrap_or(Term::FOREVER))
}

/// Refuses a time nobody can mean, so the sender learns of it at once.
pub(super) fn check_own(meta: &[(String, String)]) -> Result<()> {
    match meta.iter().find(|(n, _)| n == KEEP_DAYS) {
        Some((_, text)) if Term::parse(text).is_none() => Err(Error::InvalidArgument(format!(
            "x-amz-meta-{KEEP_DAYS} is one of 30, 60, 90 and {FOREVER}"
        ))),
        _ => Ok(()),
    }
}

/// The time of a file as something a person sets like a field of its
/// description.
pub(super) fn own_field() -> Field {
    let forever = std::iter::once(FOREVER.to_string());
    Field {
        name: KEEP_DAYS.into(),
        label: None,
        holds: Holds::List,
        options: TERMS.iter().map(u32::to_string).chain(forever).collect(),
    }
}

// ------------------------------------------------------ what a bucket holds

/// Under a lock, or under one that does not read.
pub(super) const LOCKED: &str =
    "(v.legal_hold IS NOT 0 OR (v.lock_mode IS NULL) <> (v.lock_until_ms IS NULL) \
                      OR COALESCE(v.lock_until_ms > ?1, 0))";

/// So many of the current files are alike in what decides about their time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alike {
    pub kind: Option<String>,
    pub own: Option<Term>,
    pub locked: bool,
    /// Only their owner's key opens them: they cannot go to an archive.
    pub sealed: bool,
    pub files: u64,
    pub bytes: u64,
    pub oldest_ms: i64,
}

fn term_from(days: Option<i64>) -> Option<Term> {
    let days = days?;
    let known = u32::try_from(days).ok().and_then(|d| d.try_into().ok());
    Some(known.unwrap_or(Term::FOREVER))
}

fn alike(c: &Connection, now: i64) -> Result<Vec<Alike>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT v.kind, v.keep_days, {LOCKED}, v.sse_mode IS 'sse-c', count(*), \
         SUM(v.size), MIN(v.last_modified_ms) FROM versions v \
         WHERE v.is_latest = 1 AND v.is_delete_marker = 0 GROUP BY 1, 2, 3, 4 ORDER BY 5 DESC"
    ))?;
    let rows = st.query_map([now], |r| {
        Ok(Alike {
            kind: r.get(0)?,
            own: term_from(r.get(1)?),
            locked: r.get(2)?,
            sealed: r.get(3)?,
            files: r.get::<_, i64>(4)? as u64,
            bytes: r.get::<_, i64>(5)? as u64,
            oldest_ms: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// ------------------------------------------------- files whose time is over

/// Why a file, or every file of a bucket, is still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// Every file waits.
    ArchiveSilent,
    ArchiveGone,
    ArchiveDenied,
    ArchiveFull,
    /// It keeps no earlier versions: a copy could take the place of another.
    ArchiveUnversioned,
    /// Whoever set the archive cannot sign requests any more.
    Nobody,
    /// This node failed at it; its log says how.
    OwnFault,
    /// This one does.
    Locked,
    CustomerKey,
    /// The file does not read, or is not what it was when it was stored.
    Damaged,
    /// The copy is there and is not the same.
    CopyDiffers,
    NameTooLong,
    /// It came from the archive.
    CameBack,
    /// The archive did not take it.
    Refused,
    /// Something beyond the store names it ([`crate::platform::Platform::named_elsewhere`]).
    NamedElsewhere,
}

impl Why {
    pub fn stops_all(self) -> bool {
        use Why::*;
        matches!(
            self,
            ArchiveSilent
                | ArchiveGone
                | ArchiveDenied
                | ArchiveFull
                | ArchiveUnversioned
                | Nobody
                | OwnFault
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub why: Why,
    /// The code the archive refused the file with; of a file named
    /// elsewhere, what names it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
}

impl From<Why> for Problem {
    fn from(why: Why) -> Self {
        Self {
            why,
            code: String::new(),
        }
    }
}

/// Where the copy of a file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub bucket: String,
    pub key: String,
    pub version_id: String,
    /// Of the headers it was described with ([`crate::carry`]). `None`: the
    /// file is described differently since.
    pub told: Option<String>,
    /// Of the description the archive gave it out with then.
    pub seen: String,
}

/// What came of taking a file to the archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Moving {
    pub copy: Option<Copy>,
    pub problem: Option<Problem>,
}

impl Moving {
    /// The copy in this archive was read back and is the same file, described
    /// the same.
    pub fn is_in(&self, archive: &str) -> bool {
        let copy = self.copy.as_ref().filter(|c| c.bucket == archive);
        self.problem.is_none() && copy.is_some_and(|c| c.told.is_some())
    }
}

const MOVING_COLS: &str = "m.bucket, m.copy_key, m.copy_version, m.told, m.seen, m.problem";

/// Columns [`MOVING_COLS`] from `at` on.
fn moving_from(r: &Row<'_>, at: usize) -> rusqlite::Result<Moving> {
    let problem: Option<String> = r.get(at + 5)?;
    Ok(Moving {
        copy: match (r.get(at)?, r.get(at + 1)?, r.get(at + 2)?, r.get(at + 4)?) {
            (Some(bucket), Some(key), Some(version_id), Some(seen)) => Some(Copy {
                bucket,
                key,
                version_id,
                told: r.get(at + 3)?,
                seen,
            }),
            _ => None,
        },
        problem: problem.and_then(|p| serde_json::from_str(&p).ok()),
    })
}

/// A file whose time is over.
#[derive(Debug, Clone)]
pub(crate) struct Due {
    pub key: String,
    pub seq: i64,
    pub locked: bool,
    pub sealed: bool,
    pub moving: Moving,
}

pub(crate) struct DuePage {
    pub files: Vec<Due>,
    /// Where the next page begins; `None` = there is none.
    pub next: Option<String>,
}

/// So many files are looked at for one [`DuePage`].
const PAGE: usize = 1000;

/// The files after `after` whose time is over by `now`.
pub(crate) fn due(c: &Connection, keeping: &Keeping, now: i64, after: &str) -> Result<DuePage> {
    let mut page = DuePage {
        files: Vec::new(),
        next: None,
    };
    if now < keeping.starts_ms() {
        return Ok(page);
    }
    // No time is shorter than this one.
    let youngest = now - i64::from(TERMS[0]) * DAY_MS;
    let mut st = c.prepare_cached(&format!(
        "SELECT v.key, v.seq, {LOCKED}, v.sse_mode IS 'sse-c', {TIMED_COLS}, {MOVING_COLS} \
         FROM current c JOIN versions v ON v.key = c.key AND v.seq = c.seq \
         LEFT JOIN moving m ON m.key = v.key AND m.seq = v.seq \
         WHERE c.key > ?2 AND c.last_modified_ms <= ?3 ORDER BY c.key LIMIT ?4"
    ))?;
    // A lock is judged by the clock of the wall, whatever `now` is.
    let mut rows = st.query(params![now_ms(), after, youngest, PAGE as i64])?;
    let mut seen = 0;
    while let Some(r) = rows.next()? {
        seen += 1;
        let key: String = r.get(0)?;
        page.next = Some(key.clone());
        if keeping.due_ms(&timed_from(r, 4)?).is_some_and(|d| d <= now) {
            page.files.push(Due {
                key,
                seq: r.get(1)?,
                locked: r.get(2)?,
                sealed: r.get(3)?,
                moving: moving_from(r, 8)?,
            });
        }
    }
    if seen < PAGE {
        page.next = None;
    }
    Ok(page)
}

/// A file on its way out.
#[derive(Debug, Clone)]
pub(crate) struct Leaving {
    pub key: String,
    pub seq: i64,
    /// The copy of it that was just proven.
    pub copy: Option<Copy>,
}

/// What came of a file on its way out.
#[derive(Debug)]
pub(crate) enum Left {
    Gone {
        data: Option<DataRef>,
        bytes: u64,
    },
    /// Somebody put a lock on it meanwhile.
    Locked,
    /// It was replaced, described anew or given another time meanwhile.
    Changed,
}

/// Whether the file may still go at `at`, by all that is written about it now
/// but its lock. Its version id.
pub(super) fn may_leave(
    tx: &Transaction<'_>,
    keeping: &Keeping,
    f: &Leaving,
    at: i64,
) -> Result<Option<String>> {
    let mut st = tx.prepare_cached(&format!(
        "SELECT v.version_id, {TIMED_COLS}, {MOVING_COLS} \
         FROM versions v LEFT JOIN moving m ON m.key = v.key AND m.seq = v.seq \
         WHERE v.key = ?1 AND v.seq = ?2 AND v.is_latest = 1 AND v.is_delete_marker = 0"
    ))?;
    let mut rows = st.query(params![f.key, f.seq])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let due = keeping.due_ms(&timed_from(r, 1)?).is_some_and(|d| d <= at);
    let copied = match &keeping.then {
        Then::Remove => true,
        Then::Archive(archive) => {
            let moving = moving_from(r, 5)?;
            moving.is_in(archive) && moving.copy == f.copy
        }
    };
    Ok((due && copied).then_some(r.get(0)?))
}

/// How the files of a bucket went, the last time any were due.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// [`Keeping::since_ms`] of the setting they went by.
    pub since_ms: i64,
    pub ran_ms: i64,
    /// None of them went and none goes before: see [`super::clock`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rests_until_ms: Option<i64>,
    /// What keeps every file from going.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// Files that went since it was set, and those that go next.
    pub gone: u64,
    pub waiting: u64,
    /// Files that stay for a reason of their own; the first of them.
    pub staying: u64,
    pub stay: Vec<(String, Problem)>,
}

impl Progress {
    /// The most files named one by one.
    const NAMED: usize = 100;

    pub(crate) fn stays(&mut self, key: String, why: Problem) {
        self.staying += 1;
        if self.stay.len() < Self::NAMED {
            self.stay.push((key, why));
        }
    }
}

/// How long one file stays, and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// Its own time, when it has one, the one it would have without it, and
    /// the one that holds.
    pub own: Option<Term>,
    pub usual: Term,
    pub term: Term,
    /// When it goes; `None` = never.
    pub due_ms: Option<i64>,
    /// It does not go sooner by any other time it is given now.
    pub starts_ms: i64,
    pub then: Then,
    pub locked: bool,
    /// Why it is still there although it was tried.
    pub problem: Option<Problem>,
}

fn kept(c: &Connection, keeping: &Keeping, key: &str, version: &str) -> Result<Option<Kept>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {LOCKED}, {TIMED_COLS}, {MOVING_COLS} \
         FROM versions v LEFT JOIN moving m ON m.key = v.key AND m.seq = v.seq \
         WHERE v.key = ?2 AND v.version_id = ?3 AND v.is_latest = 1 AND v.is_delete_marker = 0"
    ))?;
    let mut rows = st.query(params![now_ms(), key, version])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let of = timed_from(r, 1)?;
    Ok(Some(Kept {
        own: of.own,
        usual: keeping.term_of(of.kind.as_deref(), None),
        term: keeping.term_of(of.kind.as_deref(), of.own),
        due_ms: keeping.due_ms(&of),
        starts_ms: Keeping::starts_after(now_ms()),
        then: keeping.then.clone(),
        locked: r.get(0)?,
        problem: moving_from(r, 5)?.problem,
    }))
}

// ------------------------------------------------------------- the writer's

fn json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|e| Error::Internal(e.to_string()))
}

/// Notes what came of a file, unless it was replaced or deleted meanwhile.
pub(super) fn write_moving(
    tx: &Transaction<'_>,
    key: &str,
    seq: i64,
    moving: &Moving,
    now: i64,
) -> Result<()> {
    let copy = moving.copy.as_ref();
    tx.prepare_cached(
        "INSERT INTO moving \
         (key, seq, time_ms, bucket, copy_key, copy_version, told, seen, problem) \
         SELECT key, seq, ?3, ?4, ?5, ?6, ?7, ?8, ?9 FROM versions \
         WHERE key = ?1 AND seq = ?2 AND is_latest = 1 \
         ON CONFLICT (key, seq) DO UPDATE SET time_ms = excluded.time_ms, \
         bucket = excluded.bucket, copy_key = excluded.copy_key, \
         copy_version = excluded.copy_version, told = excluded.told, seen = excluded.seen, \
         problem = excluded.problem",
    )?
    .execute(params![
        key,
        seq,
        now,
        copy.map(|c| &c.bucket),
        copy.map(|c| &c.key),
        copy.map(|c| &c.version_id),
        copy.and_then(|c| c.told.as_ref()),
        copy.map(|c| &c.seen),
        moving.problem.as_ref().map(json).transpose()?,
    ])?;
    Ok(())
}

/// The file is described differently now than its copy.
pub(super) fn described_anew(tx: &Transaction<'_>, key: &str, seq: i64) -> Result<()> {
    tx.prepare_cached("UPDATE moving SET told = NULL WHERE key = ?1 AND seq = ?2")?
        .execute(params![key, seq])?;
    Ok(())
}

pub(super) fn forget_moving(tx: &Transaction<'_>, key: &str, seq: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM moving WHERE key = ?1 AND seq = ?2")?
        .execute(params![key, seq])?;
    Ok(())
}

pub(super) fn write_progress(tx: &Transaction<'_>, progress: &Progress) -> Result<()> {
    tx.execute(
        "INSERT INTO keeping_run (id, report) VALUES (1, ?1) \
         ON CONFLICT (id) DO UPDATE SET report = excluded.report",
        [json(progress)?],
    )?;
    Ok(())
}

/// So many more files went by this setting.
pub(super) fn note_gone(tx: &Transaction<'_>, keeping: &Keeping, files: u64) -> Result<()> {
    let mut all = progress(tx, keeping)?.unwrap_or(Progress {
        since_ms: keeping.since_ms,
        ..Default::default()
    });
    all.gone += files;
    write_progress(tx, &all)
}

/// How the files went by this setting.
pub(crate) fn progress(c: &Connection, keeping: &Keeping) -> Result<Option<Progress>> {
    let report: Option<String> = c
        .query_row("SELECT report FROM keeping_run WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    let report = report.and_then(|r| serde_json::from_str::<Progress>(&r).ok());
    Ok(report.filter(|p| p.since_ms == keeping.since_ms))
}

// ------------------------------------------------------------- the engine's

impl Engine {
    /// Takes away files whose time is over at `at` (see `MetaDb::leave`),
    /// each with its access-log record.
    pub(crate) async fn leave(
        &self,
        h: &Arc<BucketHandle>,
        keeping: &Keeping,
        files: Vec<Leaving>,
        at: i64,
    ) -> Result<Option<Vec<Left>>> {
        let keys: Vec<String> = files.iter().map(|f| f.key.clone()).collect();
        let bucket = h.record.name.clone();
        let Some(left) = h.db.leave(bucket, keeping.clone(), files, at).await? else {
            return Ok(None);
        };
        let operation = match keeping.then {
            Then::Remove => "LifecycleExpiration",
            Then::Archive(_) => "LifecycleTransition",
        };
        for (key, left) in keys.iter().zip(&left) {
            if let Left::Gone { data, bytes } = left {
                if let Some(data) = data {
                    self.remove_data(h, data);
                }
                self.lifecycle_record(h, operation, key, *bytes);
            }
        }
        self.deliver_audit_logged(h).await;
        Ok(Some(left))
    }

    /// What the bucket holds, grouped by what decides how long it stays.
    pub async fn files_alike(&self, bucket: &str) -> Result<Vec<Alike>> {
        let h = self.bucket(bucket).await?;
        h.db.read(|c| alike(c, now_ms())).await
    }

    /// `None`: no file was looked for since it was set.
    pub async fn keeping_progress(&self, bucket: &str) -> Result<Option<Progress>> {
        let h = self.bucket(bucket).await?;
        let Some(keeping) = h.db.config().await?.keeping else {
            return Ok(None);
        };
        h.db.read(move |c| progress(c, &keeping)).await
    }

    /// How long a current file stays; `None` when it is not one, or the
    /// bucket leaves it to its lifecycle rules.
    pub async fn kept(&self, bucket: &str, key: &str, version_id: &str) -> Result<Option<Kept>> {
        let h = self.bucket(bucket).await?;
        let Some(keeping) = h.db.config().await?.keeping else {
            return Ok(None);
        };
        let (key, version) = (key.to_string(), version_id.to_string());
        let read = move |c: &Connection| kept(c, &keeping, &key, &version);
        let mut kept = h.db.read(read).await?;
        if let Some(due) = kept.as_mut().and_then(|k| k.due_ms.as_mut()) {
            *due = (*due).max(self.rests_until_ms().await?);
        }
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = DAY_MS;

    fn term(days: u32) -> Term {
        Term::try_from(days).unwrap()
    }

    fn keeping() -> Keeping {
        Keeping {
            term: term(30),
            kinds: vec![(Kind::Dicom, Term::FOREVER), (Kind::Png, term(90))],
            then: Then::Remove,
            since_ms: 0,
            by: "a".into(),
        }
    }

    fn file(kind: Option<&str>, own: Option<Term>, written_ms: i64) -> Timed {
        Timed {
            kind: kind.map(str::to_string),
            own,
            touched_ms: None,
            written_ms,
        }
    }

    #[test]
    fn a_file_goes_by_its_own_time_then_its_kinds_then_the_buckets() {
        let k = keeping();
        let due = |kind, own| k.due_ms(&file(kind, own, 100 * DAY));
        let other = Some("unrecognised");
        assert_eq!(due(other, None), Some(130 * DAY));
        assert_eq!(due(Some("vcf"), None), Some(130 * DAY));
        assert_eq!(due(Some("png"), None), Some(190 * DAY));
        assert_eq!(due(Some("dicom"), None), None);
        assert_eq!(due(Some("dicom"), Some(term(60))), Some(160 * DAY));
        assert_eq!(due(other, Some(Term::FOREVER)), None);
    }

    /// Files from before an update are looked at in the background: until
    /// then one of them may be of the kind that stays longest.
    #[test]
    fn a_file_nobody_looked_at_has_the_longest_time() {
        let mut k = keeping();
        assert_eq!(k.term_of(None, None), Term::FOREVER);
        assert_eq!(k.term_of(None, Some(term(30))), term(30));
        k.kinds = vec![(Kind::Png, term(90)), (Kind::Vcf, term(30))];
        k.term = term(60);
        assert_eq!(k.term_of(None, None), term(90));
        k.kinds.clear();
        assert_eq!(k.term_of(None, None), term(60));
    }

    #[test]
    fn nothing_goes_within_a_day_of_a_setting() {
        let mut k = keeping();
        k.since_ms = 400 * DAY + 90 * 60_000;
        assert_eq!(k.starts_ms(), 401 * DAY + 2 * HOUR_MS);
        let mut old = file(Some("vcf"), None, 0);
        assert_eq!(k.due_ms(&old), Some(k.starts_ms()));
        // The same holds for the time of one file.
        old.own = Some(term(30));
        old.touched_ms = Some(500 * DAY);
        assert_eq!(k.due_ms(&old), Some(501 * DAY + HOUR_MS));
        // Set at the full hour it still waits for more than a day.
        k.since_ms = 400 * DAY;
        assert_eq!(k.starts_ms(), 401 * DAY + HOUR_MS);
    }

    #[test]
    fn a_time_is_one_of_the_four() {
        for good in ["30", "60", "90", "forever"] {
            assert_eq!(Term::parse(good).unwrap().to_string(), good);
        }
        for bad in ["0", "31", "-30", "", "always"] {
            assert_eq!(Term::parse(bad), None, "{bad}");
        }
        assert!(serde_json::from_str::<Term>("45").is_err());
    }
}
