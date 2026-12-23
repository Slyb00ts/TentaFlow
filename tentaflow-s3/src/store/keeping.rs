//! How long the current files of a bucket stay in it, and where they go then:
//! away, or to the archive, which is another bucket of the instance on any of
//! its nodes ([`crate::carry`] takes them there).
//!
//! A file's time is its own (`x-amz-meta-keep-days`, given by the sender or
//! by a person at the console), else that of its kind, else the bucket's. So
//! every file has one, and a new time of the bucket holds for the files that
//! are there already. Because of them nothing happens sooner than a day after
//! the setting was saved.
//!
//! A bucket nobody set this in goes by its lifecycle rules alone. In any
//! other the time of a file decides, and no rule takes a current file away.
//! A lock always wins over both.

use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};

use super::fields::{Field, Holds};
use super::kind::Kind;
use super::lock::DAY_MS;
use super::volume::now_ms;
use super::Engine;
use crate::error::{Error, Result};
use crate::platform::Principal;

/// `x-amz-meta-` name of a file's own time: `30`, `60`, `90` or `forever`.
pub const KEEP_DAYS: &str = "keep-days";
/// The times to choose from, in days, besides "forever".
pub const TERMS: [u32; 3] = [30, 60, 90];
const FOREVER: &str = "forever";

const HOUR_MS: i64 = 3_600_000;

/// How long: one of [`TERMS`] or, as 0, forever.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(into = "u32", try_from = "u32")]
pub struct Term(u32);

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

    pub fn term_of(&self, kind: Option<&str>, own: Option<Term>) -> Term {
        let of_kind = || {
            let mut kinds = self.kinds.iter();
            kinds
                .find(|(k, _)| Some(k.as_str()) == kind)
                .map(|(_, t)| *t)
        };
        own.or_else(of_kind).unwrap_or(self.term)
    }

    /// The full hour at which the first file may go.
    pub fn starts_ms(&self) -> i64 {
        Self::starts_after(self.since_ms)
    }

    /// [`Self::starts_ms`] of a setting saved then: a day later at the soonest.
    pub fn starts_after(since_ms: i64) -> i64 {
        (since_ms.saturating_add(DAY_MS)).div_euclid(HOUR_MS) * HOUR_MS + HOUR_MS
    }

    /// When a file written then goes; `None` = never.
    pub fn due_ms(&self, kind: Option<&str>, own: Option<Term>, written_ms: i64) -> Option<i64> {
        let days = self.term_of(kind, own).days()?;
        let due = written_ms.saturating_add(i64::from(days) * DAY_MS);
        Some(due.max(self.starts_ms()))
    }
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
const LOCKED: &str =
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

/// Why a file, or every file of a bucket, is not in the archive yet.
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
}

