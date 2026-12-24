//! What stops the query of a person who may no longer ask it. Trino is a
//! stand-in here that never finishes; the account, the sign-in, the rights and
//! the journal are real.

use std::time::Instant;

use serde_json::json;
use tentaflow_tables::decide::Question as Asked;
use tentaflow_tables::fake::Fake;

use super::*;
use crate::db::repository::access_changes::By;
use crate::db::repository::tables_collections::{Collection, Level};
use crate::dispatch::app_gate::test_support;
use crate::dispatch::s3::live::Live;
use crate::tables::journal::{Entry, Journal, RUNNING};

const LATEST: Duration = Duration::from_millis(1_500);

struct Room {
    live: Live,
    instance: String,
    fake: Fake,
    journal: Arc<Journal>,
    _dir: tempfile::TempDir,
}

impl Room {
    async fn new(suffix: &str) -> Self {
        let live = Live::start(suffix);
        let instance = test_support::install_app_instance(&live.state, PACKAGE_ID, suffix, &[]);
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(&dir.path().join("queries.db")).unwrap();
        let room = Self {
            instance,
            fake: Fake::start(1, false).await.unwrap(),
            journal: Arc::new(journal),
            live,
            _dir: dir,
        };
        let new = Collection {
            id: "c-1".into(),
            schema: "onkologia".into(),
            name: "Onkologia".into(),
            description: String::new(),
            personal_data: false,
            created_by: room.live.admin.clone(),
            created_ms: 1,
        };
        records::add(&room.live.state.db, By::default(), &new, true).unwrap();
        room
    }

    /// Somebody who reads the collection, and their console.
    fn reader(&self, name: &str) -> HandlerContext {
        let id = self.live.user(name, &[]);
        test_support::grant(&self.live.state, &self.instance, &id, "tables.use");
        self.give(&id, Some(Level::View));
        self.live.ctx(&id)
    }

    fn give(&self, user: &str, level: Option<Level>) {
        let db = &self.live.state.db;
        records::grant(db, By::default(), "c-1", ("user", user), level).unwrap();
    }

    fn start(&self, ctx: &HandlerContext) -> anyhow::Result<String> {
        let person = Person {
            user_id: person(ctx).unwrap().to_string(),
            passes: passes(ctx),
            csv: false,
        };
        let limits = Limits {
            rows: 10,
            time: Duration::from_secs(60),
        };
        runs::start(
            self.fake.trino.clone(),
            self.live.state.db.clone(),
            self.journal.clone(),
            person,
            "SELECT * FROM onkologia.badania".into(),
            limits,
            signed_out(ctx),
        )
    }

    /// What Trino asks before a query does `operation` on a table.
    fn asks(&self, user: &str, run: &str, operation: &str, table: &str) -> bool {
        self.asks_in(user, run, operation, "onkologia", table)
    }

    fn asks_in(&self, user: &str, run: &str, operation: &str, schema: &str, table: &str) -> bool {
        let asked = json!({ "input": {
            "context": { "identity": { "user": user, "extraCredentials": { "run": run } } },
            "action": { "operation": operation, "resource": { "table": {
                "catalogName": "dane", "schemaName": schema, "tableName": table,
            } } },
        } });
        let asked: Asked = serde_json::from_value(asked).unwrap();
        runs::decide(&self.live.state.db, &asked.input)
    }

    /// A query that was let into the table and gave its first row.
    async fn running(&self, ctx: &HandlerContext) -> String {
        let run = self.start(ctx).unwrap();
        let user = person(ctx).unwrap();
        assert!(self.asks(user, &run, "SelectFromColumns", "badania$files"));
        let mut rows = 0;
        while rows == 0 {
            let (part, _) = runs::part(&run, user).await.unwrap();
            assert!(part.ended.is_none(), "{part:?}");
            rows += part.rows.len();
        }
        run
    }

    /// How the query ended and how long that took.
    async fn ended(&self, ctx: &HandlerContext, run: &str) -> (String, Duration) {
        let began = Instant::now();
        loop {
            let user = person(ctx).unwrap();
            let (part, _) = runs::part(run, user).await.unwrap();
            if let Some(end) = part.ended {
                return (end.code.to_string(), began.elapsed());
            }
        }
    }

