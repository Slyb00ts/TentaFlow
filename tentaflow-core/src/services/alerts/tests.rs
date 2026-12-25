// ===== File: services/alerts/tests.rs - from what breaks to the letter about it =====

use std::collections::BTreeSet;

use super::recipients::Recipient;
use super::*;
use crate::audit::access;
use crate::db::repository;
use crate::services::mail::tests::{MailHouse, Rules};
use crate::services::mail::{self, Server};
use crate::services_repo::services::{self, NewService, ServiceStatus};

const NODE: &str = "node-b";
const START: i64 = 1_766_500_000_000;

struct Fixture {
    db: DbPool,
    watcher: Watcher,
    boss: String,
}

fn fixture() -> Fixture {
    let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
    let boss = repository::create_user_account(&db, "szefowa", "h", "Szefowa", "").unwrap();
    let watcher = Watcher::new(
        db.clone(),
        Arc::new(SettingsCipher::new(&[7; 32])),
        NODE.into(),
        MeshPeerStore::new(),
    );
    Fixture { db, watcher, boss }
}

impl Fixture {
    fn tell(&self, address: &str, about: &[About], language: &str) {
        let recipient = Recipient {
            address: address.into(),
            about: about.to_vec(),
            language: language.into(),
        };
        recipients::put(&self.db, recipient, None, &self.boss, NODE).unwrap();
    }

    fn mail_through(&self, server: Server) {
        mail::put(
            &self.db,
            &self.watcher.cipher,
            Some(server),
            None,
            &self.boss,
            NODE,
        )
        .unwrap();
    }

    fn service(&self, name: &str) -> i64 {
        use crate::services::transport::Transport;
        use crate::services_repo::services::DeployMethod;
        let mut service = NewService::minimal("vllm", DeployMethod::Docker, Transport::HttpDirect);
        service.display_name = name.into();
        service.status = ServiceStatus::Running;
        services::insert(&self.db.write().unwrap(), &service).unwrap()
    }

    fn becomes(&self, service: i64, status: ServiceStatus, said: Option<&str>) {
        let conn = self.db.write().unwrap();
        services::set_status(&conn, service, status).unwrap();
        services::update_health(&conn, service, said.is_none(), said).unwrap();
    }

    fn log(&self, action: &str, details: serde_json::Value) {
        let details = details.to_string();
        let who = Some(self.boss.as_str());
        repository::log_audit(
            &self.db,
            who,
            None,
            action,
            None,
            Some(&details),
            None,
            None,
        )
        .unwrap();
    }

    /// Looks at the node `minute` minutes after the start and sends what waits.
    async fn minute(&mut self, minute: i64) {
        let now = START + minute * MINUTE_MS;
        self.watcher.look(now).unwrap();
        post::deliver(&self.db, &self.watcher.cipher, "serwerownia", now)
            .await
            .unwrap();
    }

    /// What is known, as sentences, with who was told.
    fn known(&self) -> Vec<(String, Vec<String>, bool)> {
        let clock = words::Clock::of(&self.db);
        let history = store::history(&self.db, 50).unwrap();
        // The computer of the tests may have a full disk of its own.
        let history = history
            .into_iter()
            .filter(|told| told.kind != Kind::DiskFull);
        history
            .map(|told| {
                let text = words::sentence("pl", told.kind, &told.params, false, clock);
                (text, told.sent_to, told.ended_at_ms.is_none())
            })
            .collect()
    }
}

const ALL: &[About] = &About::ALL;

