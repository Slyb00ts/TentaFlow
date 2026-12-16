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
//   * a schema of layout 1 moves to the tables of layout 2 with every row and
//     keeps tables without columns under the old names; a newer layout is
//     refused in both modes (round 4, R1);
//   * a flow under a key of two parts, a binding of 1536 bytes and the empty
//     binding of one over lands and reads back under each key.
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
use tentaflow_core::metrics::traffic::recorder::{recorder, TrafficKind};
use tentaflow_core::metrics::traffic::settings::TrafficSettings;
use tentaflow_core::metrics::traffic::ship::SharedHistory;
use tentaflow_core::metrics::traffic::status::ShipState;
use tentaflow_core::metrics::traffic::store::{now_ms, StatsStore};
use tentaflow_core::metrics::traffic::{flow_binding, subject};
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
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 2 * 3 * 8);
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, 2 * 3);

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
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 2 * 3 * 8);
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, 2 * 3);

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
        rows_in(&admin, &schema, "traffic_minute").await,
        rows * (3 + 5)
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, rows);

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
        rows_in(&admin, &schema, "traffic_minute").await,
        rows * (3 + 8)
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, rows * 2);
    check("all of it sent", &ask(later).await);

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// The tables of layout 1, as builds of that layout made them.
fn layout_1_ddl(schema: &str) -> String {
    let mut ddl = format!("CREATE SCHEMA \"{schema}\";\n");
    for table in ["traffic_stats_minute", "traffic_stats_hour"] {
        ddl.push_str(&format!(
            r#"CREATE TABLE "{schema}"."{table}" (
  org_id text NOT NULL, instance_id text NOT NULL, kind text NOT NULL,
  subject text NOT NULL, node_id text NOT NULL, bucket_ms bigint NOT NULL,
  calls bigint NOT NULL, records bigint NOT NULL, errors bigint NOT NULL,
  bytes bigint NOT NULL, size_max bigint NOT NULL, dur_sum_us bigint NOT NULL,
  dur_max_us bigint NOT NULL, size_hist bytea NOT NULL, dur_hist bytea NOT NULL,
  hist_version smallint NOT NULL DEFAULT 1, shipped_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, instance_id, kind, subject, node_id, bucket_ms)
) PARTITION BY RANGE (bucket_ms);
CREATE INDEX "{table}_time" ON "{schema}"."{table}" (bucket_ms);
CREATE TABLE "{schema}"."{table}_default" PARTITION OF "{schema}"."{table}" DEFAULT;
"#
        ));
    }
    ddl.push_str(&format!(
        "CREATE TABLE \"{schema}\".schema_version (version integer PRIMARY KEY, installed_at timestamptz NOT NULL DEFAULT now());\n\
         INSERT INTO \"{schema}\".schema_version (version) VALUES (-1);\n"
    ));
    ddl
}

/// A row of `calls` calls on `topic` of `node`, without histograms.
fn layout_1_row(
    schema: &str,
    table: &str,
    node: &str,
    topic: &str,
    bucket_ms: i64,
    calls: i64,
) -> String {
    format!(
        "INSERT INTO \"{schema}\".\"{table}\" VALUES ('{ORG}', 'inst', 'publish', '{topic}', '{node}', \
         {bucket_ms}, {calls}, {calls}, 0, {calls}00, 100, {calls}000, 1000, '\\x'::bytea, '\\x'::bytea, 0);\n"
    )
}

async fn opened(
    addr: std::net::SocketAddr,
    schema: &str,
    managed: bool,
) -> Result<PgHistory, String> {
    let mut target = target(addr, schema);
    target.managed = managed;
    PgHistory::open(Arc::new(target)).await.map_err(|e| e.code)
}