    fn entry(&self, run: &str) -> Entry {
        let question = Question {
            limit: 100,
            ..Default::default()
        };
        let all = self.journal.page(&question).unwrap();
        all.into_iter().find(|e| e.id == run).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_query_stops_within_a_second_when_the_person_may_not_ask_any_more() {
    let room = Room::new("tables-stops").await;
    let db = room.live.state.db.clone();

    // The right to the collection is taken away.
    let ewa = room.reader("ewa");
    let run = room.running(&ewa).await;
    assert_eq!(room.entry(&run).outcome, RUNNING);
    room.give(person(&ewa).unwrap(), None);
    let (code, took) = room.ended(&ewa, &run).await;
    println!("right taken away: {took:?}");
    assert_eq!(code, "rights_lost");
    assert!(took < LATEST, "{took:?}");
    let entry = room.entry(&run);
    assert_eq!((entry.outcome.as_str(), entry.rows), ("rights_lost", 1));
    assert_eq!(entry.tables[0].table, "badania", "a side is the table");

    // The account is switched off.
    let jan = room.reader("jan");
    let run = room.running(&jan).await;
    repository::update_user_account(&db, person(&jan).unwrap(), "jan", "", false).unwrap();
    let (code, took) = room.ended(&jan, &run).await;
    println!("account switched off: {took:?}");
    assert_eq!(code, "rights_lost");
    assert!(took < LATEST, "{took:?}");

    // The person signs out.
    let mut ola = room.reader("ola");
    ola.connection_id = 0x7ab1e5;
    let account = repository::get_user_account_by_id(&db, person(&ola).unwrap());
    let token = sessions::open(&db, &account.unwrap().unwrap(), "secret", 1).unwrap();
    let sign_in = crate::api::dashboard::auth::validate_jwt(&token, "secret").unwrap();
    let _connected = sessions::connected(ola.connection_id, sign_in.jti);
    let run = room.running(&ola).await;
    sessions::end(&db, sign_in.jti).unwrap();
    let (code, took) = room.ended(&ola, &run).await;
    println!("signed out: {took:?}");
    assert_eq!(code, "signed_out");
    assert!(took < LATEST, "{took:?}");

    assert_eq!(room.fake.stopped(), 3, "Trino was told each time");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_stops_and_reads_only_their_own_queries() {
    let room = Room::new("tables-own").await;
    let (ewa, jan) = (room.reader("ewa"), room.reader("jan"));
    let (his, hers) = (person(&jan).unwrap(), person(&ewa).unwrap());
    let run = room.running(&ewa).await;
    assert!(runs::part(&run, his).await.is_none());
    assert!(!runs::stop(&run, his));
    assert!(!room.asks(his, &run, "SelectFromColumns", "badania"));
    // Only what the collection gives, and nothing without the number.
    assert!(!room.asks(hers, &run, "InsertIntoTable", "badania"));
    assert!(!room.asks(hers, "", "SelectFromColumns", "badania"));

    // The person has as many as one may.
    let more: Vec<String> = (0..4).map(|_| room.start(&ewa).unwrap()).collect();
    assert!(room.start(&ewa).unwrap_err().is::<TooMany>());
    assert!(room.start(&jan).is_ok(), "somebody else still may");

    assert!(runs::stop(&run, hers));
    let (code, took) = room.ended(&ewa, &run).await;
    assert_eq!(code, "stopped");
    assert!(took < LATEST, "{took:?}");
    for run in more {
        assert!(runs::stop(&run, hers));
    }
}

/// A refusal leaves in the journal the table the query was not let into;
/// a table only kept out of a list leaves nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_journal_names_the_table_a_query_was_refused() {
    let room = Room::new("tables-refused").await;
    let ewa = room.reader("ewa");
    let hers = person(&ewa).unwrap();
    let run = room.running(&ewa).await;
    assert!(!room.asks(hers, &run, "InsertIntoTable", "pacjenci"));
    assert!(!room.asks_in(hers, &run, "FilterTables", "kardiologia", "ekg"));
    assert!(runs::stop(&run, hers));
    room.ended(&ewa, &run).await;
    let entry = room.entry(&run);
    let tables: Vec<_> = entry
        .tables
        .iter()
        .map(|t| (t.table.as_str(), t.changed, t.refused))
        .collect();
    assert_eq!(
        tables,
        [("badania", false, false), ("pacjenci", true, true)]
    );
}
