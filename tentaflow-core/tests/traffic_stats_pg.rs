// =============================================================================
// File: tests/traffic_stats_pg.rs - the shared PostgreSQL history of the traffic statistics
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md section 3.18 and 4 (S2p):
//
//   * the rows of two nodes land in PostgreSQL, and sending them all again
//     (the marker of the file lost, an answer that never came) changes nothing:
//     no row twice;
//   * a sent hour, the sent minutes of the current hour and the tail the node
//     has not sent add up once in a question on hours, before and after the
//     file folds the current hour, and after the shipper sends the rest;
//   The server cut off for two minutes is `traffic_stats_pg_chaos.rs`.
//
//   scripts/bus-bridge-gates.sh          (BRIDGE_PROTOCOLS=postgres BRIDGE_STAGES=tests)
// =============================================================================

#[path = "bridges/pg.rs"]
mod pg;
#[path = "bridges/traffic_stats.rs"]
mod stats;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tentaflow_core::bus::bridge::status::BridgeSnapshot;
use tentaflow_core::metrics::traffic::cluster::{
    run, ClusterAnswer, ClusterQuery, HistorySource, LocalStats, PeerFailure, PeerLink,
};
use tentaflow_core::metrics::traffic::pg::PgHistory;
use tentaflow_core::metrics::traffic::query::{
    HistoryBounds, Retention, SeriesKey, TrafficQuery, TrafficResult, TrafficSource, HOUR_MS,
    MINUTE_MS,
};
use tentaflow_core::metrics::traffic::recorder::TrafficKind;
use tentaflow_core::metrics::traffic::settings::TrafficSettings;
use tentaflow_core::metrics::traffic::ship::SharedHistory;
use tentaflow_core::metrics::traffic::status::ShipState;
use tentaflow_core::metrics::traffic::store::{now_ms, StatsStore};
use tokio_util::sync::CancellationToken;

use stats::{dump_minute, node, query, rows_in, shipper, target, Fixed, ORG, TOPICS};

