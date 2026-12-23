//! How full the store was, day by day, and when its room ends if it goes on
//! like that.
//!
//! Every full hour what the disk and each bucket hold is written down; of a
//! day its last hour stays. The days are in one small database of the volume,
//! so they go with it. A store that cannot write them serves its files all
//! the same.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::{params, Connection};

use super::clock::full_hour;
use super::engine::Engine;
use super::keeping::LOCKED;
use super::lock::DAY_MS;
use super::volume::{blocking, now_ms, space};
use crate::error::{Error, Result};

/// The disk among the rows; the others go by the id of their bucket.
const DISK: &str = "";
/// So many days have to be known before anything is said of those to come.
const LEARNS: i64 = 14;
/// It goes on like in these last days, not like years ago.
const LOOKS_BACK: i64 = 90;
/// Days are compared at least this far apart: a laboratory sends less at
/// weekends.
const WEEK: i64 = 7;
/// No day further away than this is named: nobody knows it.
const LOOKS_AHEAD: f64 = 730.0;
/// Files not written for so long are worth a look when room is short.
const OLD_MS: i64 = 365 * DAY_MS;

/// What was held at the end of a day (UTC), the days counted from 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Day {
    pub day: i64,
    pub bytes: u64,
}

pub fn day_of(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

// -------------------------------------------------------------- the days known

fn open(path: &Path) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS held (
           what  TEXT NOT NULL,
           day   INTEGER NOT NULL,
           bytes INTEGER NOT NULL,
           PRIMARY KEY (what, day)
         ) WITHOUT ROWID",
    )?;
    Ok(c)
}

fn write(path: &Path, day: i64, held: &[(String, u64)]) -> Result<()> {
    let mut c = open(path)?;
    let tx = c.transaction()?;
    for (what, bytes) in held {
        tx.prepare_cached("INSERT OR REPLACE INTO held (what, day, bytes) VALUES (?1, ?2, ?3)")?
            .execute(params![what, day, *bytes as i64])?;
    }
    tx.commit()?;
    Ok(())
}

/// The days up to `today`: later ones are from when the clock was wrong.
fn read(path: &Path, what: &str, today: i64) -> Result<Vec<Day>> {
    let c = open(path)?;
    let mut st =
        c.prepare("SELECT day, bytes FROM held WHERE what = ?1 AND day <= ?2 ORDER BY day")?;
    let days = st.query_map(params![what, today], |r| {
        Ok(Day {
            day: r.get(0)?,
            bytes: r.get::<_, i64>(1)? as u64,
        })
    })?;
    Ok(days.collect::<rusqlite::Result<_>>()?)
}

/// The days of several things as those of one. What was not looked at on some
/// day, as its node was off, held what it did before.
pub fn together(parts: Vec<Vec<Day>>) -> Vec<Day> {
    let days: BTreeSet<i64> = parts.iter().flatten().map(|d| d.day).collect();
    let mut parts: Vec<_> = parts
        .into_iter()
        .map(|p| (p.into_iter().peekable(), 0))
        .collect();
    let on = |day| {
        let held = parts.iter_mut().map(|(rest, held)| {
            while let Some(d) = rest.next_if(|d| d.day <= day) {
                *held = d.bytes;
            }
            *held
        });
        Day {
            day,
            bytes: held.sum(),
        }
    };
    days.into_iter().map(on).collect()
}