#[tokio::test]
async fn a_service_that_breaks_down_is_told_once_and_again_when_it_works() {
    let house = MailHouse::open(Rules::default()).await;
    let mut node = fixture();
    node.mail_through(house.server());
    node.tell("anna@szpital.pl", &[About::Services], "pl");
    node.tell("john@szpital.pl", &[About::Services], "en");
    node.tell("dyski@szpital.pl", &[About::Security], "pl");
    let service = node.service("Opisy badań");
    node.minute(0).await;
    assert!(house.letters().is_empty());

    // A service that is only being started again is nobody's news.
    node.becomes(
        service,
        ServiceStatus::Failed,
        Some("CUDA out of memory\nstack"),
    );
    node.minute(1).await;
    assert!(house.letters().is_empty(), "not for a minute yet");
    node.minute(2).await;
    node.minute(3).await;
    let mut letters = house.letters();
    letters.sort_by(|a, b| a.to.cmp(&b.to));
    assert_eq!(letters.len(), 2, "one each, not one a minute");
    let (anna, john) = (&letters[0], &letters[1]);
    assert_eq!(
        anna.subject,
        "TentaFlow, serwerownia: Usługa „Opisy badań” nie działa"
    );
    assert!(
        anna.text.contains("Szczegóły: CUDA out of memory\n"),
        "{}",
        anna.text
    );
    assert_eq!(john.to, "john@szpital.pl");
    assert_eq!(
        john.subject,
        "TentaFlow, serwerownia: The service “Opisy badań” is not working"
    );
    let [(text, told, lasts)] = &node.known()[..] else {
        panic!("one thing went wrong: {:?}", node.known())
    };
    assert_eq!(text, "Usługa „Opisy badań” nie działa.");
    assert_eq!((told.len(), *lasts), (2, true));

    node.becomes(service, ServiceStatus::Running, None);
    node.minute(4).await;
    let letters = house.letters();
    assert_eq!(letters.len(), 4);
    let anna: Vec<_> = letters
        .iter()
        .filter(|got| got.to == "anna@szpital.pl")
        .collect();
    assert!(
        anna[1].subject.ends_with("znowu działa"),
        "{}",
        anna[1].subject
    );
    assert!(!anna[1].text.contains("CUDA"));
    assert!(!node.known()[0].2);

    // It breaks again at once: the letter waits until the hour is over, and is
    // not needed when the service works again before that.
    node.becomes(service, ServiceStatus::Failed, None);
    for minute in [5, 6, 7] {
        node.minute(minute).await;
    }
    node.becomes(service, ServiceStatus::Running, None);
    node.minute(8).await;
    assert_eq!(house.letters().len(), 4);
    node.becomes(service, ServiceStatus::Failed, None);
    for minute in [9, 10, 61, 63] {
        node.minute(minute).await;
    }
    assert_eq!(house.letters().len(), 6);
}

#[tokio::test]
async fn a_paused_service_is_no_trouble() {
    let mut node = fixture();
    let service = node.service("Mowa");
    node.becomes(service, ServiceStatus::Failed, None);
    node.db
        .write()
        .unwrap()
        .execute("UPDATE services SET paused = 1 WHERE id = ?1", [service])
        .unwrap();
    for minute in 0..3 {
        node.minute(minute).await;
    }
    assert_eq!(node.known(), []);
}

#[tokio::test]
async fn what_did_not_go_is_tried_again_and_goes_in_one_letter() {
    let house = MailHouse::open(Rules::default()).await;
    let mut node = fixture();
    node.tell("anna@szpital.pl", ALL, "pl");
    for name in ["Mowa", "Opisy"] {
        let service = node.service(name);
        node.becomes(service, ServiceStatus::Failed, None);
    }
    node.minute(0).await;
    node.minute(1).await;
    let history = store::history(&node.db, 10).unwrap();
    let service = history
        .iter()
        .find(|told| told.kind == Kind::ServiceDown)
        .unwrap();
    assert_eq!(
        service.not_sent_to,
        [("anna@szpital.pl".into(), "no_server".into())]
    );

    // A new server: everything that waits goes at once.
    node.mail_through(house.server());
    store::try_again(&node.db, START + 2 * MINUTE_MS).unwrap();
    node.minute(2).await;
    let letters = house.letters();
    let [letter] = &letters[..] else {
        panic!("one letter: {letters:?}")
    };
    assert!(
        letter.subject.contains("liczba nowych powiadomień"),
        "{}",
        letter.subject
    );
    assert!(
        letter.text.contains("„Mowa” nie działa") && letter.text.contains("„Opisy” nie działa")
    );
    let history = store::history(&node.db, 10).unwrap();
    assert!(history
        .iter()
        .all(|told| told.not_sent_to.is_empty() && told.sent_to.len() == 1));
}

