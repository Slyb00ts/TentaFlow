// =============================================================================
// File: tests/bus_bridge_pg_chaos.rs - the PostgreSQL journal while the server is away
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md section 4.2 (D2): the server
// is cut off by toxiproxy for 30 seconds in the middle of 10 000 publishes.
// The backlog of the bridge grows meanwhile and nothing is lost: afterwards
// the journal holds every record once.
//
//   scripts/bus-bridge-gates.sh          (BRIDGE_PROTOCOLS=postgres BRIDGE_STAGES=chaos)
// =============================================================================

#[path = "bridges/common.rs"]
mod common;
#[path = "bridges/pg.rs"]
mod pg;

use std::time::{Duration, Instant};

use common::{Bridge, BridgeDef, Rig, RouteDef, Toxiproxy};

const TOTAL: u64 = 10_000;
const PARTITIONS: u32 = 2;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL and the toxiproxy of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_server_that_is_away_for_30_seconds_loses_nothing() {
    let proxy = Toxiproxy::postgres(std::env::var("TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API").ok());
    proxy.clear().await;
    let rig = std::sync::Arc::new(Rig::new());
    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let topic = format!("chaos.{run}.log");
    rig.topic(&topic, PARTITIONS);
    let schema = pg::unique_schema();
    let proxied = pg::proxy_addr();
    let def = BridgeDef::message_log_pg(
        &format!("journal-{run}"),
        &format!("{}:{}", pg::host_name(), proxied.port()),
        &pg::database(),
        &schema,
        &pg::user(),
        &pg::password(),
        &pg::ca_pem(),
    )
    .route(RouteDef::journal_out(&topic));
    let bridge: Bridge = rig.create_bridge(def);
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(
        common::wait_running(&sup, &bridge, 0, Duration::from_secs(30))
            .await
            .is_some(),
        "the journal did not start: {:?}",
        common::snapshot_of(&sup, &bridge)
    );

    // 250 records a second for 40 seconds; the server is away from the 5th to
    // the 35th.
    let publisher = {
        let (rig, topic) = (rig.clone(), topic.clone());
        tokio::spawn(async move {
            let per_partition = TOTAL / PARTITIONS as u64;
            let started = Instant::now();
            let mut next = 0u64;
            while next < per_partition {
                let end = (next + 50).min(per_partition);
                for p in 0..PARTITIONS {
                    rig.publish_seq(&topic, p, next..end, 64, &[], false);
                }
                next = end;
                let due = Duration::from_secs_f64(PARTITIONS as f64 * next as f64 / 250.0);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    tokio::time::sleep(wait).await;
                }
            }
        })
    };
    tokio::time::sleep(Duration::from_secs(5)).await;
    proxy.enable(false).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    proxy.enable(true).await;
    publisher.await.expect("publisher");

    let admin = pg::admin().await;
    let count =
        format!("SELECT count(*) FROM \"{schema}\".\"message_log\" WHERE topic = '{topic}'");
    let mut seen = 0i64;
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        seen = pg::scalar(&admin, &count).await;
        if seen >= TOTAL as i64 {
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    assert_eq!(seen, TOTAL as i64, "every record is in the journal");
    let distinct = pg::scalar(
        &admin,
        &format!(
            "SELECT count(*) FROM (SELECT DISTINCT topic_partition, msg_offset \
             FROM \"{schema}\".\"message_log\" WHERE topic = '{topic}') d"
        ),
    )
    .await;
    assert_eq!(distinct, TOTAL as i64, "no record twice");
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
    proxy.clear().await;
}
