// =============================================================================
// File: runs.rs - a query of a person, from its first to its last row.
//
//       Trino asks about rights when a query starts and never again, and a
//       query may run for half an hour. So TentaFlow asks itself while it
//       runs, also when no row comes, and stops the query of somebody who
//       lost a right, whose account was switched off or who signed out.
//       Limits of time and rows are kept here too: a person could raise the
//       ones of Trino in the query itself.
// =============================================================================

use std::future::Future;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::trino::{Asker, Column, Failure, Part, Trino};

/// How often a running query is weighed again.
pub const WEIGHED_EVERY: Duration = Duration::from_millis(500);

pub struct Limits {
    pub rows: u64,
    pub time: Duration,
}

/// What comes of a query, in order.
#[derive(Debug)]
pub enum Piece {
    /// Once, before the first row.
    Columns(Vec<Column>),
    Rows(Vec<Vec<Value>>),
}

#[derive(Debug)]
pub enum End {
    /// Everything was read.
    Whole,
    /// There are more rows than the limit.
    Rows,
    /// It took longer than the limit.
    Time,
    /// The person may not do it any more.
    Rights,
    /// Nobody reads the answer: the person stopped it or closed the page.
    Left,
    /// Trino refused it or could not do it.
    Failed(Failure),
    /// Trino did not answer.
    Broken(anyhow::Error),
}

#[derive(Debug)]
pub struct Told {
    /// The number of the query in Trino, once it had one.
    pub query: Option<String>,
    pub rows: u64,
    pub end: End,
}

/// Runs `sql` as `who` and sends its answer to `to`. `may` says whether the
/// person still may; it is asked twice a second and must be quick.
pub async fn run(
    trino: &Trino,
    who: &Asker,
    sql: &str,
    limits: &Limits,
    may: impl Fn() -> bool,
    to: &mpsc::Sender<Piece>,
) -> Told {
    let mut told = Told {
        query: None,
        rows: 0,
        end: End::Whole,
    };
    if !may() {
        told.end = End::Rights;
        return told;
    }
    // Trino answers at once, before it does anything. Not cut short: without
    // the answer nobody could stop the query.
    let mut part = match trino.begin(who, sql).await {
        Ok(part) => part,
        Err(e) => {
            told.end = End::Broken(e);
            return told;
        }
    };
    told.query = Some(part.id.clone());
    let guard = Guard {
        until: Instant::now() + limits.time,
        may,
        to,
    };
    let mut named = false;
    loop {
        let next = match part.next() {
            Ok(next) => next,
            Err(e) => {
                told.end = End::Broken(e);
                return told;
            }
        };
        let end = match guard
            .pass(&mut part, &mut named, limits.rows, &mut told)
            .await
        {
            Some(end) => end,
            None => match &next {
                None => return told,
                Some(path) => match guard.hold(trino.go_on(who, path)).await {
                    Ok(Ok(following)) => {
                        part = following;
                        continue;
                    }
                    Ok(Err(e)) => End::Broken(e),
                    Err(end) => end,
                },
            },
        };
        told.end = end;
        if let Some(path) = next {
            if let Err(e) = trino.stop(who, &path).await {
                // It ends by itself soon: nobody asks for its next part.
                tracing::warn!("tables: a query was not stopped: {e:#}");
            }
        }
        return told;
    }
}

struct Guard<'a, M> {
    until: Instant,
    may: M,
    to: &'a mpsc::Sender<Piece>,
}