#[test]
fn a_letter_is_tried_later_and_later_and_at_last_given_up() {
    let node = fixture();
    node.tell("anna@szpital.pl", ALL, "pl");
    let list = recipients::list(&node.db).unwrap();
    let found = Found::new(Kind::ServiceDown, "1", &[("name", "Mowa".into())]);
    let changes = store::Changes {
        begins: vec![store::Begins {
            found,
            at_ms: START,
        }],
        ..Default::default()
    };
    store::write(&node.db, &changes, &list, START).unwrap();
    let mut tried = Vec::new();
    for minute in 0..5 * 24 * 60 {
        let now = START + minute * MINUTE_MS;
        for (to, lines) in store::waiting(&node.db, now).unwrap() {
            store::tried(&node.db, &to, &lines, Some("unreachable"), now).unwrap();
            tried.push(minute);
        }
    }
    assert_eq!(tried[..8], [0, 1, 3, 8, 23, 53, 113, 173]);
    let last = tried.last().unwrap();
    assert!(
        (3 * 24 * 60..3 * 24 * 60 + 61).contains(last),
        "given up after three days: {last}"
    );
}

#[tokio::test]
async fn a_flow_that_nobody_watches_is_told_of() {
    let mut node = fixture();
    let flow = |name: &str| {
        let id = uuid::Uuid::new_v4().to_string();
        let sql = "INSERT INTO flows(id, name, flow_json) VALUES(?1, ?2, '{}')";
        node.db.write().unwrap().execute(sql, [&id, name]).unwrap();
        id
    };
    let (nightly, talk) = (flow("Nocny eksport"), flow("Rozmowa"));
    let db = node.db.clone();
    let runs = |flow: &str, status: &str, origin: &str| {
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO flow_executions(flow_id, status, origin, started_at) \
                 VALUES(?1, ?2, ?3, datetime('now'))",
                [flow, status, origin],
            )
            .unwrap();
    };
    runs(&nightly, "error", "schedule");
    runs(&talk, "error", "chat");
    node.minute(0).await;
    assert_eq!(
        node.known().len(),
        1,
        "who talks sees the error: {:?}",
        node.known()
    );
    assert_eq!(
        node.known()[0].0,
        "Przepływ „Nocny eksport” zakończył się błędem."
    );
    // Still running is not a word that it works again.
    runs(&nightly, "running", "schedule");
    node.minute(1).await;
    assert!(node.known()[0].2);
    runs(&nightly, "success", "schedule");
    node.minute(2).await;
    assert!(!node.known()[0].2);
}

/// The remarks are kept as numbers, so everybody reads them in their own language.
#[tokio::test]
async fn data_that_is_not_as_usual_is_told_of_until_it_is_again() {
    use crate::services::data_watch::{rules, store::look, store::Run, Measured};

    let mut node = fixture();
    let flow = "INSERT INTO flows(id, name, flow_json) \
                VALUES('f', 'Wyniki z laboratorium', '{\"nodes\": [{\"id\": \"w\"}]}')";
    let db = node.db.clone();
    db.write().unwrap().execute(flow, []).unwrap();
    let rules = rules(&serde_json::json!({"rows_min": 1000, "columns": "no"})).unwrap();
    let comes = |rows: u64, minute: i64, by_hand: bool| {
        let run = Run {
            flow_id: "f".into(),
            node_id: "w".into(),
            execution_id: 0,
            at_ms: START + minute * MINUTE_MS,
            took_ms: None,
            by_hand,
        };
        let now = Measured {
            rows: Some(rows),
            ..Measured::default()
        };
        look(&db, &run, &rules, &now).unwrap();
    };
    comes(12, 0, true);
    node.minute(0).await;
    assert!(
        node.known().is_empty(),
        "who tries the flow sees the remark"
    );

    comes(12, 1, false);
    node.minute(1).await;
    let known = node.known();
    assert_eq!(
        known[0].0,
        "Przepływ „Wyniki z laboratorium” przyniósł nietypowe dane. \
         Za mało wierszy: 12, a powinno być co najmniej 1\u{a0}000."
    );
    let told = &store::history(&node.db, 1).unwrap()[0];
    let clock = words::Clock::of(&node.db);
    assert_eq!(
        words::sentence("en", told.kind, &told.params, false, clock),
        "The flow “Wyniki z laboratorium” brought unusual data. \
         Too few rows: 12, at least 1,000 expected."
    );

    // A week without a run is not a week of good data.
    node.minute(8 * 24 * 60).await;
    assert!(node.known()[0].2);
    comes(1200, 8 * 24 * 60 + 1, false);
    node.minute(8 * 24 * 60 + 1).await;
    assert_eq!(node.known().len(), 1);
    assert!(!node.known()[0].2);
}

