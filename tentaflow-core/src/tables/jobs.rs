// =============================================================================
// File: tables/jobs.rs - rows of files on their way into tables, by Spark.
//
//       One file at a time on the node: Spark takes the memory it was given.
//       A job is remembered for an hour after its end, so that whoever
//       started it learns how it went; the journal keeps it for longer.
// =============================================================================

use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::tables::TablesFile;
use tentaflow_tables::jobs::{Append, Appended, Ended};
use tentaflow_tables::service::Service;

use super::journal::{Entry, Journal};
use crate::dispatch::s3::GivenFile;

/// How long a job is told after its end.
pub const REMEMBERED_MS: i64 = 3600 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Running,
    Done(Appended),
    /// The file does not fit the table; nothing was written.
    Refused(ErrorReason),
    /// The table is as it was.
    Failed(ErrorReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: String,
    pub user_id: String,
    pub collection_id: String,
    pub table: String,
    pub file: TablesFile,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub state: State,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

/// Takes the place of the one job of the node; `false` while another runs.
pub fn begin(job: Job) -> bool {
    let mut all = JOBS.lock();
    forget(&mut all, job.started_ms);
    if all.iter().any(|j| j.state == State::Running) {
        return false;
    }
    all.push(job);
    true
}

/// The end of a job, at `now_ms`.
pub fn end(id: &str, state: State, now_ms: i64) {
    let mut all = JOBS.lock();
    if let Some(job) = all.iter_mut().find(|j| j.id == id) {
        job.state = state;
        job.ended_ms = Some(now_ms);
    }
}

/// A job for the person who started it, or for an administrator of the app.
pub fn told(id: &str, user_id: &str, administers: bool, now_ms: i64) -> Option<Job> {
    let mut all = JOBS.lock();
    forget(&mut all, now_ms);
    let theirs = |j: &&Job| j.id == id && (administers || j.user_id == user_id);
    all.iter().find(theirs).cloned()
}

fn forget(all: &mut Vec<Job>, now_ms: i64) {
    all.retain(|j| j.ended_ms.is_none_or(|end| now_ms - end <= REMEMBERED_MS));
}

/// Carries out a job [`begin`] took the place for, whose start the journal
/// has: Spark adds the rows, and the end goes into the journal and here.
pub fn run(
    service: Arc<Service>,
    journal: Arc<Journal>,
    entry: Entry,
    append: Append,
    given: GivenFile,
) {
    tokio::spawn(async move {
        let began = Instant::now();
        let GivenFile { body, reader, .. } = given;
        let ended = service.append(&append, body).await;
        // The store waits for nobody once the file is read.
        drop(reader);
        let (state, outcome, rows) = match ended {
            Ok(Ended::Done(a)) => (State::Done(a), "whole", a.added),
            Ok(Ended::Refused { code, params }) => {
                let why = ErrorReason {
                    code: format!("tables_append_{code}"),
                    params: params.into_iter().collect(),
                };
                (State::Refused(why), "file_wrong", 0)
            }
            Ok(Ended::Failed(t)) | Err(t) => {
                tracing::warn!("tables: the rows of a file were not added: {t}");
                let why = ErrorReason {
                    code: format!("tables_{}", t.code),
                    ..Default::default()
                };
                (State::Failed(why), outcome_of(t.code), 0)
            }
        };
        let entry = Entry {
            rows,
            duration_ms: began.elapsed().as_millis() as u64,
            outcome: outcome.to_string(),
            ..entry
        };
        if let Err(e) = crate::dispatch::run_sync_handler(|| journal.put(&entry)) {
            tracing::error!("tables: the end of a job is not in the journal: {e:#}");
        }
        end(&entry.id, state, chrono::Utc::now().timestamp_millis());
    });
}

/// The outcome in the journal, in the codes of a query that ended so.
fn outcome_of(trouble: &str) -> &'static str {
    match trouble {
        "not_written" | "no_space" => "not_written",
        "memory" => "memory",
        "too_long" => "time",
        "broken" | "store_off" | "stopped" | "starting" | "file_unread" => "broken",
        _ => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, user: &str) -> Job {
        Job {
            id: id.into(),
            user_id: user.into(),
            collection_id: "c-1".into(),
            table: "badania".into(),
            file: TablesFile {
                instance_id: "s3-1".into(),
                bucket: "badania-z-poradni".into(),
                key: "badania-2026-12.csv".into(),
                version_id: None,
            },
            started_ms: 0,
            ended_ms: None,
            state: State::Running,
        }
    }

    #[test]
    fn one_file_at_a_time_and_its_job_is_told_to_whoever_started_it() {
        assert!(begin(job("jobs-1", "anna")));
        assert!(!begin(job("jobs-2", "jan")), "one file at a time");
        assert!(told("jobs-1", "anna", false, 1).is_some());
        assert!(told("jobs-1", "jan", false, 1).is_none());
        assert!(told("jobs-1", "jan", true, 1).is_some(), "an administrator");
        assert!(told("jobs-9", "anna", true, 1).is_none());

        let done = State::Done(Appended {
            added: 12052,
            rows: 48210,
        });
        end("jobs-1", done.clone(), 10);
        assert!(begin(job("jobs-2", "jan")), "the next one after the end");
        let refused = State::Refused(ErrorReason {
            code: "tables_append_extra_column".into(),
            ..Default::default()
        });
        end("jobs-2", refused, 12);

        let anna = told("jobs-1", "anna", false, 10 + REMEMBERED_MS).unwrap();
        assert_eq!((anna.ended_ms, anna.state), (Some(10), done));
        assert!(
            told("jobs-1", "anna", false, 11 + REMEMBERED_MS).is_none(),
            "forgotten an hour after its end"
        );
    }
}
