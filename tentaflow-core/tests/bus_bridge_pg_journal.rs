// =============================================================================
// File: tests/bus_bridge_pg_journal.rs - the PostgreSQL message journal on a real server
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md sections 3.9 to 3.13 and 4.2
// (D2): the idempotent batch, the partitions the maintenance keeps (two nodes
// at once, a row that landed in the DEFAULT partition) and the retention; and
// what is wrong is said: a row the database refuses is kept as metadata, a row
// of a day without a partition waits (the alarm `partition_missing`), a
// maintenance that fails raises `journal_maintenance_failed`.
//
//   scripts/bus-bridge-gates.sh          (BRIDGE_PROTOCOLS=postgres starts the
//                                         `postgres` profile of tests/bridges/docker-compose.yml)
//
// or by hand, with the environment of tests/bus_bridge_pg.rs:
//   cargo test -p tentaflow-core --test bus_bridge_pg_journal -- --ignored
// =============================================================================

#[path = "bridges/pg.rs"]
mod pg;

use chrono::{Duration as Days, NaiveDate, Utc};
use tentaflow_core::bus::bridge::driver::{BridgeDriver, DriverSpec, PlaceState, SendOutcome};
use tentaflow_core::bus::bridge::journal::browse::{self, PgBrowser, Query};
use tentaflow_core::bus::bridge::journal::postgres::{external_script, PostgresDriver};
use tentaflow_core::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret};

const TABLE: &str = "message_log";

async fn open(schema: &str, retention_days: u32) -> PostgresDriver {
    open_spec(
        pg::spec(pg::server_addr(), schema, TABLE, retention_days),
        retention_days,
    )
    .await
}

async fn open_spec(spec: DriverSpec, retention_days: u32) -> PostgresDriver {
    let settings = pg::settings_of(&spec);
    PostgresDriver::open(
        &spec,
        settings.postgres.clone().expect("postgres settings"),
        retention_days,
        true,
    )
    .await
    .unwrap_or_else(|e| panic!("open the journal: {e}"))
}

