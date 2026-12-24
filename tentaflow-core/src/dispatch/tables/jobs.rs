// =============================================================================
// File: dispatch/tables/jobs.rs - the rows of a file of "Magazyn danych" added
//       to a table by Spark, and how such a job goes.
//
//       Whoever may change the collection and read the file asks for it. The
//       file is read with the person's own rights, as the console reads it,
//       and comes whole to the node before Spark starts.
// =============================================================================

use tentaflow_protocol::tables::{TablesFile, TablesPayload as P};

use super::collections::not_there;
use super::*;

pub(super) async fn append(
    ctx: &HandlerContext,
    collection_id: &str,
    table: &str,
    file: &TablesFile,
    format: &str,
    header: bool,
) -> Result<P, ProtocolError> {
    let _ = (ctx, collection_id, table, file, format, header);
    Err(not_there())
}

pub(super) fn job(ctx: &HandlerContext, job_id: &str) -> Result<P, ProtocolError> {
    let _ = (ctx, job_id);
    Err(not_there())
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
        let ewa = live.user("ewa", &["s3.write"]);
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