impl Why {
    pub fn stops_all(self) -> bool {
        use Why::*;
        matches!(
            self,
            ArchiveSilent | ArchiveGone | ArchiveDenied | ArchiveFull | ArchiveUnversioned | Nobody
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub why: Why,
    /// The code the archive refused the file with.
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

const MOVING_COLS: &str = "m.bucket, m.copy_key, m.copy_version, m.told, m.problem";

/// Columns [`MOVING_COLS`] from `at` on.
fn moving_from(r: &Row<'_>, at: usize) -> rusqlite::Result<Moving> {
    let problem: Option<String> = r.get(at + 4)?;
    Ok(Moving {
        copy: match (r.get(at)?, r.get(at + 1)?, r.get(at + 2)?) {
            (Some(bucket), Some(key), Some(version_id)) => Some(Copy {
                bucket,
                key,
                version_id,
                told: r.get(at + 3)?,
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
        "SELECT v.key, v.seq, v.kind, v.keep_days, v.last_modified_ms, {LOCKED}, \
         v.sse_mode IS 'sse-c', {MOVING_COLS} \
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
        let kind: Option<String> = r.get(2)?;
        let due = keeping.due_ms(kind.as_deref(), term_from(r.get(3)?), r.get(4)?);
        if due.is_some_and(|d| d <= now) {
            page.files.push(Due {
                key,
                seq: r.get(1)?,
                locked: r.get(5)?,
                sealed: r.get(6)?,
                moving: moving_from(r, 7)?,
            });
        }
    }
    if seen < PAGE {
        page.next = None;
    }
    Ok(page)
}

/// How the files of a bucket went to its archive, the last time it was tried.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub ran_ms: i64,
    pub archive: String,
    /// What keeps every file from going.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// Files whose time is over: with a copy in the archive, and those that
    /// go there next.
    pub copied: u64,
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
    /// [`Keeping::starts_ms`].
    pub starts_ms: i64,
    pub then: Then,
    pub locked: bool,
    pub moving: Moving,
}

impl Kept {
    /// A proven copy is in the archive.
    pub fn copied(&self) -> bool {
        matches!(&self.then, Then::Archive(archive) if self.moving.is_in(archive))
    }
}

fn kept(c: &Connection, keeping: &Keeping, key: &str, version: &str) -> Result<Option<Kept>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT v.kind, v.keep_days, v.last_modified_ms, {LOCKED}, {MOVING_COLS} \
         FROM versions v LEFT JOIN moving m ON m.key = v.key AND m.seq = v.seq \
         WHERE v.key = ?2 AND v.version_id = ?3 AND v.is_latest = 1 AND v.is_delete_marker = 0"
    ))?;
    let mut rows = st.query(params![now_ms(), key, version])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let kind: Option<String> = r.get(0)?;
    let own = term_from(r.get(1)?);
    Ok(Some(Kept {
        own,
        usual: keeping.term_of(kind.as_deref(), None),
        term: keeping.term_of(kind.as_deref(), own),
        due_ms: keeping.due_ms(kind.as_deref(), own, r.get(2)?),
        starts_ms: keeping.starts_ms(),
        then: keeping.then.clone(),
        locked: r.get(3)?,
        moving: moving_from(r, 4)?,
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
        "INSERT INTO moving (key, seq, time_ms, bucket, copy_key, copy_version, told, problem) \
         SELECT key, seq, ?3, ?4, ?5, ?6, ?7, ?8 FROM versions \
         WHERE key = ?1 AND seq = ?2 AND is_latest = 1 \
         ON CONFLICT (key, seq) DO UPDATE SET time_ms = excluded.time_ms, \
         bucket = excluded.bucket, copy_key = excluded.copy_key, \
         copy_version = excluded.copy_version, told = excluded.told, problem = excluded.problem",
    )?
    .execute(params![
        key,
        seq,
        now,
        copy.map(|c| &c.bucket),
        copy.map(|c| &c.key),
        copy.map(|c| &c.version_id),
        copy.and_then(|c| c.told.as_ref()),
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

fn progress(c: &Connection) -> Result<Option<Progress>> {
    let report: Option<String> = c
        .query_row("SELECT report FROM keeping_run WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(report.and_then(|r| serde_json::from_str(&r).ok()))
}

// ------------------------------------------------------------- the engine's

impl Engine {
    /// What the bucket holds, grouped by what decides how long it stays.
    pub async fn files_alike(&self, bucket: &str) -> Result<Vec<Alike>> {
        let h = self.bucket(bucket).await?;
        h.db.read(|c| alike(c, now_ms())).await
    }

    /// `None`: nothing was taken to an archive yet, or not since it was set.
    pub async fn keeping_progress(&self, bucket: &str) -> Result<Option<Progress>> {
        let h = self.bucket(bucket).await?;
        let Some(keeping) = h.db.config().await?.keeping else {
            return Ok(None);
        };
        let Then::Archive(archive) = keeping.then else {
            return Ok(None);
        };
        let last = h.db.read(progress).await?;
        Ok(last.filter(|p| p.archive == archive && p.ran_ms >= keeping.since_ms))
    }

    /// How long a current file stays; `None` when it is not one, or the
    /// bucket leaves it to its lifecycle rules.
    pub async fn kept(&self, bucket: &str, key: &str, version_id: &str) -> Result<Option<Kept>> {
        let h = self.bucket(bucket).await?;
        let Some(keeping) = h.db.config().await?.keeping else {
            return Ok(None);
        };
        let (key, version) = (key.to_string(), version_id.to_string());
        h.db.read(move |c| kept(c, &keeping, &key, &version)).await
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

    #[test]
    fn a_file_goes_by_its_own_time_then_its_kinds_then_the_buckets() {
        let k = keeping();
        let long_ago = 100 * DAY;
        let due = |kind, own| k.due_ms(kind, own, long_ago);
        assert_eq!(due(None, None), Some(130 * DAY));
        assert_eq!(due(Some("vcf"), None), Some(130 * DAY));
        assert_eq!(due(Some("png"), None), Some(190 * DAY));
        assert_eq!(due(Some("dicom"), None), None);
        assert_eq!(due(Some("dicom"), Some(term(60))), Some(160 * DAY));
        assert_eq!(due(None, Some(Term::FOREVER)), None);
    }

    #[test]
    fn nothing_goes_within_a_day_of_the_setting() {
        let mut k = keeping();
        k.since_ms = 400 * DAY + 90 * 60_000;
        assert_eq!(k.starts_ms(), 401 * DAY + 2 * HOUR_MS);
        assert_eq!(k.due_ms(None, None, 0), Some(k.starts_ms()));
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
