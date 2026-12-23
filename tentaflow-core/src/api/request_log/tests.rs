// =============================================================================
// File: api/request_log/tests.rs
// =============================================================================

use std::convert::Infallible;
use std::path::Path;
use std::time::Duration;

use http_body_util::{BodyExt, Full, StreamBody};
use tentaflow_protocol::request_log::{RequestLogResult, RequestLogRoute};

use super::plan::{Place, Question, Search};
use super::*;
use crate::db::repository;
use crate::metrics::traffic::{PgBridgeRef, StatsStorage};

fn db() -> DbPool {
    crate::db::init(Path::new(":memory:")).unwrap()
}

fn a_log(dir: &Path) -> Arc<RequestLog> {
    let log = RequestLog::open(&db(), dir.join(file::FILE_NAME), "n1", None).unwrap();
    Arc::new(log)
}

fn request(method: &str, address: &str) -> Request<()> {
    let request = Request::builder().method(method).uri(address);
    request.body(()).unwrap()
}

fn body(body: impl Body<Data = Bytes, Error = Infallible> + Send + 'static) -> AnswerBody {
    let never = |e: Infallible| -> Box<dyn std::error::Error + Send + Sync> { match e {} };
    AnswerBody::new(body.map_err(never))
}

/// What the file has, newest first, once all that was put is written.
fn kept(log: &RequestLog) -> Vec<Row> {
    log.file.flush();
    let all = Question::default().page("", None, 100);
    log.file.page(&all).unwrap()
}

#[tokio::test]
async fn a_request_is_written_when_its_answer_ended_and_without_what_was_said() {
    let dir = tempfile::tempdir().unwrap();
    let log = a_log(dir.path());
    let key = crate::db::models::DbApiKey {
        id: 1,
        uid: "k1".into(),
        key_verifier: "v".into(),
        key_prefix: "tf_".into(),
        name: "Portal".into(),
        key_type: "user".into(),
        subject_id: Some("ewa".into()),
        rate_limit_rps: 10,
        is_active: true,
        created_at: String::new(),
        last_used_at: None,
    };
    let asked = request("POST", "/v1/chat/completions?api_key=SECRET");
    let entry = begin_in(&log, &asked, "10.0.0.7");
    let (mut say, words) = futures::channel::mpsc::channel(4);
    let answer = recorded(entry, async {
        sent_with_key(&key);
        Ok::<_, ()>(Response::new(body(StreamBody::new(words))))
    });
    let answer = answer.await.unwrap();
    let word = Frame::data(Bytes::from("SECRET answer"));
    say.try_send(Ok(word)).unwrap();
    assert_eq!(kept(&log), [], "the model is still speaking");
    drop(say);
    answer.into_body().collect().await.unwrap();

    let written = kept(&log);
    let [row] = written.as_slice() else {
        panic!("{written:?}");
    };
    let seen = (&*row.method, &*row.route, &*row.path, row.status);
    let chat = "/v1/chat/completions";
    assert_eq!(seen, ("POST", chat, chat, 200));
    assert_eq!(row.ip.as_deref(), Some("10.0.0.7"));
    assert_eq!(row.key_name.as_deref(), Some("Portal"));
    assert_eq!(row.user_id.as_deref(), Some("ewa"));
    assert!(!format!("{row:?}").contains("SECRET"));
}

#[tokio::test]
async fn a_refused_request_and_one_the_client_gave_up_are_written_too() {
    let dir = tempfile::tempdir().unwrap();
    let log = a_log(dir.path());
    let refused = begin_in(&log, &request("GET", "/v1/models"), "10.0.0.7");
    let answer = recorded(refused, async {
        let body = body(Full::new(Bytes::from("no key")));
        Ok::<_, ()>(Response::builder().status(401).body(body).unwrap())
    });
    drop(answer.await.unwrap());
    assert_eq!(kept(&log)[0].status, 401);
    assert_eq!(kept(&log)[0].key_name, None);

    let slow = begin_in(&log, &request("GET", "/api/addons/crm/oauth/login"), "");
    let answer = recorded(slow, async {
        sent_by_person("ewa");
        std::future::pending::<Result<Response<AnswerBody>, ()>>().await
    });
    let gave_up = tokio::time::timeout(Duration::from_millis(20), answer).await;
    assert!(gave_up.is_err());
    let row = &kept(&log)[0];
    assert_eq!((row.status, row.user_id.as_deref()), (LEFT, Some("ewa")));

    assert!(begin_in(&log, &request("GET", "/js/app.js"), "").is_none());
}