#[test]
fn every_remark_is_a_whole_sentence_in_every_language() {
    use crate::services::data_watch::{measure::Kind as Holds, Remark};

    let column = || "pesel".to_string();
    let mut remarks = vec![
        Remark::RowsFew { is: 1, limit: 2 },
        Remark::RowsMany { is: 1, limit: 2 },
        Remark::RowsOdd { is: 1, usual: 2 },
        Remark::SizeOdd { is: 1, usual: 2 },
        Remark::TimeLong {
            is_ms: 1,
            limit_ms: 2,
        },
        Remark::TimeOdd {
            is_ms: 1,
            usual_ms: 2,
        },
        Remark::ColumnGone { column: column() },
        Remark::ColumnNew { column: column() },
        Remark::RowsEmpty { is: 1 },
        Remark::FieldsEmpty {
            column: column(),
            is: 1,
            usual: 0,
        },
    ];
    let kinds = [
        Holds::Number,
        Holds::Flag,
        Holds::DateYmd,
        Holds::DateDots,
        Holds::DateSlashes,
        Holds::Text,
        Holds::List,
        Holds::Object,
    ];
    remarks.extend(kinds.map(|is| Remark::ColumnKind {
        column: column(),
        was: Holds::Text,
        is,
    }));
    for language in words::all_texts().keys() {
        for remark in &remarks {
            let said = words::remarks(language, std::slice::from_ref(remark));
            assert!(
                said.ends_with('.') && said.len() > 10,
                "{language}: {remark:?}"
            );
            assert!(
                !said.contains(": ,") && !said.contains(": ."),
                "{language}: {said}"
            );
        }
    }
    let two = [
        Remark::RowsEmpty { is: 3 },
        Remark::ColumnGone { column: column() },
    ];
    assert_eq!(
        words::remarks("pl", &two),
        "Puste wiersze: 3. Brakuje kolumny „pesel”."
    );
}

/// A run that failed is no better for being a week old.
#[tokio::test]
async fn a_flow_that_failed_and_did_not_run_since_is_not_told_to_work() {
    let mut node = fixture();
    let run = "INSERT INTO flows(id, name, flow_json) VALUES('f', 'Archiwum', '{}');
               INSERT INTO flow_executions(flow_id, status, origin, started_at)
               VALUES('f', 'error', 'schedule', datetime('now'));";
    let db = node.db.clone();
    db.write().unwrap().execute_batch(run).unwrap();
    node.minute(0).await;
    assert!(node.known()[0].2);
    let days_pass = "UPDATE flow_executions SET started_at = datetime('now', '-8 days')";
    db.write().unwrap().execute(days_pass, []).unwrap();
    node.minute(1).await;
    assert!(node.known()[0].2, "nothing ran, so nothing works again");
}