/// A schema of layout 1 with rows in a partition of a day, the DEFAULT
/// partitions and the hour table: a node of this build moves the tables with
/// every row to the new names and leaves tables without columns under the old
/// ones, so a build of layout 1 refuses the schema when it connects and fails
/// on every statement of a connection it already has. A schema of a newer
/// layout than this build is refused in both modes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_schema_of_layout_1_moves_to_the_new_tables_and_its_old_names_hold_nothing() {
    let schema = pg::unique_schema();
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let now = now_ms();
    let day_ms = 24 * HOUR_MS;
    let stamp = |day: i64| {
        chrono::DateTime::from_timestamp_millis(day * day_ms)
            .unwrap()
            .format("%Y%m%d")
            .to_string()
    };
    let minute = now.div_euclid(MINUTE_MS) * MINUTE_MS - 30 * MINUTE_MS;
    let today = minute.div_euclid(day_ms);
    let hour = (today - 3) * day_ms;
    let mut ddl = layout_1_ddl(&schema);
    ddl.push_str(&format!(
        "CREATE TABLE \"{schema}\".\"traffic_stats_minute_p{}\" PARTITION OF \"{schema}\".traffic_stats_minute \
         FOR VALUES FROM ({}) TO ({});\n",
        stamp(today),
        today * day_ms,
        (today + 1) * day_ms
    ));
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_minute",
        "node-a",
        "stats.a",
        minute,
        3,
    ));
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_minute",
        "node-b",
        "stats.a",
        minute,
        4,
    ));
    // Older than the partitions: in the DEFAULT one.
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_minute",
        "node-a",
        "stats.b",
        hour,
        5,
    ));
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_hour",
        "node-a",
        "stats.b",
        hour,
        6,
    ));
    pg::exec(&admin, &ddl).await;

    // External mode does not move anything: the administrator runs the script.
    assert_eq!(
        opened(addr, &schema, false).await.err().as_deref(),
        Some("table_missing")
    );

    let history = opened(addr, &schema, true).await.expect("managed open");
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 3);
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, 1);
    let relation = |name: String| {
        let admin = &admin;
        let schema = schema.clone();
        async move {
            pg::scalar(
                admin,
                &format!("SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = '{schema}' AND c.relname = '{name}'"),
            )
            .await
        }
    };
    for (old, new) in [
        (
            format!("traffic_stats_minute_p{}", stamp(today)),
            format!("traffic_minute_p{}", stamp(today)),
        ),
        (
            "traffic_stats_minute_time".to_string(),
            "traffic_minute_time".to_string(),
        ),
        (
            "traffic_stats_hour_time".to_string(),
            "traffic_hour_time".to_string(),
        ),
    ] {
        assert_eq!(
            (relation(old.clone()).await, relation(new.clone()).await),
            (0, 1),
            "{old} -> {new}"
        );
    }
    assert_eq!(
        pg::scalar(
            &admin,
            &format!(
                "SELECT count(*) FROM \"{schema}\".\"traffic_minute_p{}\"",
                stamp(today)
            )
        )
        .await,
        2,
        "the partition of the day moved with its rows"
    );
    // The old names hold tables without columns; the layout is 2.
    for old in [
        "traffic_stats_minute",
        "traffic_stats_minute_default",
        "traffic_stats_hour",
        "traffic_stats_hour_default",
    ] {
        assert_eq!(
            pg::scalar(
                &admin,
                &format!(
                    "SELECT count(*) FROM pg_attribute WHERE attrelid = '\"{schema}\".\"{old}\"'::regclass AND attnum > 0 AND NOT attisdropped"
                )
            )
            .await,
            0,
            "{old}"
        );
        let statement = format!("SELECT org_id, calls FROM \"{schema}\".\"{old}\"");
        assert!(
            admin
                .timed(admin.client().query(&statement, &[]))
                .await
                .is_err(),
            "a statement of layout 1 on {old} fails"
        );
    }
    assert_eq!(
        pg::scalar(
            &admin,
            &format!(
                "SELECT min(version)::bigint FROM \"{schema}\".schema_version WHERE version < 0"
            )
        )
        .await,
        -2
    );

    // The moved rows answer questions on minutes and on hours.
    for (from, source, expected) in [
        (
            minute - MINUTE_MS,
            TrafficSource::Minutes,
            ("stats.a", 3 + 4),
        ),
        (hour - HOUR_MS, TrafficSource::Hours, ("stats.b", 6)),
    ] {
        let answer = history
            .query(&query(from, now, false), RETENTION, now, &BTreeMap::new())
            .await
            .unwrap();
        assert_eq!(answer.source, source);
        let calls: Vec<(String, u64)> = answer
            .rows
            .iter()
            .map(|r| (r.subject.join("/"), r.totals.calls))
            .collect();
        assert_eq!(calls, [(expected.0.to_string(), expected.1)], "{source:?}");
    }
    drop(history);

    // A second open of either mode changes nothing.
    opened(addr, &schema, true).await.expect("managed again");
    opened(addr, &schema, false).await.expect("external");
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 3);

    // A newer layout is refused, in both modes.
    pg::exec(
        &admin,
        &format!("INSERT INTO \"{schema}\".schema_version (version) VALUES (-3)"),
    )
    .await;
    for managed in [true, false] {
        assert_eq!(
            opened(addr, &schema, managed).await.err().as_deref(),
            Some("stats_schema_newer"),
            "managed: {managed}"
        );
    }

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// A flow counted under its three keys - two parts (before runs were bound), a
/// binding of exactly the most bytes one takes (1536), and the empty binding
/// of a definition one byte over - lands in the database and reads back under
/// each of them, as minutes and as the hour they were folded into: a binding
/// that fits also fits into the primary key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_flow_under_old_bound_and_unbound_keys_lands_and_reads_back_under_each() {
    let dir = tempfile::tempdir().unwrap();
    let schema = pg::unique_schema();
    let addr = pg::server_addr();
    let now = now_ms();
    let hour = (now - 5 * HOUR_MS).div_euclid(HOUR_MS) * HOUR_MS;
    // `{"inst":["<topic>"]}` is 13 bytes and the topic.
    let (fits, over) = ("f".repeat(1536 - 13), "o".repeat(1537 - 13));
    let bound = flow_binding([("inst", fits.as_str())]);
    assert_eq!(bound.len(), 1536);
    assert_eq!(flow_binding([("inst", over.as_str())]), "");
    let keys: [(Vec<&str>, u64); 3] = [
        (vec!["flow-1", "manual"], 2),
        (vec!["flow-1", "manual", &bound], 3),
        (vec!["flow-1", "manual", ""], 5),
    ];
    let store = node(&dir, "node-a");
    for (parts, calls) in &keys {
        let cell = recorder().cell(TrafficKind::Flow, "", ORG, &subject(parts));
        for _ in 0..*calls {
            cell.record_call(0, 0, Some(1_000), false);
        }
    }
    let drained: Vec<_> = recorder()
        .drain()
        .into_iter()
        .filter(|(key, _)| key.org_id == ORG)
        .collect();
    store.dump(&drained, hour + 5 * MINUTE_MS).expect("dump");
    store.seal(hour + 5 * MINUTE_MS).expect("seal");
    assert!(store.maintain(now).expect("maintain").hours_rolled > 0);
    let round = shipper(&store, addr, &schema)
        .ship_once(now)
        .await
        .expect("ship");
    assert_eq!(
        (round.sent, round.inserted),
        (6, 6),
        "three minute and three hour rows"
    );

    let history = PgHistory::open(Arc::new(target(addr, &schema)))
        .await
        .unwrap();
    let mut expected: Vec<(Vec<String>, u64)> = keys
        .iter()
        .map(|(parts, calls)| (parts.iter().map(|p| p.to_string()).collect(), *calls))
        .collect();
    expected.sort();
    for (from, source) in [
        (hour, TrafficSource::Minutes),
        (now - 30 * 24 * HOUR_MS, TrafficSource::Hours),
    ] {
        let mut question = query(from, now, false);
        question.filter.kinds = vec![TrafficKind::Flow];
        let answer = history
            .query(&question, RETENTION, now, &BTreeMap::new())
            .await
            .unwrap();
        assert_eq!(answer.source, source);
        let mut rows: Vec<(Vec<String>, u64)> = answer
            .rows
            .iter()
            .map(|r| (r.subject.clone(), r.totals.calls))
            .collect();
        rows.sort();
        assert_eq!(rows, expected, "{source:?}");
    }

    let admin = pg::admin().await;
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}