fn row(time_ms: i64, id: &str, path: &str, status: u16) -> Row {
    Row {
        time_ms,
        id: id.into(),
        method: "GET".into(),
        route: path.into(),
        path: path.into(),
        status,
        duration_ms: 5,
        ip: Some("10.0.0.7".into()),
        user_id: None,
        key_name: None,
    }
}

#[test]
fn a_full_queue_stops_nobody_and_what_was_lost_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    // The disk takes nothing: a file stands where the directory should be.
    let blocked = dir.path().join("data");
    std::fs::write(&blocked, "").unwrap();
    let log = file::RequestFile::with_queue(10, blocked.join(file::FILE_NAME), || None).unwrap();
    let put = |n: i64| log.put(row(n, &format!("r{n}"), "/v1/models", 200));
    put(0);
    // The first one is taken and cannot be written; ten more find room.
    std::thread::sleep(Duration::from_millis(500));
    (1..100).for_each(put);
    std::fs::remove_file(&blocked).unwrap();

    let expected = (11, 89, Some(11));
    let mut seen = None;
    let counted = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        log.flush();
        let now = log.totals().ok();
        seen = now.map(|now| (now.rows, now.lost, now.lost_since_ms));
        seen == Some(expected)
    });
    assert!(counted, "{seen:?}");
}

#[test]
fn old_requests_go_and_so_does_the_count_of_the_lost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file::FILE_NAME);
    let first = file::RequestFile::open(path.clone(), || None).unwrap();
    for (time, id) in [(1_000, "a"), (2_000, "b"), (3_000, "c")] {
        first.put(row(time, id, "/v1/models", 200));
    }
    first.flush();
    drop(first);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO numbers VALUES ('lost', 7), ('lost_since_ms', 900), ('lost_last_ms', 1500);",
    )
    .unwrap();

    // It cleans when it starts.
    let log = file::RequestFile::open(path, || Some(2_000)).unwrap();
    let cleaned = (0..200).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        log.totals().is_ok_and(|now| (now.rows, now.lost) == (2, 0))
    });
    assert!(cleaned, "{:?}", log.totals());
    log.moved(&log.oldest(1).unwrap()).unwrap();
    assert_eq!(log.totals().unwrap().rows, 1, "moved to the database");
    assert_eq!(log.oldest(9).unwrap()[0].id, "c");
}

fn found() -> Vec<Row> {
    let mut rows = vec![
        row(1_000, "a", "/v1/models", 200),
        row(2_000, "b", "/v1/bus/topics/orders_2/records", 403),
        row(2_000, "c", "/v1/bus/topics/orders/records", 500),
        row(3_000, "d", "/v1/audio/speech/stream", 200),
        row(4_000, "e", "/v1/models", 429),
    ];
    rows[1].route = "/v1/bus/topics/:topic/records".into();
    rows[2].route = rows[1].route.clone();
    rows[2].method = "POST".into();
    rows[0].user_id = Some("ewa".into());
    rows[3].key_name = Some("Żuraw".into());
    rows[4].ip = Some("192.168.1.9".into());
    rows
}

/// The questions of the screen, and the requests that answer them.
fn questions() -> Vec<(Question, Option<Place>, &'static str)> {
    let search = |text: &str| Search {
        text: text.into(),
        ..Default::default()
    };
    let of = |search| Question {
        search: Some(search),
        ..Default::default()
    };
    let ended = |result| Question {
        result: Some(result),
        ..Default::default()
    };
    let route = |method: Option<&str>, start: &str| Search {
        routes: vec![RequestLogRoute {
            method: method.map(String::from),
            start: start.into(),
        }],
        ..search("no such text")
    };
    let after = |time_ms, id: &str| {
        Some(Place {
            time_ms,
            id: id.into(),
        })
    };
    let records = "/v1/bus/topics/:topic/records";
    let between = Question {
        from_ms: Some(2_000),
        to_ms: Some(3_000),
        ..Default::default()
    };
    vec![
        (Question::default(), None, "edcba"),
        (Question::default(), after(2_000, "c"), "ba"),
        (between, None, "dcb"),
        (ended(RequestLogResult::Ok), None, "da"),
        (ended(RequestLogResult::Refused), None, "eb"),
        (ended(RequestLogResult::Failed), None, "c"),
        (of(search("ORDERS_")), None, "b"),
        (of(search("192.168")), None, "e"),
        (of(search("50%")), None, ""),
        (of(route(Some("POST"), records)), None, "c"),
        (of(route(None, records)), None, "cb"),
        (of(route(None, "/v1/audio/")), None, "d"),
        (of(route(None, "/v1/audio")), None, ""),
        (
            of(Search {
                people: vec!["ewa".into()],
                keys: vec!["Żuraw".into()],
                ..search("no such text")
            }),
            None,
            "da",
        ),
    ]
}