#[tokio::test]
async fn a_schedule_that_does_not_go_as_planned_is_told_of() {
    let mut node = fixture();
    let db = node.db.clone();
    let sql = |sql: &str, values: &[&str]| {
        let values = rusqlite::params_from_iter(values);
        db.write().unwrap().execute(sql, values).unwrap();
    };
    let job = |id: &str, name: &str, kind: &str, by: &str, on: &str| {
        sql(
            "INSERT INTO scheduled_jobs(id, name, enabled, target_type, target_addon_id, \
                 target_action_id, payload_json, schedule_kind, schedule_expr, timezone, \
                 max_runtime_seconds, retry_policy_json, concurrency_policy, \
                 created_by_user_id, node_id, created_at, updated_at) \
             VALUES(?1, ?2, 1, 'flow', '', 'f-' || ?1, 'null', ?3, '0 2 * * *', 'UTC', 60, \
                 '{}', 'skip', ?4, ?5, datetime('now'), datetime('now'))",
            &[id, name, kind, by, on],
        );
    };
    let now = chrono::Utc::now();
    let ago = |minutes: i64| (now - chrono::Duration::minutes(minutes)).to_rfc3339();
    let run = |job: &str, status: &str, planned: i64, started: i64| {
        sql(
            "INSERT INTO scheduled_runs(id, job_id, status, scheduled_for, started_at) \
             VALUES(?1, ?2, ?3, ?4, ?5)",
            &[
                &uuid::Uuid::new_v4().to_string(),
                job,
                status,
                &ago(planned),
                &ago(started),
            ],
        );
    };
    let known = |node: &Fixture| -> BTreeSet<(String, bool)> {
        let known = node.known().into_iter();
        known.map(|(text, _, lasts)| (text, lasts)).collect()
    };
    let told = |all: &[(&str, bool)]| -> BTreeSet<(String, bool)> {
        all.iter()
            .map(|(text, lasts)| (text.to_string(), *lasts))
            .collect()
    };
    job("export", "Nocny eksport", "cron", &node.boss, NODE);
    job("often", "Co minutę", "interval", &node.boss, NODE);
    job("own", "Porządki programu", "cron", "system", NODE);
    job("other", "Na innym serwerze", "cron", &node.boss, "node-c");
    for of_nobody in ["own", "other"] {
        run(of_nobody, "failed", 9, 9);
    }
    run("export", "failed", 9, 9);
    run("export", "running", 1, 1);
    // An interval that waited for the server is over with its next start.
    run("often", "success", 60, 9);
    node.minute(0).await;
    let failed = "Zadanie z harmonogramu „Nocny eksport” nie skończyło się poprawnie.";
    assert_eq!(known(&node), told(&[(failed, true)]));

    // The server was off at the hour of the start, and the run after that was still going on
    // at the hour of the next.
    run("export", "success", 60, 5);
    node.minute(1).await;
    let clock = words::Clock::of(&db);
    let at = |minutes: i64| {
        clock.time(
            "pl",
            (now - chrono::Duration::minutes(minutes)).timestamp_millis(),
        )
    };
    let late = format!(
        "Zadanie z harmonogramu „Nocny eksport” miało ruszyć {}, a ruszyło dopiero {}.",
        at(60),
        at(5)
    );
    assert_eq!(known(&node), told(&[(failed, false), (&late, true)]));
    run("export", "skipped", 4, 4);
    node.minute(2).await;
    let skipped = format!(
        "Zadanie z harmonogramu „Nocny eksport” nie ruszyło, choć miało ruszyć {}. \
         Poprzednie uruchomienie jeszcze trwało.",
        at(4)
    );
    assert_eq!(
        known(&node),
        told(&[(failed, false), (&late, false), (&skipped, true)])
    );

    // The flow itself is told of, so its schedule is not.
    sql(
        "INSERT INTO flows(id, name, flow_json) VALUES('f-export', 'Eksport', '{}')",
        &[],
    );
    sql(
        "INSERT INTO flow_executions(flow_id, status, origin, started_at) \
         VALUES('f-export', 'error', 'schedule', datetime('now'))",
        &[],
    );
    run("export", "failed", 2, 2);
    node.minute(3).await;
    let flow = "Przepływ „Eksport” zakończył się błędem.";
    assert_eq!(
        known(&node),
        told(&[
            (failed, false),
            (&late, false),
            (&skipped, false),
            (flow, true)
        ])
    );
}

