// =============================================================================
// File: tables/jobs.rs - rows of files on their way into tables, by Spark.
//
//       One file at a time on the node: Spark takes the memory it was given.
//       A job is remembered for an hour after its end, so that whoever
//       started it learns how it went; the journal keeps it for longer.
// =============================================================================

use parking_lot::Mutex;
use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::tables::TablesFile;
use tentaflow_tables::jobs::Appended;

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
    let _ = job;
    false
}

/// The end of a job, at `now_ms`.
pub fn end(id: &str, state: State, now_ms: i64) {
    let _ = (id, state, now_ms, &JOBS);
}

/// A job for the person who started it, or for an administrator of the app.
pub fn told(id: &str, user_id: &str, administers: bool, now_ms: i64) -> Option<Job> {
    let _ = (id, user_id, administers, now_ms);
    None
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
