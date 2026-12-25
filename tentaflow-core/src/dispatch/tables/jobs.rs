// =============================================================================
// File: dispatch/tables/jobs.rs - the rows of a file of "Magazyn danych" added
//       to a table by Spark, and how such a job goes.
//
//       Whoever may change the collection and read the file asks for it. The
//       file is read with the person's own rights, as the console reads it,
//       and comes whole to the node before Spark starts.
// =============================================================================

use tentaflow_protocol::tables::{TablesFile, TablesJob, TablesPayload as P};
use tentaflow_tables::jobs::{Append, Format};

use super::collections::{answering, not_there, of_catalog, Who};
use super::*;
use crate::db::repository::tables_collections::Level;
use crate::dispatch::s3::give_file;
use crate::tables::jobs::{self, Job, State};
use crate::tables::journal::{Entry, Used, RUNNING};

pub(super) async fn append(
    ctx: &HandlerContext,
    collection_id: &str,
    table: &str,
    file: &TablesFile,
    format: &str,
    header: bool,
) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let there = who.collection(collection_id, Level::Edit)?;
    let format = Format::parse(format).ok_or_else(|| {
        ProtocolError::bad_request("a file is CSV or Parquet")
            .because("invalid", [("field", "format")])
    })?;
    let service = answering()?;
    let journal = app::journal().ok_or_else(|| trouble(Trouble::new("journal", "not open")))?;
    let names = service.catalog.names(&there.schema).await;
    if !names.map_err(of_catalog)?.iter().any(|n| n == table) {
        return Err(not_there());
    }
    let version = file.version_id.as_deref();
    let given = give_file(ctx, &file.instance_id, &file.bucket, &file.key, version).await?;

    let now = chrono::Utc::now().timestamp_millis();
    let id = uuid::Uuid::new_v4().simple().to_string();
    let job = Job {
        id: id.clone(),
        user_id: who.user_id.to_string(),
        collection_id: there.id.clone(),
        table: table.to_string(),
        file: file.clone(),
        started_ms: now,
        ended_ms: None,
        state: State::Running,
    };
    if !jobs::begin(job) {
        return Err(trouble(Trouble::new("job_busy", "")));
    }
    // Nobody may change a table in a way the journal would not have.
    let entry = Entry {
        time_ms: now,
        id: id.clone(),
        query: None,
        trace: String::new(),
        user_id: who.user_id.to_string(),
        tables: vec![Used {
            schema: there.schema.clone(),
            table: table.to_string(),
            changed: true,
            refused: false,
        }],
        rows: 0,
        duration_ms: 0,
        outcome: RUNNING.to_string(),
        source: Some(file.clone()),
    };
    if let Err(e) = crate::dispatch::run_sync_handler(|| journal.put(&entry)) {
        let why = ErrorReason {
            code: "tables_journal".into(),
            ..Default::default()
        };
        jobs::end(&id, State::Failed(why), now);
        return Err(trouble(Trouble::new("journal", format!("{e:#}"))));
    }
    let append = Append {
        schema: there.schema,
        table: table.to_string(),
        format,
        header,
    };
    jobs::run(service, journal, entry, append, given);
    Ok(P::AppendResponse { job_id: id })
}

pub(super) fn job(ctx: &HandlerContext, job_id: &str) -> Result<P, ProtocolError> {
    let who = Who::of(ctx)?;
    let now = chrono::Utc::now().timestamp_millis();
    let job = jobs::told(job_id, who.user_id, who.administers, now).ok_or_else(not_there)?;
    let (state, added_rows, rows, reason) = match job.state {
        State::Running => ("running", None, None, None),
        State::Done(a) => ("done", Some(a.added), Some(a.rows), None),
        State::Refused(why) => ("refused", None, None, Some(why)),
        State::Failed(why) => ("failed", None, None, Some(why)),
    };
    Ok(P::JobResponse {
        job: TablesJob {
            job_id: job.id,
            collection_id: job.collection_id,
            table: job.table,
            file: job.file,
            state: state.to_string(),
            started_ms: job.started_ms,
            ended_ms: job.ended_ms,
            added_rows,
            rows,
            reason,
        },
    })
}