#[tokio::test]
async fn who_guesses_passwords_is_told_of_until_they_stop() {
    let mut node = fixture();
    let account = repository::get_user_account_by_id(&node.db, &node.boss)
        .unwrap()
        .unwrap();
    let from = |ip: &'static str, account: Option<crate::db::models::UserAccount>| {
        let db = node.db.clone();
        crate::audit::client::with_ip(ip.into(), async move {
            access::login_failed(&db, "szefowa", account.as_ref(), "wrong_password");
        })
    };
    from("203.0.113.9", Some(account)).await;
    from("203.0.113.10", None).await;
    let db = node.db.clone();
    // Many alike are one entry with their number.
    let set = |ip: &str, count: i64| {
        let sql = "UPDATE audit_log SET details = json_set(details, '$.count', ?2) \
                   WHERE ip_address = ?1 AND action = 'user.login_failed'";
        db.write()
            .unwrap()
            .execute(sql, rusqlite::params![ip, count])
            .unwrap();
    };
    set("203.0.113.9", 9);
    set("203.0.113.10", 9);
    node.minute(0).await;
    assert_eq!(node.known(), [], "a few mistakes are nothing");

    set("203.0.113.9", 40);
    set("203.0.113.10", 25);
    node.minute(1).await;
    let said: BTreeSet<_> = node.known().into_iter().map(|(text, ..)| text).collect();
    let expected = [
        "Ktoś próbuje się zalogować z adresu 203.0.113.10. Nieudanych prób w ciągu 20 minut: 25.",
        "Ktoś próbuje wejść na konto „szefowa”. Nieudanych prób w ciągu 20 minut: 40.",
    ];
    assert_eq!(said, expected.map(String::from).into());

    // Fewer attempts are still attempts.
    set("203.0.113.9", 1);
    node.minute(2).await;
    assert!(node
        .known()
        .iter()
        .any(|(text, _, lasts)| text.contains("szefowa") && *lasts));
    db.write()
        .unwrap()
        .execute(
            "UPDATE audit_log SET timestamp = datetime('now', '-21 minutes')",
            [],
        )
        .unwrap();
    node.minute(3).await;
    assert!(node.known().iter().all(|(_, _, lasts)| !lasts));
}

#[tokio::test]
async fn what_an_administrator_should_know_of_comes_from_the_log_once() {
    let mut node = fixture();
    let admin = crate::auth::ready_roles::ADMINISTRATOR.key;
    node.log(
        "iam.user.create",
        serde_json::json!({ "username": "ada", "role": admin }),
    );
    node.log(
        "iam.user.create",
        serde_json::json!({ "username": "jan", "role": "user" }),
    );
    node.log(
        "iam.user.role",
        serde_json::json!({ "username": "ewa", "role": { "from": "user", "to": admin } }),
    );
    node.log(
        "iam.user.second_factor_clear",
        serde_json::json!({ "username": "ola" }),
    );
    node.log(
        "takeout.start",
        serde_json::json!({ "folder": "/dane/wszystko" }),
    );
    node.minute(0).await;
    node.minute(1).await;
    let said: BTreeSet<_> = node.known().into_iter().map(|(text, ..)| text).collect();
    let expected = [
        "Konto „ada” dostało uprawnienia administratora. Nadano je z konta „szefowa”.",
        "Konto „ewa” dostało uprawnienia administratora. Nadano je z konta „szefowa”.",
        "Z konta „ola” zdjęto kod z telefonu. Zrobiono to z konta „szefowa”.",
        "Z konta „szefowa” uruchomiono zabranie wszystkich danych do katalogu „/dane/wszystko”.",
    ];
    assert_eq!(said, expected.map(String::from).into());
    assert_eq!(node.known().len(), 4);
}

#[tokio::test]
async fn one_node_tells_of_the_one_that_is_gone() {
    let mut node = fixture();
    let trust = |id: &str, name: &str| {
        repository::add_trusted_node(&node.db, id, "ab", name, "test", None).unwrap();
    };
    trust("node-c", "opisowy");
    for minute in 0..5 {
        node.watcher.look(START + minute * MINUTE_MS).unwrap();
    }
    assert_eq!(node.known(), [], "it may be starting again");
    node.minute(5).await;
    assert_eq!(node.known()[0].0, "Nie ma łączności z serwerem „opisowy”.");
}

#[test]
fn a_part_that_could_not_be_looked_at_keeps_what_is_known() {
    let mut node = fixture();
    let open: HashSet<String> = ["service_down:1", "node_lost:x", "of_the_future:1"]
        .map(String::from)
        .into();
    let seen = watch::Seen {
        unknown: HashSet::from([Kind::ServiceDown]),
        ..Default::default()
    };
    let changes = node.watcher.settle(seen, open, START);
    let ends: BTreeSet<_> = changes.ends.into_iter().collect();
    assert_eq!(
        ends,
        ["node_lost:x", "of_the_future:1"].map(String::from).into()
    );
}