/// The default retention of the statistics: 48 hours of minutes, 90 days of hours.
const RETENTION: Retention = Retention {
    minute_hours: 48,
    hour_days: 90,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_rows_of_two_nodes_land_once_however_often_they_are_sent() {
    let dir = tempfile::tempdir().unwrap();
    let schema = pg::unique_schema();
    let addr = pg::server_addr();
    let now = now_ms();
    let hour = (now - 5 * HOUR_MS).div_euclid(HOUR_MS) * HOUR_MS;
    let recent = now.div_euclid(MINUTE_MS) * MINUTE_MS - 30 * MINUTE_MS;

    let mut shippers = Vec::new();
    let mut stores = Vec::new();
    for (name, calls) in [("node-a", 3u64), ("node-b", 5u64)] {
        let store = node(&dir, name);
        // Three minutes of an hour that is over (folded into an hour row), then
        // five recent ones.
        for m in 0..3 {
            dump_minute(&store, hour + m * MINUTE_MS, calls);
        }
        store.maintain(now).expect("maintain");
        for m in 0..5 {
            dump_minute(&store, recent + m * MINUTE_MS, calls);
        }
        shippers.push(shipper(&store, addr, &schema));
        stores.push(store);
    }

    // 3 topics x (3 + 5) minutes, and 3 topics x 1 hour, per node.
    let mut inserted = 0;
    for shipper in &mut shippers {
        let round = shipper.ship_once(now).await.expect("ship");
        assert_eq!(round.sent, 3 * (3 + 5) + 3);
        inserted += round.inserted;
    }
    assert_eq!(inserted, 2 * (3 * 8 + 3));

    let admin = pg::admin().await;
    assert_eq!(
        rows_in(&admin, &schema, "traffic_stats_minute").await,
        2 * 3 * 8
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_stats_hour").await, 2 * 3);

    // Nothing is left to send; and when the marker of the file is lost, all of it
    // goes again and the database takes none of it twice.
    for shipper in &mut shippers {
        assert_eq!(shipper.ship_once(now).await.expect("ship").sent, 0);
    }
    for store in &stores {
        let file = rusqlite::Connection::open(store.path()).unwrap();
        file.execute("DELETE FROM traffic_stats_ship", []).unwrap();
    }
    for shipper in &mut shippers {
        let round = shipper.ship_once(now).await.expect("ship again");
        assert_eq!(round.sent, 3 * 8 + 3);
        assert_eq!(
            round.inserted, 0,
            "a row that was there is not written again"
        );
    }
    assert_eq!(
        rows_in(&admin, &schema, "traffic_stats_minute").await,
        2 * 3 * 8
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_stats_hour").await, 2 * 3);

    // The history of the cluster, straight from the database: what each node
    // counted, per node and added up.
    let history = PgHistory::open(Arc::new(target(addr, &schema)))
        .await
        .unwrap();
    let per_node = history
        .query(
            &query(hour - HOUR_MS, now, true),
            RETENTION,
            now,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        per_node.nodes,
        vec!["node-a".to_string(), "node-b".to_string()]
    );
    let calls_of = |node: &str, topic: &str| {
        per_node
            .rows
            .iter()
            .find(|r| r.node_id.as_deref() == Some(node) && r.subject == [topic])
            .map(|r| r.totals.calls)
            .unwrap()
    };
    assert_eq!(calls_of("node-a", "stats.a"), 8 * 3);
    assert_eq!(calls_of("node-b", "stats.c"), 8 * 5);
    let added = history
        .query(
            &query(hour - HOUR_MS, now, false),
            RETENTION,
            now,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(added.rows.len(), 3);
    assert!(added.rows.iter().all(|r| r.totals.calls == 8 * 3 + 8 * 5));
    // Every call took 2 ms; the histogram is within 6.25% of that.
    assert!((1_800..=2_200).contains(&added.rows[0].totals.dur_percentile_us(0.5)));
    // A long range is answered from the hour rows (one hour of 3 minutes each).
    let hours = history
        .query(
            &query(now - 60 * 24 * HOUR_MS, now, false),
            RETENTION,
            now,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert!(hours.rows.iter().all(|r| r.totals.calls == 3 * 3 + 3 * 5));

    // A node's rows are given only up to the bound it reports: what is past it
    // comes from the node's own file. The series is added up per bucket in SQL.
    let mut question = query(recent - MINUTE_MS, now, false);
    question.series_keys = vec![SeriesKey {
        kind: TrafficKind::Publish,
        subject: vec!["stats.a".to_string()],
    }];
    let bounds = BTreeMap::from([(
        "node-a".to_string(),
        HistoryBounds {
            minute_ms: Some(recent + MINUTE_MS),
            hour_ms: None,
            target: None,
        },
    )]);
    let bounded = history
        .query(&question, RETENTION, now, &bounds)
        .await
        .unwrap();
    let points: Vec<u64> = bounded.series.iter().map(|p| p.totals.calls).collect();
    assert_eq!(points, vec![3 + 5, 3 + 5, 5, 5, 5]);

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// The console's own node: its file, read at the clock the test sets, with
/// nothing counted in memory.
struct FileNode {
    store: Arc<StatsStore>,
    at: AtomicI64,
}

impl LocalStats for FileNode {
    fn node_id(&self) -> String {
        self.store.node_id().to_string()
    }
    fn settings(&self) -> TrafficSettings {
        self.store.settings()
    }
    fn traffic(
        &self,
        query: &TrafficQuery,
        unshipped: bool,
    ) -> Result<(TrafficResult, Option<HistoryBounds>), String> {
        let at = self.at.load(Ordering::SeqCst);
        let result = if unshipped {
            self.store
                .query_unshipped_at(query, at, &[])
                .map(|(result, bounds)| (result, Some(bounds)))
        } else {
            self.store
                .query_at(query, at, &[])
                .map(|result| (result, None))
        };
        result.map_err(|e| e.to_string())
    }
    fn publish_rates(&self, _org_id: &str, _topic: &str) -> (u64, u64) {
        (0, 0)
    }
    fn bridges(&self, _org_id: &str) -> Vec<BridgeSnapshot> {
        Vec::new()
    }
    fn ship_state(&self) -> ShipState {
        ShipState::default()
    }
}

/// A cluster of one node: nobody else is asked.
struct Alone;

impl PeerLink for Alone {
    fn ask(
        &self,
        _node: &str,
        _request: &[u8],
        _timeout: Duration,
        _cancel: &CancellationToken,
    ) -> Result<Vec<u8>, PeerFailure> {
        Err(PeerFailure::Unsupported)
    }
}

/// An hour sent to the database with its minutes, five minutes of the current
/// hour sent, three more only in the file: a question on hours counts each
/// call once, in the sums and in the points of the series. The same after the
/// file folds the current hour (which the database still has as minutes
/// only), and after the shipper sends that hour and the rest of its minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_sent_hour_sent_minutes_and_the_unsent_tail_add_up_once_in_hours() {
    let dir = tempfile::tempdir().unwrap();
    let schema = pg::unique_schema();
    let addr = pg::server_addr();
    let h1 = (now_ms().div_euclid(HOUR_MS) - 3) * HOUR_MS;
    let h0 = h1 - HOUR_MS;
    let store = node(&dir, "node-a");
    let mut shipper = shipper(&store, addr, &schema);
    let history = Arc::new(SharedHistory::new(
        store.clone(),
        Arc::new(Fixed {
            addr,
            schema: schema.clone(),
        }),
    ));
    let local = Arc::new(FileNode {
        store: store.clone(),
        at: AtomicI64::new(0),
    });

    for (minute, calls) in [(10, 1), (20, 2), (30, 3)] {
        dump_minute(&store, h0 + minute * MINUTE_MS, calls);
    }
    // The hour is over: folded, and sent with its minutes.
    assert!(store.maintain(h1 + MINUTE_MS).unwrap().hours_rolled > 0);
    for minute in 0..5 {
        dump_minute(&store, h1 + minute * MINUTE_MS, 1);
    }
    let topics = TOPICS.len() as u64;
    let round = shipper.ship_once(h1 + 5 * MINUTE_MS).await.expect("ship");
    assert_eq!(round.sent, topics * (3 + 5 + 1));
    // Three more minutes of the current hour, not sent.
    for minute in 5..8 {
        dump_minute(&store, h1 + minute * MINUTE_MS, 1);
    }
    let admin = pg::admin().await;
    let rows = topics as i64;
    assert_eq!(
        rows_in(&admin, &schema, "traffic_stats_minute").await,
        rows * (3 + 5)
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_stats_hour").await, rows);

    let ask = |now: i64| {
        local.at.store(now, Ordering::SeqCst);
        let mut traffic = query(now - 72 * HOUR_MS, now, false);
        traffic.series_keys = vec![SeriesKey {
            kind: TrafficKind::Publish,
            subject: vec![TOPICS[0].to_string()],
        }];
        run(
            local.clone(),
            Arc::new(Alone),
            Vec::new(),
            Some(history.clone()),
            ClusterQuery {
                org_id: ORG.to_string(),
                traffic: Some(traffic),
                rate_topics: Vec::new(),
                bridges: false,
                ship: false,
                peer_timeout: None,
                cancel: CancellationToken::new(),
            },
            now,
        )
    };
    let check = |stage: &str, answer: &ClusterAnswer| {
        assert_eq!(answer.history, HistorySource::Shared, "{stage}");
        assert!(answer.nodes_missing.is_empty(), "{stage}");
        let traffic = answer.traffic.as_ref().expect(stage);
        assert_eq!(
            (traffic.source, traffic.bucket_ms),
            (TrafficSource::Hours, HOUR_MS),
            "{stage}"
        );
        let mut rows: Vec<(String, u64)> = traffic
            .rows
            .iter()
            .map(|r| (r.subject.join("/"), r.totals.calls))
            .collect();
        rows.sort();
        let each = (1 + 2 + 3) + 8;
        assert_eq!(
            rows,
            TOPICS
                .iter()
                .map(|t| (t.to_string(), each))
                .collect::<Vec<_>>(),
            "{stage}"
        );
        let points: Vec<(i64, u64)> = traffic
            .series
            .iter()
            .map(|p| (p.t_ms, p.totals.calls))
            .collect();
        assert_eq!(points, [(h0, 6), (h1, 8)], "{stage}");
    };
    check(
        "sent hour, sent minutes, unsent tail",
        &ask(h1 + 30 * MINUTE_MS).await,
    );

    // The file folds the current hour, which the database has as minutes only.
    let later = h1 + HOUR_MS + 10 * MINUTE_MS;
    assert!(store.maintain(later).unwrap().hours_rolled > 0);
    check("the current hour folded in the file", &ask(later).await);

    // The shipper sends that hour and the rest of its minutes.
    let round = shipper.ship_once(later).await.expect("ship the rest");
    assert_eq!(round.sent, topics * (3 + 1));
    assert_eq!(
        rows_in(&admin, &schema, "traffic_stats_minute").await,
        rows * (3 + 8)
    );
    assert_eq!(
        rows_in(&admin, &schema, "traffic_stats_hour").await,
        rows * 2
    );
    check("all of it sent", &ask(later).await);

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}