#[test]
fn the_file_answers_the_questions_of_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing is cleaned: the rows are from 1970.
    let file = file::RequestFile::open(dir.path().join(file::FILE_NAME), || None).unwrap();
    found().into_iter().for_each(|row| file.put(row));
    file.flush();
    for (question, before, ids) in questions() {
        let page = file.page(&question.page("", before.as_ref(), 10));
        let page: String = page.unwrap().into_iter().map(|row| row.id).collect();
        assert_eq!(page, ids, "{question:?}");
        if before.is_none() {
            let count = file.count(&question.count(3)).unwrap();
            assert_eq!(count, ids.len().min(3) as u64, "{question:?}");
        }
    }
}

#[test]
fn the_settings_are_checked_and_the_log_says_who_changed_them() {
    let db = db();
    let by = repository::create_user_account(&db, "szefowa", "h", "Szefowa", "").unwrap();
    let first = Settings::load(&db).unwrap();
    assert_eq!((first.keep_days, first.goes_to()), (90, None));

    let database = PgBridgeRef {
        instance_id: "bus".into(),
        org_id: "org".into(),
        bridge_id: "journal".into(),
    };
    let there = Settings {
        keep_days: 180,
        storage: StatsStorage::Postgres,
        database: Some(database.clone()),
    };
    for wrong in [
        Settings {
            keep_days: 0,
            ..there.clone()
        },
        Settings {
            database: None,
            ..there.clone()
        },
    ] {
        assert!(wrong.save(&db, &by, "n1").is_err(), "{wrong:?}");
    }
    there.save(&db, &by, "n1").unwrap();
    there.save(&db, &by, "n1").unwrap();
    assert_eq!(Settings::load(&db).unwrap().goes_to(), Some(&database));

    let conn = db.read().unwrap();
    let details: Vec<String> = conn
        .prepare("SELECT details FROM audit_log WHERE action = 'api.requests.keep'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(details.len(), 1, "once: nothing changed the second time");
    let details: serde_json::Value = serde_json::from_str(&details[0]).unwrap();
    assert_eq!(details["keep_days"], 180);
}

#[tokio::test]
#[ignore = "needs a PostgreSQL server: TENTAFLOW_API_REQUESTS_TEST_PG=127.0.0.1:port, user and database tf, password tfpass"]
async fn the_database_answers_the_same_questions() {
    let addr = std::env::var("TENTAFLOW_API_REQUESTS_TEST_PG").expect("the address of the server");
    let schema = format!("api_requests_{}", uuid::Uuid::new_v4().simple());
    let server = crate::s3::index::tests::Server {
        addr: addr.parse().unwrap(),
        schema,
    };
    let database = pg::Database::new(Arc::new(server), "n1".into());
    let bridge = PgBridgeRef {
        instance_id: "bus".into(),
        org_id: "org".into(),
        bridge_id: "journal".into(),
    };
    database.try_out(&bridge).await.unwrap();
    // A batch sent twice, as after a node that stopped in between.
    for _ in 0..2 {
        database.put(&bridge, &found()).await.unwrap();
    }
    for (question, before, ids) in questions() {
        let sql = question.page(", node_id", before.as_ref(), 10);
        let page = database.page(&bridge, &sql).await.unwrap();
        assert!(page.iter().all(|kept| kept.node_id == "n1"));
        let page: String = page.into_iter().map(|kept| kept.row.id).collect();
        assert_eq!(page, ids, "{question:?}");
        if before.is_none() {
            let count = database.count(&bridge, &question.count(3)).await.unwrap();
            assert_eq!(count, ids.len().min(3) as u64, "{question:?}");
        }
    }
    assert_eq!(database.size(&bridge).await.unwrap().0, 5);
    while database.clean(&bridge, 3_000, 1).await.unwrap() {}
    assert_eq!(database.size(&bridge).await.unwrap().0, 2);
}