#[test]
fn the_list_of_who_is_told_is_checked_and_hides_the_addresses_of_programs() {
    let node = fixture();
    let put = |address: &str, about: &[About], instead_of: Option<&str>| {
        let recipient = Recipient {
            address: address.into(),
            about: about.to_vec(),
            language: "xx".into(),
        };
        recipients::put(&node.db, recipient, instead_of, &node.boss, NODE)
            .map_err(|e| e.to_string())
    };
    assert_eq!(put("anna", ALL, None), Err("alerts_address".into()));
    assert_eq!(
        put("http://example.com/x", ALL, None),
        Err("alerts_web_address".into())
    );
    assert_eq!(
        put("https://10.0.0.5/x", ALL, None),
        Err("alerts_web_address".into())
    );
    assert_eq!(
        put("anna@szpital.pl", &[], None),
        Err("alerts_nothing_chosen".into())
    );

    put(" anna@szpital.pl ", &[About::Flows, About::Flows], None).unwrap();
    put("https://dyzur.example.com/hook/tajne-1", ALL, None).unwrap();
    let list = recipients::list(&node.db).unwrap();
    assert_eq!(list[0].about, [About::Flows]);
    assert_eq!(list[0].language, "en");
    let shown = recipients::shown(&list[1].address);
    assert_eq!(shown, "https://dyzur.example.com/…");

    // The screen knows only what is shown: the rest of the address stays.
    put(&shown, &[About::Nodes], Some(&shown)).unwrap();
    let list = recipients::list(&node.db).unwrap();
    assert_eq!(
        (list.len(), list[1].address.as_str()),
        (2, "https://dyzur.example.com/hook/tajne-1")
    );
    assert_eq!(list[1].about, [About::Nodes]);
    put("ewa@szpital.pl", ALL, Some("anna@szpital.pl")).unwrap();
    recipients::remove(&node.db, &shown, &node.boss, NODE).unwrap();
    let list = recipients::list(&node.db).unwrap();
    assert_eq!(
        (list.len(), list[0].address.as_str()),
        (1, "ewa@szpital.pl")
    );

    let secrets: i64 = node
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_log WHERE resource LIKE '%tajne-1%' OR details LIKE '%tajne-1%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(secrets, 0);
}

#[test]
fn a_long_subject_ends_with_a_whole_sentence_or_word() {
    let mut line = store::Line {
        alert: 1,
        kind: Kind::ScheduleSkipped,
        params: [
            ("name", "Nocne pobranie wyników"),
            ("planned_ms", "1766624160000"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into(),
        began_at_ms: 0,
        ended_at_ms: None,
        of_the_end: false,
    };
    let clock = words::Clock::in_zone(chrono_tz::Tz::UTC);
    let said = |line: &store::Line| {
        words::letter("pl", "serwer-cmc", std::slice::from_ref(line), clock).subject
    };

    let sentence = said(&line);
    assert!(
        sentence.contains("nie ruszyło, choć miało ruszyć"),
        "{sentence}"
    );
    assert!(!sentence.contains("Poprzednie"), "{sentence}");

    line.params.insert("name".into(), "Pobranie ".repeat(30));
    let word = said(&line);
    assert!(word.ends_with("Pobranie…"), "{word}");
}

#[test]
fn every_language_says_everything_with_the_same_names() {
    let names = |text: &str| -> BTreeSet<String> {
        text.split('{')
            .skip(1)
            .filter_map(|part| part.split_once('}'))
            .map(|(n, _)| n.into())
            .collect()
    };
    let texts = words::all_texts();
    let polish = &texts["pl"];
    for kind in Kind::ALL {
        let both = polish[kind.as_str()].as_array().unwrap();
        assert_eq!(both.len(), if kind.is_event() { 1 } else { 2 }, "{kind:?}");
        assert_eq!(Kind::parse(kind.as_str()), Some(kind));
    }
    for (language, said) in texts {
        let keys: BTreeSet<_> = said.keys().collect();
        assert_eq!(keys, polish.keys().collect(), "{language}");
        for (key, text) in said {
            let all = |text: &serde_json::Value| -> Vec<BTreeSet<String>> {
                match text.as_array() {
                    Some(both) => both
                        .iter()
                        .map(|one| names(one.as_str().unwrap()))
                        .collect(),
                    None => vec![names(text.as_str().unwrap())],
                }
            };
            assert_eq!(all(text), all(&polish[key]), "{language}: {key}");
        }
    }
    assert_eq!(texts.len(), repository::SUPPORTED_USER_LANGUAGES.len());
}
