// =============================================================================
// File: tests/traffic_stats_pg_chaos.rs - the shared statistics history while the server is away
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md section 4 (S2p): the server is cut
// off by toxiproxy while the node goes on writing its file. The attempt to ship
// is an alarm, the rows wait in the file, and when the server is back all of
// them are in the database, each once.
//
//   scripts/bus-bridge-gates.sh          (BRIDGE_PROTOCOLS=postgres BRIDGE_STAGES=chaos)
// =============================================================================

#[path = "bridges/common.rs"]
mod common;
#[path = "bridges/pg.rs"]
mod pg;
#[path = "bridges/traffic_stats.rs"]
mod stats;

use tentaflow_core::metrics::traffic::query::MINUTE_MS;
use tentaflow_core::metrics::traffic::store::now_ms;

use common::Toxiproxy;
use stats::{dump_minute, node, rows_in, shipper, ORG};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL and the toxiproxy of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_server_that_is_away_loses_no_row() {
    let proxy = Toxiproxy::postgres(std::env::var("TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API").ok());
    proxy.clear().await;
    let dir = tempfile::tempdir().unwrap();
    let schema = pg::unique_schema();
    let now = now_ms();
    let base = now.div_euclid(MINUTE_MS) * MINUTE_MS - 40 * MINUTE_MS;

    let store = node(&dir, "node-a");
    let mut shipper = shipper(&store, pg::proxy_addr(), &schema);
    for m in 0..5 {
        dump_minute(&store, base + m * MINUTE_MS, 2);
    }
    shipper
        .ship_once(now)
        .await
        .expect("the first minutes go in");

    // The server goes away while the node goes on writing its file.
    proxy.enable(false).await;
    for m in 5..17 {
        dump_minute(&store, base + m * MINUTE_MS, 2);
    }
    let failed = shipper.ship_once(now_ms()).await;
    assert!(
        failed.is_err(),
        "nothing can be shipped while the server is away"
    );
    let state = shipper.status().snapshot();
    let alarm = state
        .alarms
        .first()
        .expect("an alarm while the server is away");
    assert_eq!(alarm.class, "transient");
    assert_eq!(state.backlog_minute_rows, 3 * 12);

    proxy.enable(true).await;
    let round = shipper
        .ship_once(now_ms())
        .await
        .expect("the server is back");
    assert_eq!(round.sent, 3 * 12);
    let state = shipper.status().snapshot();
    assert!(
        state.alarms.is_empty(),
        "the alarm is gone: {:?}",
        state.alarms
    );
    assert_eq!(state.backlog_minute_rows, 0);

    let admin = pg::admin().await;
    assert_eq!(
        rows_in(&admin, &schema, "traffic_stats_minute").await,
        3 * 17
    );
    // Every minute is there once, in order and complete.
    let distinct = pg::scalar(
        &admin,
        &format!(
            "SELECT count(DISTINCT bucket_ms) FROM \"{schema}\".\"traffic_stats_minute\" WHERE org_id = '{ORG}'"
        ),
    )
    .await;
    assert_eq!(distinct, 17);
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
    proxy.clear().await;
}