#[cfg(test)]
mod tests {
    use futures::TryStreamExt as _;
    use tentaflow_s3::sign::Unsigned;

    use super::*;
    use crate::db::repository::access_changes::By;
    use crate::db::repository::tables_collections::{self as records, Collection, Level};
    use crate::dispatch::app_gate::test_support;
    use crate::dispatch::s3::give_file;
    use crate::dispatch::s3::live::{why, Live};

    const BUCKET: &str = "badania-z-poradni";

    struct Room {
        live: Live,
        instance: String,
    }

    impl Room {
        fn new(suffix: &str) -> Self {
            let live = Live::start(suffix);
            let instance = test_support::install_app_instance(&live.state, PACKAGE_ID, suffix, &[]);
            let new = Collection {
                id: "c-1".into(),
                schema: "onkologia".into(),
                name: "Onkologia".into(),
                description: String::new(),
                personal_data: false,
                created_by: live.admin.clone(),
                created_ms: 1,
            };
            records::add(&live.state.db, By::default(), &new, true).unwrap();
            Self { live, instance }
        }

        /// Somebody who uses the app, with `level` in the collection.
        fn person(&self, name: &str, level: Option<Level>) -> String {
            let id = self.live.user(name, &["s3.read"]);
            test_support::grant(&self.live.state, &self.instance, &id, "tables.use");
            let db = &self.live.state.db;
            records::grant(db, By::default(), "c-1", ("user", id.as_str()), level).unwrap();
            id
        }

        fn file(&self, key: &str) -> TablesFile {
            TablesFile {
                instance_id: self.live.inst.clone(),
                bucket: BUCKET.into(),
                key: key.into(),
                version_id: None,
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn adding_rows_needs_the_right_to_change_the_collection() {
        let room = Room::new("tables-append-rights");
        let ewa = room.person("ewa", Some(Level::View));
        let jan = room.person("jan", Some(Level::Edit));
        let ola = room.person("ola", None);
        let file = room.file("badania-2026-12.csv");
        let ask = |user: &str, format: &str| {
            let ctx = room.live.ctx(user);
            let file = file.clone();
            let format = format.to_string();
            async move { append(&ctx, "c-1", "badania", &file, &format, true).await }
        };
        assert_eq!(why(ask(&ola, "csv").await), "tables_not_there");
        assert_eq!(why(ask(&ewa, "csv").await), "tables_level");
        assert_eq!(why(ask(&jan, "xlsx").await), "invalid");
        // The rights come first; the programs do not work in a test.
        assert_eq!(why(ask(&jan, "csv").await), "tables_off");
        assert_eq!(why(job(&room.live.ctx(&jan), "nie-ma")), "tables_not_there");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_gives_spark_a_file_they_may_read_and_nobody_elses() {
        let live = Live::start("tables-gives");
        let ewa = live.user("ewa", &["s3.read", "s3.write"]);
        let jan = live.user("jan", &["s3.read"]);
        live.bucket(BUCKET, &ewa, false).await;
        let text = b"data;pacjent\n2026-12-24;P-01130\n";
        let put = Unsigned {
            method: "PUT",
            host: "",
            bucket: BUCKET,
            key: Some("2026/badania.csv"),
            query: Vec::new(),
            headers: Vec::new(),
        };
        assert!(live.s3(&live.key(&ewa), put, text).await.ok());

        let give = |user: &str, key: &str| {
            let ctx = live.ctx(user);
            let (inst, key) = (live.inst.clone(), key.to_string());
            async move { give_file(&ctx, &inst, BUCKET, &key, None).await }
        };
        let given = give(&ewa, "2026/badania.csv").await.unwrap();
        assert_eq!(given.size, Some(text.len() as u64));
        let read = given
            .body
            .try_fold(Vec::new(), |mut all, part| async move {
                all.extend_from_slice(&part);
                Ok(all)
            })
            .await
            .unwrap();
        assert_eq!(read, text);

        let jan_reads = give(&jan, "2026/badania.csv").await.map(|g| g.size);
        assert_eq!(why(jan_reads), "access_denied");
        let missing = give(&ewa, "2026/nie-ma.csv").await.map(|g| g.size);
        assert_eq!(why(missing), "no_such_key");
    }
}
