// =============================================================================
// File: tests/bus_bridge_pg_journal.rs - the PostgreSQL message journal on a real server
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md sections 3.9 to 3.13 and 4.2
// (D2): the idempotent batch, the partitions the maintenance keeps (two nodes
// at once, a row that landed in the DEFAULT partition) and the retention.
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
use tentaflow_core::bus::bridge::driver::{BridgeDriver, SendOutcome};
use tentaflow_core::bus::bridge::journal::postgres::PostgresDriver;

const TABLE: &str = "message_log";

async fn open(schema: &str, retention_days: u32) -> PostgresDriver {
    let spec = pg::spec(pg::server_addr(), schema, TABLE, retention_days);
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