async fn drop_schema(schema: &str) {
    let admin = pg::admin().await;
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

fn partition(day: NaiveDate) -> String {
    format!("{TABLE}_p{}", day.format("%Y%m%d"))
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_same_batch_twice_leaves_the_same_rows() {
    let schema = pg::unique_schema();
    let driver = open(&schema, 30).await;
    let now = pg::now_ms();
    let batch = || {
        (0..20u64)
            .map(|n| pg::message(n, now + n as i64, br#"{"id":1}"#))
            .collect::<Vec<_>>()
    };

    let first = driver.send(&pg::route(), batch()).await.expect("first");
    let second = driver.send(&pg::route(), batch()).await.expect("second");

    assert!(first
        .iter()
        .chain(&second)
        .all(|o| *o == SendOutcome::Delivered));
    let admin = pg::admin().await;
    assert_eq!(
        pg::scalar(
            &admin,
            &format!("SELECT count(*) FROM \"{schema}\".\"{TABLE}\"")
        )
        .await,
        20,
        "a repeated record is the same row"
    );
    assert_eq!(driver.take_deduplicated(&pg::route()), 20);
    driver.close().await;
    drop_schema(&schema).await;
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn two_nodes_maintaining_at_once_leave_one_set_of_partitions() {
    let schema = pg::unique_schema();
    // Two nodes open the same journal at the same moment: each runs the first
    // maintenance, under the advisory lock.
    let (a, b) = tokio::join!(open(&schema, 30), open(&schema, 30));
    let admin = pg::admin().await;
    let count = || {
        format!(
            "SELECT count(*) FROM pg_inherits i JOIN pg_class p ON p.oid = i.inhparent \
             JOIN pg_namespace n ON n.oid = p.relnamespace \
             WHERE n.nspname = '{schema}' AND p.relname = '{TABLE}'"
        )
    };
    let before = pg::scalar(&admin, &count()).await;
    // The default partition and today plus three days ahead.
    assert_eq!(before, 5, "the DEFAULT partition and four days");

    let mut runs = Vec::new();
    for _ in 0..4 {
        runs.push(a.maintain_now());
        runs.push(b.maintain_now());
    }
    let results = futures::future::join_all(runs).await;
    for result in &results {
        assert!(result.is_ok(), "a run failed: {result:?}");
    }
    assert!(
        results.iter().any(|r| matches!(r, Ok(true))),
        "someone did the work"
    );
    assert_eq!(pg::scalar(&admin, &count()).await, before);
    a.close().await;
    b.close().await;
    drop_schema(&schema).await;
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_row_in_the_default_partition_moves_to_its_day() {
    let schema = pg::unique_schema();
    let driver = open(&schema, 30).await;
    let admin = pg::admin().await;
    let day = Utc::now().date_naive() + Days::days(3);
    // The partition of that day is gone: the record lands in DEFAULT.
    pg::exec(
        &admin,
        &format!("DROP TABLE \"{schema}\".\"{}\"", partition(day)),
    )
    .await;
    let at = day
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();
    let sent = driver
        .send(&pg::route(), vec![pg::message(1, at, b"{}")])
        .await
        .expect("send");
    assert_eq!(sent, vec![SendOutcome::Delivered]);
    let in_default = format!("SELECT count(*) FROM ONLY \"{schema}\".\"{TABLE}_default\"");
    assert_eq!(pg::scalar(&admin, &in_default).await, 1);

    driver.maintain_now().await.expect("maintenance");

    assert_eq!(
        pg::scalar(&admin, &in_default).await,
        0,
        "DEFAULT is empty again"
    );
    assert_eq!(
        pg::scalar(
            &admin,
            &format!(
                "SELECT count(*) FROM ONLY \"{schema}\".\"{}\"",
                partition(day)
            )
        )
        .await,
        1,
        "the row is in the partition of its day"
    );
    driver.close().await;
    drop_schema(&schema).await;
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_retention_drops_only_the_partitions_older_than_the_setting() {
    let schema = pg::unique_schema();
    let driver = open(&schema, 7).await;
    let admin = pg::admin().await;
    let today = Utc::now().date_naive();
    let old = today - Days::days(20);
    let recent = today - Days::days(3);
    for day in [old, recent] {
        pg::exec(
            &admin,
            &format!(
                "CREATE TABLE \"{schema}\".\"{}\" PARTITION OF \"{schema}\".\"{TABLE}\" \
                 FOR VALUES FROM ('{day} 00:00:00+00') TO ('{} 00:00:00+00')",
                partition(day),
                day + Days::days(1)
            ),
        )
        .await;
    }
    let at = |day: NaiveDate| {
        day.and_hms_opt(1, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    };
    driver
        .send(
            &pg::route(),
            vec![
                pg::message(1, at(old), b"{}"),
                pg::message(2, at(recent), b"{}"),
            ],
        )
        .await
        .expect("send");
    assert_eq!(
        pg::scalar(
            &admin,
            &format!("SELECT count(*) FROM \"{schema}\".\"{TABLE}\"")
        )
        .await,
        2
    );

    driver.maintain_now().await.expect("maintenance");

    assert_eq!(
        pg::scalar(
            &admin,
            &format!(
                "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = '{schema}' AND c.relname = '{}'",
                partition(old)
            )
        )
        .await,
        0,
        "the old day is dropped"
    );
    assert_eq!(
        pg::scalar(
            &admin,
            &format!("SELECT count(*) FROM \"{schema}\".\"{TABLE}\"")
        )
        .await,
        1,
        "the recent day stays"
    );
    driver.close().await;
    drop_schema(&schema).await;
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_row_the_database_refuses_is_kept_as_metadata_and_the_json_view_still_reads() {
    let schema = pg::unique_schema();
    let driver = open(&schema, 30).await;
    let admin = pg::admin().await;
    // The database refuses a payload of 100 bytes or more.
    pg::exec(
        &admin,
        &format!("ALTER TABLE \"{schema}\".\"{TABLE}\" ADD CONSTRAINT small CHECK (octet_length(payload) < 100)"),
    )
    .await;
    let now = pg::now_ms();
    let big = format!(r#"{{"blob":"{}"}}"#, "x".repeat(150));
    // A schema of version 1, whose view knows no row of the state `full`: the
    // maintenance brings it up to date.
    pg::exec(
        &admin,
        &format!(
            "CREATE OR REPLACE VIEW \"{schema}\".\"{TABLE}_json\" AS SELECT *, \
             CASE WHEN payload_state = 'masked' AND payload IS NOT NULL \
             THEN convert_from(payload, 'UTF8')::jsonb END AS payload_json \
             FROM \"{schema}\".\"{TABLE}\" WHERE content_type LIKE '%json%'; \
             DELETE FROM \"{schema}\".schema_version; \
             INSERT INTO \"{schema}\".schema_version (version) VALUES (1)"
        ),
    )
    .await;
    driver.maintain_now().await.expect("maintenance");
    // A record a confirmed route stores as it is (`full`).
    let mut full = pg::json_message(4, now + 3, br#"{"id":4}"#, 1 << 20);
    full.record.as_mut().expect("a journal record").unconcealed = true;
    let batch = vec![
        full,
        pg::json_message(1, now, br#"{"id":1}"#, 1 << 20),
        pg::json_message(2, now + 1, big.as_bytes(), 1 << 20),
        // Cut at 5 bytes: `{"id"` is no JSON.
        pg::json_message(3, now + 2, br#"{"id":123456}"#, 5),
    ];

    let outcomes = driver.send(&pg::route(), batch).await.expect("send");

    assert!(
        outcomes.iter().all(|o| *o == SendOutcome::Delivered),
        "one bad record holds nothing back: {outcomes:?}"
    );
    assert_eq!(driver.take_degraded(&pg::route()), 1);
    let rows =
        |filter: &str| format!("SELECT count(*) FROM \"{schema}\".\"{TABLE}\" WHERE {filter}");
    assert_eq!(
        pg::scalar(
            &admin,
            &rows("msg_offset = 2 AND payload_state = 'omitted_error' AND payload IS NULL")
        )
        .await,
        1,
        "the refused row keeps its metadata only"
    );
    assert_eq!(
        pg::scalar(
            &admin,
            &rows("msg_offset = 3 AND payload_state = 'truncated'")
        )
        .await,
        1
    );
    // Rows that are cut or without content do not break the view.
    let view = format!("\"{schema}\".\"{TABLE}_json\"");
    assert_eq!(
        pg::scalar(&admin, &format!("SELECT count(*) FROM {view}")).await,
        4
    );
    assert_eq!(
        pg::scalar(&admin, &format!("SELECT count(payload_json) FROM {view}")).await,
        2,
        "the masked and the full row have a JSON document"
    );
    assert_eq!(
        pg::scalar(&admin, &rows("msg_offset = 4 AND payload_state = 'full'")).await,
        1
    );
    driver.close().await;
    drop_schema(&schema).await;
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_row_of_a_day_without_a_partition_waits_and_raises_the_alarm_in_an_external_journal() {
    let schema = pg::unique_schema();
    let admin = pg::admin().await;
    // The administrator's script, and no DEFAULT partition: a row of a day no
    // partition covers is refused with 23514.
    let today = Utc::now().date_naive();
    pg::exec(
        &admin,
        &external_script(&schema, TABLE, &pg::user(), today).expect("script"),
    )
    .await;
    pg::exec(
        &admin,
        &format!("DROP TABLE \"{schema}\".\"{TABLE}_default\""),
    )
    .await;
    let spec = pg::spec_as(
        pg::server_addr(),
        &schema,
        TABLE,
        30,
        "external",
        &pg::user(),
        &pg::password(),
    );
    let driver = open_spec(spec, 30).await;
    assert!(driver.route_fault(&pg::route()).is_none());
    let day = today + Days::days(10);
    let at = day
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_millis();

    let waiting = driver
        .send(&pg::route(), vec![pg::message(1, at, b"{}")])
        .await
        .expect_err("the row has no partition");

    // Not a bad record: not split, not refused, and the route says why.
    assert_eq!(waiting.code, "partition_missing");
    assert_eq!(driver.take_degraded(&pg::route()), 0);
    let alarm = driver.route_fault(&pg::route()).expect("the alarm");
    assert_eq!(alarm.code, "partition_missing");
    let count = format!("SELECT count(*) FROM \"{schema}\".\"{TABLE}\"");
    assert_eq!(pg::scalar(&admin, &count).await, 0);

    pg::exec(
        &admin,
        &format!(
            "CREATE TABLE \"{schema}\".\"{}\" PARTITION OF \"{schema}\".\"{TABLE}\" \
             FOR VALUES FROM ('{day} 00:00:00+00') TO ('{} 00:00:00+00')",
            partition(day),
            day + Days::days(1)
        ),
    )
    .await;
    let again = driver
        .send(&pg::route(), vec![pg::message(1, at, b"{}")])
        .await
        .expect("send again");

    assert_eq!(again, vec![SendOutcome::Delivered]);
    assert_eq!(pg::scalar(&admin, &count).await, 1);
    assert!(
        driver.route_fault(&pg::route()).is_none(),
        "the alarm goes with the first write"
    );
    driver.close().await;
    drop_schema(&schema).await;
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_maintenance_that_fails_raises_an_alarm_until_a_run_goes_through() {
    let schema = pg::unique_schema();
    let role = format!("tfr_{}", &schema[3..]);
    let admin = pg::admin().await;
    // A role that may use the schema but not create in it (what is left of
    // the minimal rights when the schema was made by the administrator).
    pg::exec(
        &admin,
        &format!(
            "CREATE ROLE \"{role}\" LOGIN PASSWORD 'rolepass'; \
             CREATE SCHEMA \"{schema}\"; \
             GRANT USAGE ON SCHEMA \"{schema}\" TO \"{role}\""
        ),
    )
    .await;
    let spec = pg::spec_as(
        pg::server_addr(),
        &schema,
        TABLE,
        30,
        "managed",
        &role,
        "rolepass",
    );
    let driver = open_spec(spec, 30).await;

    let alarm = driver
        .route_fault(&pg::route())
        .expect("the maintenance failed");
    assert_eq!(alarm.code, "journal_maintenance_failed");
    assert!(
        alarm.message.contains("error=permission_denied"),
        "{alarm:?}"
    );
    let notes = driver.take_audit();
    assert!(
        notes.iter().any(|n| n.action == "bus.log.maintenance"
            && n.details.contains("failed=schema:permission_denied")),
        "the failure is audited: {notes:?}"
    );

    // The right comes, the next run goes through and the alarm goes.
    pg::exec(
        &admin,
        &format!("GRANT CREATE ON SCHEMA \"{schema}\" TO \"{role}\""),
    )
    .await;
    assert!(driver.maintain_now().await.expect("maintenance"));
    assert!(driver.route_fault(&pg::route()).is_none());
    assert_eq!(
        driver.probe(&[pg::route()]).await[0].1,
        Ok(PlaceState::Exists),
        "the role owns the table it made"
    );

    // Writing is not enough for a managed journal: with the table in other
    // hands the test of the connection says the retention cannot work.
    pg::exec(
        &admin,
        &format!(
            "ALTER TABLE \"{schema}\".\"{TABLE}\" OWNER TO \"{}\"; \
             GRANT INSERT, SELECT ON \"{schema}\".\"{TABLE}\" TO \"{role}\"",
            pg::user()
        ),
    )
    .await;
    let probed = driver.probe(&[pg::route()]).await;
    assert_eq!(
        probed[0].1.as_ref().expect_err("no ownership").code,
        "maintenance_permission_denied"
    );
    driver.close().await;
    drop_schema(&schema).await;
    pg::exec(&admin, &format!("DROP ROLE IF EXISTS \"{role}\"")).await;
}

/// TB-08 #17: a role whose sessions run in `Europe/Warsaw` (an hour or two
/// ahead of UTC) makes the partitions of UTC days all the same, both the ones
/// of the first maintenance and the ones a later run makes for the rows the
/// DEFAULT partition took in: a message at 23:30 UTC lies in the partition of
/// its UTC day, not of the next local one, and every bound is a UTC midnight.
#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn partitions_are_utc_days_when_the_session_runs_in_another_time_zone() {
    use tentaflow_core::pg::{connect, PgConnectOptions};
    use tentaflow_protocol::environment::NodeEnvironment;

    let schema = pg::unique_schema();
    let role = format!("tfz_{}", &schema[3..]);
    let admin = pg::admin().await;
    pg::exec(
        &admin,
        &format!(
            "CREATE ROLE \"{role}\" LOGIN PASSWORD 'rolepass'; \
             ALTER ROLE \"{role}\" SET TimeZone TO 'Europe/Warsaw'; \
             CREATE SCHEMA \"{schema}\"; \
             GRANT USAGE, CREATE ON SCHEMA \"{schema}\" TO \"{role}\""
        ),
    )
    .await;
    let spec = pg::spec_as(
        pg::server_addr(),
        &schema,
        TABLE,
        30,
        "managed",
        &role,
        "rolepass",
    );
    // The sessions of the role do run in Warsaw, or the test proves nothing.
    let mut options = PgConnectOptions::new(
        spec.addresses.clone(),
        pg::database(),
        role.clone(),
        NodeEnvironment::Prod,
    );
    options.password = Some(BridgeSecret::new("rolepass".to_string()));
    options.tls = spec.tls.clone();
    let as_role = connect(&options).await.expect("connect as the role");
    let zone: String = as_role
        .client()
        .query_one("SHOW TimeZone", &[])
        .await
        .expect("show")
        .get(0);
    assert_eq!(zone, "Europe/Warsaw");
    drop(as_role);

    let driver = open_spec(spec, 30).await;
    let today = Utc::now().date_naive();
    let at = |day: NaiveDate, hour: u32, minute: u32| {
        day.and_hms_opt(hour, minute, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    };
    let (two_ago, yesterday, tomorrow) = (
        today - Days::days(2),
        today - Days::days(1),
        today + Days::days(1),
    );
    // Two days without a partition yet (they land in DEFAULT), and the evening
    // and the next morning of the partitions the journal made when it opened.
    let sent = driver
        .send(
            &pg::route(),
            vec![
                pg::message(1, at(two_ago, 23, 30), b"{}"),
                pg::message(2, at(yesterday, 0, 30), b"{}"),
                pg::message(3, at(today, 23, 30), b"{}"),
                pg::message(4, at(tomorrow, 0, 30), b"{}"),
            ],
        )
        .await
        .expect("send");
    assert!(
        sent.iter().all(|o| *o == SendOutcome::Delivered),
        "{sent:?}"
    );
    assert!(driver.maintain_now().await.expect("maintenance"));

    let rows = admin
        .client()
        .query(
            &format!(
                "SELECT m.msg_offset, c.relname::text FROM \"{schema}\".\"{TABLE}\" m \
                 JOIN pg_class c ON c.oid = m.tableoid ORDER BY m.msg_offset"
            ),
            &[],
        )
        .await
        .expect("where the rows are");
    let placed: Vec<(i64, String)> = rows.iter().map(|r| (r.get(0), r.get(1))).collect();
    assert_eq!(
        placed,
        [
            (1, partition(two_ago)),
            (2, partition(yesterday)),
            (3, partition(today)),
            (4, partition(tomorrow)),
        ]
    );

    // Every bound, read in UTC, is a midnight of the day the name says.
    pg::exec(&admin, "SET TimeZone TO 'UTC'").await;
    let bounds = admin
        .client()
        .query(
            "SELECT c.relname::text, pg_get_expr(c.relpartbound, c.oid) FROM pg_inherits i \
             JOIN pg_class c ON c.oid = i.inhrelid JOIN pg_class p ON p.oid = i.inhparent \
             JOIN pg_namespace n ON n.oid = p.relnamespace \
             WHERE n.nspname = $1 AND p.relname = $2 AND c.relname <> $3 ORDER BY 1",
            &[&schema, &TABLE, &format!("{TABLE}_default")],
        )
        .await
        .expect("the bounds");
    let days: Vec<NaiveDate> = (-2..=3).map(|n| today + Days::days(n)).collect();
    assert_eq!(
        bounds.len(),
        days.len(),
        "two days moved and four made ahead"
    );
    for (row, day) in bounds.iter().zip(&days) {
        let (name, bound): (String, String) = (row.get(0), row.get(1));
        assert_eq!(name, partition(*day));
        assert_eq!(
            bound,
            format!(
                "FOR VALUES FROM ('{} 00:00:00+00') TO ('{} 00:00:00+00')",
                day,
                *day + Days::days(1)
            ),
            "{name}"
        );
    }
    driver.close().await;
    drop_schema(&schema).await;
    pg::exec(
        &admin,
        &format!("DROP OWNED BY \"{role}\"; DROP ROLE IF EXISTS \"{role}\""),
    )
    .await;
}

/// The bridge as the browser of the journal reads it (TB-05 D3).
fn browse_config(schema: &str) -> BridgeConfig {
    let mut endpoint = pg::endpoint(schema, TABLE, 30, "managed");
    endpoint.insert(
        "hosts".to_string(),
        serde_json::json!([format!("{}:{}", pg::host_name(), pg::server_addr().port())]),
    );
    BridgeConfig {
        name: "journal".to_string(),
        kind: BridgeKind::MessageLog,
        environment: "dev".to_string(),
        endpoint,
        tls: serde_json::json!({"mode": "server", "ca_pem": pg::ca_pem()})
            .as_object()
            .cloned()
            .unwrap(),
        auth: pg::auth(&pg::user()),
        limits: None,
        routes: Vec::new(),
    }
}

fn browse_query(limit: usize) -> Query {
    Query {
        source_id: "inst-pg-test".to_string(),
        org_id: "org-default".to_string(),
        topics: vec!["orders".to_string()],
        topic: None,
        from_ms: 0,
        to_ms: pg::now_ms() + 3_600_000,
        partition: None,
        offset: None,
        correlation_id: None,
        key_hash: None,
        payload_state: None,
        limit,
        newer: false,
        cursor: None,
        with_payload: false,
    }
}

/// TB-05 D3 on a real server: the keyset pages walk the table without a gap or
/// a repeat in both directions, the filters of the statement are accepted by
/// PostgreSQL (typed parameters, the row-value comparison), and a statement
/// that runs longer than the limit of the session is stopped by the server.
#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_browser_pages_by_keyset_filters_and_stops_a_statement_that_takes_too_long() {
    let schema = pg::unique_schema();
    let driver = open(&schema, 30).await;
    let now = pg::now_ms();
    let batch: Vec<_> = (0..30u64)
        .map(|n| pg::message(n, now - 1_000 + n as i64, br#"{"id":1}"#))
        .collect();
    driver.send(&pg::route(), batch).await.expect("send");

    let mut secrets = std::collections::BTreeMap::new();
    secrets.insert("password".to_string(), BridgeSecret::new(pg::password()));
    let env = tentaflow_protocol::environment::NodeEnvironment::Dev;
    let browser = PgBrowser::connect(
        &browse_config(&schema),
        &secrets,
        env,
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap_or_else(|e| panic!("connect the browser: {e:?}"));
    let offsets = |page: &browse::Page| page.rows.iter().map(|f| f.row.offset).collect::<Vec<_>>();

    // Older pages of ten, each from the cursor of the last row of the one before.
    let mut q = browse_query(10);
    let first = browser.query(&q).await.expect("first page");
    assert_eq!(offsets(&first), (20..30).rev().collect::<Vec<_>>());
    assert!(first.more);
    q.cursor = Some(browse::cursor_of(&first.rows[9].row));
    let second = browser.query(&q).await.expect("second page");
    assert_eq!(offsets(&second), (10..20).rev().collect::<Vec<_>>());
    assert!(second.more);
    q.cursor = Some(browse::cursor_of(&second.rows[9].row));
    let third = browser.query(&q).await.expect("third page");
    assert_eq!(offsets(&third), (0..10).rev().collect::<Vec<_>>());
    assert!(!third.more, "the last page says so");

    // Newer from the row of offset 15: the ten just after it, newest first.
    let newer = Query {
        newer: true,
        cursor: Some(browse::cursor_of(&second.rows[4].row)),
        ..browse_query(10)
    };
    let back = browser.query(&newer).await.expect("newer page");
    assert_eq!(offsets(&back), (16..26).rev().collect::<Vec<_>>());
    assert!(back.more);

    // Filters.
    let by_offset = Query {
        offset: Some(7),
        topic: Some("orders".to_string()),
        partition: Some(0),
        ..browse_query(25)
    };
    assert_eq!(offsets(&browser.query(&by_offset).await.unwrap()), vec![7]);
    let nothing = Query {
        key_hash: Some(vec![9u8; 32]),
        ..browse_query(25)
    };
    assert!(browser.query(&nothing).await.unwrap().rows.is_empty());
    let other_org = Query {
        org_id: "another-org".to_string(),
        ..browse_query(25)
    };
    assert!(browser.query(&other_org).await.unwrap().rows.is_empty());
    let unlisted = Query {
        topics: vec!["invoices".to_string()],
        ..browse_query(25)
    };
    assert!(browser.query(&unlisted).await.unwrap().rows.is_empty());
    drop(browser);

    // The session of the browser carries its own `statement_timeout`.
    let quick = PgBrowser::connect(
        &browse_config(&schema),
        &secrets,
        env,
        std::time::Duration::from_millis(300),
    )
    .await
    .expect("connect the second browser");
    for (setting, wanted) in [
        ("statement_timeout", "300ms"),
        ("default_transaction_read_only", "on"),
    ] {
        let row = quick
            .connection()
            .client()
            .query_one(&format!("SHOW {setting}"), &[])
            .await
            .expect("show");
        assert_eq!(row.get::<_, String>(0), wanted, "{setting}");
    }
    let started = std::time::Instant::now();
    let slow = quick
        .connection()
        .timed(
            quick
                .connection()
                .client()
                .batch_execute("SELECT pg_sleep(5)"),
        )
        .await
        .expect_err("the server stops the statement");
    assert_eq!(slow.code, "timeout", "{slow:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1_500),
        "stopped by the server's limit, before the client's own guard: {:?}",
        started.elapsed()
    );
    drop(quick);
    driver.close().await;
    drop_schema(&schema).await;
}