impl<M: Fn() -> bool> Guard<'_, M> {
    /// Sends what is in `part`. `Some`: the query ends with it.
    async fn pass(
        &self,
        part: &mut Part,
        named: &mut bool,
        most: u64,
        told: &mut Told,
    ) -> Option<End> {
        if let Some(e) = part.error.take() {
            return Some(End::Failed(e));
        }
        if !*named && !part.columns.is_empty() {
            *named = true;
            let columns = std::mem::take(&mut part.columns);
            if let Err(end) = self.send(Piece::Columns(columns)).await {
                return Some(end);
            }
        }
        let mut rows = std::mem::take(&mut part.data);
        if rows.is_empty() {
            return None;
        }
        let left = usize::try_from(most - told.rows).unwrap_or(usize::MAX);
        let more = rows.len() > left;
        rows.truncate(left);
        told.rows += rows.len() as u64;
        if let Err(end) = self.send(Piece::Rows(rows)).await {
            return Some(end);
        }
        more.then_some(End::Rows)
    }

    async fn send(&self, piece: Piece) -> Result<(), End> {
        match self.hold(self.to.send(piece)).await? {
            Ok(()) => Ok(()),
            Err(_) => Err(End::Left),
        }
    }

    /// `work`, as long as the query may go on. Weighed before it as well: the
    /// parts of a quick answer come faster than the pauses.
    async fn hold<T>(&self, work: impl Future<Output = T>) -> Result<T, End> {
        let mut work = std::pin::pin!(work);
        loop {
            if !(self.may)() {
                return Err(End::Rights);
            }
            if Instant::now() >= self.until {
                return Err(End::Time);
            }
            tokio::select! {
                done = &mut work => return Ok(done),
                () = self.to.closed() => return Err(End::Left),
                () = tokio::time::sleep(WEIGHED_EVERY) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::fake::Fake;

    fn asker() -> Asker {
        Asker {
            user: "ewa".into(),
            run: "r".into(),
            trace: "0".repeat(32),
        }
    }

    fn limits(rows: u64, secs: u64) -> Limits {
        Limits {
            rows,
            time: Duration::from_secs(secs),
        }
    }

    /// The numbers that came, and how it ended.
    async fn read(fake: &Fake, limits: Limits, may: impl Fn() -> bool) -> (Vec<Value>, Told) {
        let (to, mut pieces) = mpsc::channel(4);
        let reading = tokio::spawn(async move {
            let mut all = Vec::new();
            while let Some(piece) = pieces.recv().await {
                if let Piece::Rows(rows) = piece {
                    all.extend(rows.into_iter().flatten());
                }
            }
            all
        });
        let told = run(&fake.trino, &asker(), "SELECT", &limits, may, &to).await;
        drop(to);
        (reading.await.unwrap(), told)
    }

    #[tokio::test]
    async fn an_answer_is_read_whole_or_up_to_the_limit() {
        let fake = Fake::start(3, true).await.unwrap();
        let (rows, told) = read(&fake, limits(3, 60), || true).await;
        assert_eq!(rows, [1, 2, 3]);
        assert!(matches!(told.end, End::Whole), "{:?}", told.end);
        assert_eq!((told.query.as_deref(), told.rows), (Some("q"), 3));
        assert_eq!(fake.stopped(), 0);

        let (rows, told) = read(&fake, limits(2, 60), || true).await;
        assert_eq!(rows, [1, 2]);
        assert!(matches!(told.end, End::Rows), "{:?}", told.end);
        assert_eq!(fake.stopped(), 1, "nobody pays for rows nobody sees");
    }

    #[tokio::test]
    async fn a_query_without_a_word_is_stopped_too() {
        let fake = Fake::start(1, false).await.unwrap();
        let (_, told) = read(&fake, limits(10, 1), || true).await;
        assert!(matches!(told.end, End::Time), "{:?}", told.end);

        // A right taken away while the query runs.
        let may = std::sync::Arc::new(AtomicBool::new(true));
        let later = may.clone();
        let taken = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            later.store(false, Ordering::SeqCst);
            Instant::now()
        });
        let (rows, told) = read(&fake, limits(10, 60), || may.load(Ordering::SeqCst)).await;
        let took = taken.await.unwrap().elapsed();
        assert!(matches!(told.end, End::Rights), "{:?}", told.end);
        assert!(took < WEIGHED_EVERY * 3, "{took:?}");
        assert_eq!(rows, [1], "what was read before stays");

        // Nobody reads any more.
        let (to, pieces) = mpsc::channel(4);
        drop(pieces);
        let told = run(
            &fake.trino,
            &asker(),
            "SELECT",
            &limits(10, 60),
            || true,
            &to,
        )
        .await;
        assert!(matches!(told.end, End::Left), "{:?}", told.end);
        assert_eq!(fake.stopped(), 3);

        // Somebody without the right does not even begin.
        let (_, told) = read(&fake, limits(10, 60), || false).await;
        assert!(told.query.is_none());
        assert_eq!(fake.stopped(), 3);
    }
}