// ------------------------------------------------------------ the days to come

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outlook {
    /// Too few days are known. There will be enough on this one.
    Early { from: i64 },
    /// It shrinks, or grows by leaps: any day named would be a guess.
    Unsteady,
    /// Nothing sets a limit.
    Open,
    /// There is no room left.
    Full,
    /// The room is enough for longer than anybody can tell.
    Far,
    /// It ends around `likely`, between `first` and `last`.
    Ends { first: i64, likely: i64, last: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Forecast {
    pub outlook: Outlook,
    /// So many bytes come in a week, when they come steadily.
    pub weekly: Option<u64>,
}

/// What comes after `days` when at most `room` bytes can be held.
pub fn forecast(days: &[Day], room: Option<u64>, today: i64) -> Forecast {
    let only = |outlook| Forecast {
        outlook,
        weekly: None,
    };
    let held = days.last().map_or(0, |d| d.bytes);
    if room.is_some_and(|room| held >= room) {
        return only(Outlook::Full);
    }
    let since = days.last().map_or(today, |d| d.day) - LOOKS_BACK;
    let lately = &days[days.partition_point(|d| d.day < since)..];
    let from = lately.first().map_or(today, |d| d.day) + LEARNS;
    // The days known may have ended long ago, or have gaps between them.
    let Some((slow, usual, fast)) = pace(lately).filter(|_| from <= today) else {
        return only(Outlook::Early {
            from: from.max(today + 1),
        });
    };
    let left = room.map(|room| (room - held) as f64);
    let quiet = |left: f64| slow.abs().max(fast.abs()) * LOOKS_AHEAD <= left;
    // It may double its pace and still be foreseen, but not grow by leaps.
    let steady = slow > 0.0 && fast <= 4.0 * slow;
    let still = slow == 0.0 && fast == 0.0;
    let outlook = match left {
        Some(left) if quiet(left) => Outlook::Far,
        _ if !steady && !still => Outlook::Unsteady,
        None => Outlook::Open,
        Some(left) if left / usual > LOOKS_AHEAD => Outlook::Far,
        Some(left) => {
            let at = |pace: f64| today + (left / pace).ceil() as i64;
            Outlook::Ends {
                first: at(fast),
                likely: at(usual),
                last: at(slow),
            }
        }
    };
    Forecast {
        outlook,
        weekly: steady.then_some((usual * WEEK as f64) as u64),
    }
}

/// Bytes a day as they came: slowly, usually and fast. Every day is
/// compared with every other a week or more from it, and of all these paces a
/// tenth is left out at each end, so one odd day does not decide.
fn pace(days: &[Day]) -> Option<(f64, f64, f64)> {
    let mut paces: Vec<f64> = Vec::new();
    for (i, a) in days.iter().enumerate() {
        let later = days[i..].iter().filter(|b| b.day - a.day >= WEEK);
        paces.extend(later.map(|b| (b.bytes as f64 - a.bytes as f64) / (b.day - a.day) as f64));
    }
    paces.sort_by(f64::total_cmp);
    let at = |tenths: usize| paces.get(paces.len().saturating_sub(1) * tenths / 10);
    Some((*at(1)?, *at(5)?, *at(9)?))
}

// ----------------------------------------------------------- what takes the room

/// What of a bucket could go when room is short, in bytes. Files kept from
/// deletion are not counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spare {
    /// Earlier versions of files, and files that were deleted.
    pub versions: u64,
    /// Files nobody has written for a year.
    pub old: u64,
    /// Uploads begun more than a day ago and never finished.
    pub uploads: u64,
}

fn spare(c: &Connection, now: i64) -> Result<Spare> {
    let sum = |sql: &str, args: &[&dyn rusqlite::ToSql]| -> Result<u64> {
        let sum: Option<i64> = c.query_row(sql, args, |r| r.get(0))?;
        Ok(sum.unwrap_or(0) as u64)
    };
    Ok(Spare {
        versions: sum(
            &format!(
                "SELECT SUM(v.size) FROM versions v WHERE v.noncurrent_since_ms IS NOT NULL \
                 AND v.is_delete_marker = 0 AND NOT {LOCKED}"
            ),
            &[&now],
        )?,
        old: sum(
            &format!(
                "SELECT SUM(v.size) FROM current c \
                 JOIN versions v ON v.key = c.key AND v.seq = c.seq \
                 WHERE c.last_modified_ms < ?2 AND NOT {LOCKED}"
            ),
            &[&now, &(now - OLD_MS)],
        )?,
        uploads: sum(
            "SELECT SUM(p.size) FROM uploads u JOIN parts p ON p.upload_id = u.upload_id \
             WHERE u.initiated_ms < ?1",
            &[&(now - DAY_MS)],
        )?,
    })
}

impl Engine {
    /// Writes down what is held, at once and then every full hour, until the
    /// engine closes. The host spawns it and aborts it on shutdown.
    pub async fn run_occupancy(self: Arc<Self>) {
        loop {
            match self.note_held(now_ms()).await {
                Ok(()) => {}
                Err(Error::Stopped) => return,
                Err(e) => tracing::warn!("s3: what the store holds was not written down: {e}"),
            }
            full_hour().await;
        }
    }

    pub(crate) async fn note_held(&self, now: i64) -> Result<()> {
        let disk = space(self.volume().root())?;
        let mut held = vec![(DISK.to_string(), disk.total - disk.free)];
        for b in self.list_buckets().await? {
            let stats = match self.bucket(&b.name).await {
                Ok(h) => h.db.stats().await,
                Err(e) => Err(e),
            };
            match stats {
                Ok(s) => held.push((b.bucket_id, s.version_bytes + s.mpu_bytes)),
                Err(Error::Stopped) => return Err(Error::Stopped),
                // The others are written down all the same.
                Err(e) => tracing::warn!(bucket = %b.name, "s3: what it holds is not known: {e}"),
            }
        }
        // A stopped engine gives the volume away.
        let work = self.work()?;
        let path = self.volume().occupancy_path();
        blocking(move || {
            let _work = work;
            write(&path, day_of(now), &held)
        })
        .await
    }

    /// What the disk of this node held.
    pub async fn disk_held(&self) -> Result<Vec<Day>> {
        self.held(DISK.to_string()).await
    }

    /// What the bucket with this id held, everything that counts toward its
    /// quota.
    pub async fn bucket_held(&self, bucket_id: &str) -> Result<Vec<Day>> {
        self.held(bucket_id.to_string()).await
    }

    async fn held(&self, what: String) -> Result<Vec<Day>> {
        let work = self.work()?;
        let path = self.volume().occupancy_path();
        blocking(move || {
            let _work = work;
            read(&path, &what, day_of(now_ms()))
        })
        .await
    }

    /// What of a bucket could go when room is short.
    pub async fn spare(&self, bucket: &str) -> Result<Spare> {
        let h = self.bucket(bucket).await?;
        h.db.read(|c| spare(c, now_ms())).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn days(n: i64, bytes: impl Fn(i64) -> u64) -> Vec<Day> {
        let day = |day| Day {
            day,
            bytes: bytes(day),
        };
        (0..n).map(day).collect()
    }

    fn outlook(days: &[Day], room: u64) -> Outlook {
        forecast(days, Some(room), days.last().unwrap().day).outlook
    }

    #[test]
    fn nothing_is_foretold_before_two_weeks_are_known() {
        let early = |days: &[Day], today| forecast(days, Some(1000), today).outlook;
        assert_eq!(early(&[], 100), Outlook::Early { from: 114 });
        assert_eq!(
            early(&days(14, |d| d as u64), 13),
            Outlook::Early { from: 14 }
        );
        // It was off for two weeks after a single day.
        let gap = [Day { day: 0, bytes: 1 }];
        assert_eq!(early(&gap, 20), Outlook::Early { from: 21 });
        assert!(matches!(
            early(&days(15, |d| 10 * d as u64), 14),
            Outlook::Ends { .. }
        ));
    }

    #[test]
    fn the_room_ends_when_what_comes_every_week_fills_it() {
        let even = days(61, |d| (100 + 10 * d as u64) * GIB);
        let ends = |at| Outlook::Ends {
            first: at,
            likely: at,
            last: at,
        };
        assert_eq!(outlook(&even, 1000 * GIB), ends(90));
        let told = forecast(&even, None, 60);
        assert_eq!((told.outlook, told.weekly), (Outlook::Open, Some(70 * GIB)));
        let still = forecast(&days(20, |_| GIB), None, 19);
        assert_eq!((still.outlook, still.weekly), (Outlook::Open, None));
        assert_eq!(outlook(&even, 700 * GIB), Outlook::Full);
        assert_eq!(outlook(&even, 9000 * GIB), Outlook::Far);

        // Nothing comes at weekends, and once a large set came at once.
        let life = days(90, |d| {
            let worked = (d / 7 * 5 + (d % 7).min(5)) as u64;
            (100 + 10 * worked + if d > 30 { 60 } else { 0 }) * GIB
        });
        let Outlook::Ends {
            first,
            likely,
            last,
        } = outlook(&life, 1500 * GIB)
        else {
            panic!("{:?}", outlook(&life, 1500 * GIB));
        };
        // 700 GiB are left, about 50 come in a week.
        assert!((160..=190).contains(&likely), "{likely}");
        assert!(
            first < likely && likely < last && last < 260,
            "{first} {last}"
        );
    }

    #[test]
    fn what_shrinks_or_leaps_is_not_foretold() {
        let room = 2000 * GIB;
        let falls = days(60, |d| (1000 - 10 * d as u64) * GIB);
        assert_eq!(outlook(&falls, room), Outlook::Unsteady);
        assert_eq!(forecast(&falls, None, 59).weekly, None);
        let cleaned = days(60, |d| (500 + 20 * (d as u64 % 20)) * GIB);
        assert_eq!(outlook(&cleaned, room), Outlook::Unsteady);
        let leaps = days(60, |d| (500 + d as u64 / 25 * 400) * GIB);
        assert_eq!(outlook(&leaps, room), Outlook::Unsteady);
        // The logs of the system come and go on a disk that is almost empty.
        let still = days(60, |d| 100 * GIB + (d as u64 % 3) * (GIB / 100));
        assert_eq!(outlook(&still, room), Outlook::Far);
        // What was long ago does not count any more.
        let settled = days(200, |d| {
            (if d < 100 {
                d as u64 % 2 * 500
            } else {
                5 * d as u64
            }) * GIB
        });
        assert!(matches!(outlook(&settled, room), Outlook::Ends { .. }));
    }

    #[test]
    fn buckets_of_a_node_that_was_off_are_not_taken_for_empty() {
        let day = |day, bytes| Day { day, bytes };
        let here = vec![day(1, 10), day(2, 20), day(3, 30)];
        let there = vec![day(1, 5), day(3, 7)];
        let new = vec![day(3, 1)];
        assert_eq!(
            together(vec![here, there, new]),
            [day(1, 15), day(2, 25), day(3, 38)]
        );
        assert!(together(vec![]).is_empty());
    }

    /// What is written down every hour is what counts toward the quota of a
    /// bucket, and what could go is no file somebody may not delete.
    #[tokio::test]
    async fn a_day_keeps_its_last_hour_and_what_could_go_is_counted() {
        use crate::store::lock::Versioning;
        use crate::store::tests::{body, open, owner, put, raw_db};
        let dir = tempfile::tempdir().unwrap();
        let e = open(dir.path(), 5);
        let bucket = e.create_bucket("b", &owner(), true).await;
        let id = bucket.map(|b| b.bucket_id).unwrap();
        e.put_bucket_versioning("b", Versioning::Enabled, None)
            .await
            .unwrap();
        for (key, data) in [
            ("a", "one"),
            ("a", "three"),
            ("old", "old one"),
            ("held", "x"),
        ] {
            e.put_object("b", key, body(data.as_bytes()), put(data.as_bytes()))
                .await
                .unwrap();
        }
        let now = now_ms();
        let yesterday = now - DAY_MS;
        for at in [yesterday, now + DAY_MS] {
            e.note_held(at).await.unwrap();
        }
        let begun = e.create_multipart(
            "b",
            "large",
            Default::default(),
            None,
            None,
            Default::default(),
            Vec::new(),
        );
        let upload = begun.await.unwrap();
        let part = body(b"part");
        e.upload_part(
            "b",
            "large",
            &upload,
            1,
            part,
            Some(4),
            None,
            Default::default(),
        )
        .await
        .unwrap();
        e.note_held(yesterday).await.unwrap();
        // The hour from when the clock was a day ahead is left out.
        let whole = 3 + 5 + 7 + 1 + 4;
        let day = Day {
            day: day_of(yesterday),
            bytes: whole,
        };
        assert_eq!(e.bucket_held(&id).await.unwrap(), [day]);
        assert!(e.disk_held().await.unwrap()[0].bytes > whole);

        let mut could_go = Spare {
            versions: 3,
            ..Default::default()
        };
        assert_eq!(e.spare("b").await.unwrap(), could_go);
        e.put_object_legal_hold("b", "held", None, true, None)
            .await
            .unwrap();
        let aged = "UPDATE current SET last_modified_ms = 0 WHERE key <> 'a'; \
                    UPDATE uploads SET initiated_ms = 0";
        raw_db(&e, &id).execute_batch(aged).unwrap();
        (could_go.old, could_go.uploads) = (7, 4);
        assert_eq!(e.spare("b").await.unwrap(), could_go);
    }
}
