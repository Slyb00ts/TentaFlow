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
//     binding of one over lands and reads back under each key;
//   * the script of `external` mode, run by a role that owns the tables, lets
//     a login role of its own ship, read and refuse a newer layout, from zero
//     and from layout 1, without any right to make or change a table; it is
//     one transaction (a client that goes on after an error changes nothing),
//     moves the rows a DEFAULT partition holds for the days it makes, and
//     refuses a newer layout before it changes anything (round 5, blocking 1
//     and important 2);
//   * run by a role that cannot grant what the bridge needs (the schema and
//     the version table of the journal's owner, no grant option), it stops
//     before COMMIT with nothing changed, and goes through with the grant
//     option; before it ran, the bridge is told the tables are missing, and
//     with the tables there and the right taken away, the right is missing
//     (round 6, W1);
//   * a schema a test build left is refused, and the procedure of
//     docs/BUS_MOSTKI.md that drops the statistics keeps the journal and lets
//     the script start them again; the last check of the script gives the
//     same hint, and a newer layout stops the script itself (round 6, W3);
//   * a partition that is not the UTC day its name says (another name, day,
//     schema, a range of two days) is refused by the script and a node, and
//     kept by the maintenance (round 6, W5);
//   * nodes that open a schema of layout 1 at once all open it, and a
//     partition a job attaches meanwhile moves with the table (round 5,
//     important 6).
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
use tentaflow_core::metrics::traffic::pg::{external_script, PgHistory};
use tentaflow_core::metrics::traffic::query::{
    HistoryBounds, Retention, SeriesKey, TrafficQuery, TrafficResult, TrafficSource, HOUR_MS,
    MINUTE_MS,
};
use tentaflow_core::metrics::traffic::recorder::{recorder, TrafficKind};
use tentaflow_core::metrics::traffic::settings::TrafficSettings;
use tentaflow_core::metrics::traffic::ship::{SharedHistory, Shipper};
use tentaflow_core::metrics::traffic::status::{ShipState, ShipStatus};
use tentaflow_core::metrics::traffic::store::{now_ms, StatsStore};
use tentaflow_core::metrics::traffic::{flow_binding, subject};
use tokio_util::sync::CancellationToken;

use stats::{
    dump_minute, node, query, rows_in, shipper, target, target_as, Fixed, Login, ORG, TOPICS,
};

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

/// The tables of layout 1 in a schema of their own, with the version table
/// recording the layout, as builds of that layout made them.
fn layout_1_ddl(schema: &str) -> String {
    let mut ddl = format!("CREATE SCHEMA \"{schema}\";\n");
    ddl.push_str(&layout_1_tables(schema));
    ddl.push_str(&format!(
        "CREATE TABLE \"{schema}\".schema_version (version integer PRIMARY KEY, installed_at timestamptz NOT NULL DEFAULT now());\n\
         INSERT INTO \"{schema}\".schema_version (version) VALUES (-1);\n"
    ));
    ddl
}

/// The two tables of layout 1 with their DEFAULT partitions and indexes.
fn layout_1_tables(schema: &str) -> String {
    let mut ddl = String::new();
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
    let recording = stats::recording();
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
    drop(recording);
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

const DAY_MS: i64 = 24 * HOUR_MS;
const BRIDGE_PASSWORD: &str = "bridgepass";
/// The table of the message journal that shares the schema in some tests.
const JOURNAL: &str = "journal";

/// `YYYYMMDD` of a day since the epoch, as partitions are named.
fn stamp(day: i64) -> String {
    chrono::DateTime::from_timestamp_millis(day * DAY_MS)
        .unwrap()
        .format("%Y%m%d")
        .to_string()
}

/// `pg_class.relkind` of a relation of `schema` (`p` partitioned, `r` a plain
/// table), `None` when there is none.
async fn relkind(
    conn: &tentaflow_core::pg::PgConnection,
    schema: &str,
    name: &str,
) -> Option<String> {
    conn.timed(conn.client().query_opt(
        "SELECT c.relkind::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relname = $2",
        &[&schema, &name],
    ))
    .await
    .unwrap()
    .map(|row| row.get(0))
}

/// The layouts `schema_version` records, newest first.
async fn layouts(conn: &tentaflow_core::pg::PgConnection, schema: &str) -> Vec<i32> {
    conn.timed(conn.client().query(
        &format!(
            "SELECT version FROM \"{schema}\".schema_version WHERE version < 0 ORDER BY version"
        ),
        &[],
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.get(0))
    .collect()
}

/// The parent a relation of `schema` is a partition of, if any.
async fn parent_of(
    conn: &tentaflow_core::pg::PgConnection,
    schema: &str,
    name: &str,
) -> Option<String> {
    conn.timed(conn.client().query_opt(
        "SELECT p.relname::text FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid \
         JOIN pg_class p ON p.oid = i.inhparent JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relname = $2",
        &[&schema, &name],
    ))
    .await
    .unwrap()
    .map(|row| row.get(0))
}

/// What a test build left of a schema (decision 15 of the plan: never a
/// source of an upgrade): the move of the minutes failed and the one of the
/// hours went through in a block of its own, so the minutes are under both
/// names, the hours under the new one with tables without columns under the
/// old ones, and layout 2 is recorded beside layout 1.
fn test_build_left_ddl(schema: &str) -> String {
    let mut ddl = layout_1_tables(schema);
    ddl.push_str(&format!(
        "ALTER TABLE \"{schema}\".traffic_stats_hour RENAME TO traffic_hour;\n\
         ALTER TABLE \"{schema}\".traffic_stats_hour_default RENAME TO traffic_hour_default;\n\
         CREATE TABLE \"{schema}\".traffic_stats_hour ();\n\
         CREATE TABLE \"{schema}\".traffic_stats_hour_default ();\n\
         CREATE TABLE \"{schema}\".traffic_minute (LIKE \"{schema}\".traffic_stats_minute INCLUDING ALL) PARTITION BY RANGE (bucket_ms);\n\
         CREATE TABLE \"{schema}\".traffic_minute_default PARTITION OF \"{schema}\".traffic_minute DEFAULT;\n\
         INSERT INTO \"{schema}\".schema_version (version) VALUES (-1), (-2);\n"
    ));
    ddl
}

/// Runs statements that make or drop roles and grant on the database: two
/// tests that change the rights on the same database at once fail
/// ("tuple concurrently updated"), so they take turns.
async fn roles_exec(conn: &tentaflow_core::pg::PgConnection, sql: &str) {
    static ROLES: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let _turn = ROLES
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    pg::exec(conn, sql).await;
}

/// The SQL blocks of a section of docs/BUS_MOSTKI.md, with `<schemat>` put
/// as `schema`: what the administrator is told to run is what is tested.
fn documented(heading: &str, schema: &str) -> Vec<String> {
    let docs = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../docs/BUS_MOSTKI.md"
    ))
    .expect("docs/BUS_MOSTKI.md");
    let start = docs
        .find(heading)
        .unwrap_or_else(|| panic!("no section {heading} in docs/BUS_MOSTKI.md"));
    let section = &docs[start + heading.len()..];
    let section = &section[..section.find("\n### ").unwrap_or(section.len())];
    let mut blocks = Vec::new();
    let mut rest = section;
    while let Some(at) = rest.find("```sql\n") {
        let body = &rest[at + "```sql\n".len()..];
        let end = body.find("```").expect("a closed block");
        blocks.push(body[..end].replace("<schemat>", schema));
        rest = &body[end + 3..];
    }
    blocks
}

/// The journal of `schema`, as its script of `external` mode makes it, with
/// two messages.
async fn journal_with_two_messages(admin: &tentaflow_core::pg::PgConnection, schema: &str) {
    let today = chrono::Utc::now().date_naive();
    let script = tentaflow_core::bus::bridge::journal::postgres::external_script(
        schema,
        JOURNAL,
        &pg::user(),
        today,
    )
    .expect("the script of the journal");
    pg::exec(admin, &script).await;
    for offset in 1..=2 {
        pg::exec(
            admin,
            &format!(
                "INSERT INTO \"{schema}\".\"{JOURNAL}\" (source_id, org_id, topic, topic_generation, \
                 topic_partition, msg_offset, published_at, logged_by, size_bytes, payload_state) \
                 VALUES ('src', '{ORG}', 'orders', 1, 0, {offset}, now(), 'node-a', 10, 'omitted')"
            ),
        )
        .await;
    }
}

/// What the journal of `schema` holds: its messages, its partitions and the
/// version it recorded (positive, beside the negative ones of the statistics).
async fn journal_state(conn: &tentaflow_core::pg::PgConnection, schema: &str) -> (i64, i64, i64) {
    (
        pg::scalar(conn, &format!("SELECT count(*) FROM \"{schema}\".\"{JOURNAL}\"")).await,
        pg::scalar(
            conn,
            &format!(
                "SELECT count(*) FROM pg_inherits WHERE inhparent = '\"{schema}\".\"{JOURNAL}\"'::regclass"
            ),
        )
        .await,
        pg::scalar(
            conn,
            &format!("SELECT coalesce(max(version), 0)::bigint FROM \"{schema}\".schema_version"),
        )
        .await,
    )
}

/// The relations of `schema` the statistics name.
async fn statistics_relations(conn: &tentaflow_core::pg::PgConnection, schema: &str) -> i64 {
    pg::scalar(
        conn,
        &format!(
            "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = '{schema}' AND c.relname ~ '^traffic_(stats_)?(minute|hour)'"
        ),
    )
    .await
}

/// The statements of a script as psql sends them, one by one: a line that ends
/// with `;` outside the body of a `DO` block ends one.
fn statements(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut body = false;
    for line in script.lines() {
        if !body && line.trim_start().starts_with("--") {
            continue;
        }
        current.push_str(line);
        current.push('\n');
        if line.matches("$tf$").count() % 2 == 1 {
            body = !body;
        }
        if !body && line.trim_end().ends_with(';') {
            out.push(std::mem::take(&mut current));
        }
    }
    assert!(
        current.trim().is_empty(),
        "a statement without its end: {current}"
    );
    out
}

/// The script run as one string on a connection of its own; the error, if
/// any, as (SQLSTATE, message, hint).
async fn run_script(
    conn: &tentaflow_core::pg::PgConnection,
    script: &str,
) -> Result<(), (String, String, String)> {
    match conn.client().batch_execute(script).await {
        Ok(()) => Ok(()),
        Err(e) => {
            let db = e
                .as_db_error()
                .unwrap_or_else(|| panic!("not an error of the server: {e}"));
            let error = (
                db.code().code().to_string(),
                db.message().to_string(),
                db.hint().unwrap_or_default().to_string(),
            );
            // The script opened a transaction: what it did is thrown away.
            let _ = conn.client().batch_execute("ROLLBACK").await;
            Err(error)
        }
    }
}

/// The script of `external` mode, run as a role that may create in the
/// database and owns the tables (from zero, or of layout 1 with the rights the
/// script of layout 1 gave), and a login role of the bridge of its own: the
/// bridge ships, reads and maintains with the rights the script grants, makes
/// nothing, and refuses a schema of a newer layout. A row of layout 1 the
/// DEFAULT partition held for a day the script makes a partition for moves
/// into it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_script_lets_a_role_of_the_bridge_ship_read_and_refuse_a_newer_layout_from_zero_and_from_layout_1(
) {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let tag = pg::unique_schema()[3..].to_string();
    let (owner, bridge) = (format!("tfo_{tag}"), format!("tfb_{tag}"));
    let database = pg::database();
    roles_exec(
        &admin,
        &format!(
            "CREATE ROLE \"{owner}\" NOLOGIN; GRANT CREATE ON DATABASE \"{database}\" TO \"{owner}\"; \
             CREATE ROLE \"{bridge}\" LOGIN PASSWORD '{BRIDGE_PASSWORD}'"
        ),
    )
    .await;
    let now = now_ms();
    let recent = now.div_euclid(MINUTE_MS) * MINUTE_MS - 30 * MINUTE_MS;
    let first_day = recent.div_euclid(DAY_MS);

    for from_layout_1 in [false, true] {
        let schema = pg::unique_schema();
        let as_owner = pg::admin().await;
        pg::exec(&as_owner, &format!("SET ROLE \"{owner}\"")).await;
        if from_layout_1 {
            let mut ddl = layout_1_ddl(&schema);
            // In the DEFAULT partition: layout 1 had no partition of that day yet.
            ddl.push_str(&layout_1_row(
                &schema,
                "traffic_stats_minute",
                "node-old",
                "stats.a",
                recent,
                7,
            ));
            ddl.push_str(&format!(
                "GRANT USAGE ON SCHEMA \"{schema}\" TO \"{bridge}\";\n\
                 GRANT INSERT, SELECT ON \"{schema}\".traffic_stats_minute, \"{schema}\".traffic_stats_hour TO \"{bridge}\";\n"
            ));
            pg::exec(&as_owner, &ddl).await;
        }
        let script = external_script(&schema, &bridge, recent).unwrap();
        run_script(&as_owner, &script).await.expect("the script");
        let label = if from_layout_1 {
            "from layout 1"
        } else {
            "from zero"
        };
        let recorded = if from_layout_1 {
            vec![-2, -1]
        } else {
            vec![-2]
        };
        assert_eq!(layouts(&admin, &schema).await, recorded, "{label}");
        if from_layout_1 {
            let part = format!("traffic_minute_p{}", stamp(first_day));
            assert_eq!(
                pg::scalar(
                    &admin,
                    &format!("SELECT count(*) FROM \"{schema}\".\"{part}\"")
                )
                .await,
                1,
                "the row the DEFAULT partition held is in the partition of its day"
            );
        }

        // The node, logged in as the role of the bridge.
        let dir = tempfile::tempdir().unwrap();
        let store = node(&dir, "node-a");
        dump_minute(&store, recent, 2);
        let mut shipper = Shipper::new(
            store.clone(),
            Arc::new(Login {
                addr,
                schema: schema.clone(),
                user: bridge.clone(),
                password: BRIDGE_PASSWORD.to_string(),
                managed: false,
            }),
            ShipStatus::new(),
        );
        let round = shipper
            .ship_once(now)
            .await
            .unwrap_or_else(|e| panic!("{label}: the bridge ships: {e:?}"));
        assert_eq!(round.inserted, 3, "{label}");
        let history = PgHistory::open(Arc::new(target_as(
            addr,
            &schema,
            &bridge,
            BRIDGE_PASSWORD,
            false,
        )))
        .await
        .unwrap_or_else(|e| panic!("{label}: the bridge opens the history: {}", e.code));
        let read = history
            .query(
                &query(recent - MINUTE_MS, now, false),
                RETENTION,
                now,
                &BTreeMap::new(),
            )
            .await
            .unwrap();
        let mut calls: Vec<(String, u64)> = read
            .rows
            .iter()
            .map(|r| (r.subject.join("/"), r.totals.calls))
            .collect();
        calls.sort();
        let a = if from_layout_1 { 2 + 7 } else { 2 };
        assert_eq!(
            calls,
            [
                ("stats.a".to_string(), a),
                ("stats.b".to_string(), 2),
                ("stats.c".to_string(), 2)
            ],
            "{label}"
        );
        let report = history.maintain(now, 48, 90).await;
        assert!(report.failed.is_empty(), "{label}: {report:?}");

        // Nothing that makes or changes a table.
        let ddl_right = pg::scalar(
            &admin,
            &format!(
                "SELECT (has_database_privilege('{bridge}', '{database}', 'CREATE') \
                 OR has_schema_privilege('{bridge}', '{schema}', 'CREATE') \
                 OR has_table_privilege('{bridge}', '\"{schema}\".schema_version', 'INSERT') \
                 OR has_table_privilege('{bridge}', '\"{schema}\".traffic_minute', 'UPDATE') \
                 OR has_table_privilege('{bridge}', '\"{schema}\".traffic_minute', 'DELETE') \
                 OR EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                            WHERE n.nspname = '{schema}' AND c.relowner = '{bridge}'::regrole))::int::bigint"
            ),
        )
        .await;
        assert_eq!(ddl_right, 0, "{label}");
        drop(history);

        // A newer layout, recorded by its owner: refused by the bridge.
        pg::exec(
            &as_owner,
            &format!("INSERT INTO \"{schema}\".schema_version (version) VALUES (-3)"),
        )
        .await;
        assert_eq!(
            PgHistory::open(Arc::new(target_as(
                addr,
                &schema,
                &bridge,
                BRIDGE_PASSWORD,
                false
            )))
            .await
            .err()
            .map(|e| e.code)
            .as_deref(),
            Some("stats_schema_newer"),
            "{label}"
        );
        pg::exec(
            &admin,
            &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
        )
        .await;
    }
    roles_exec(
        &admin,
        &format!("DROP OWNED BY \"{owner}\", \"{bridge}\"; DROP ROLE \"{owner}\"; DROP ROLE \"{bridge}\""),
    )
    .await;
}

/// The schema and `schema_version` belong to the owner of the journal, and
/// the role running the script of the statistics holds the rights it needs
/// without the grant option: a `GRANT` of such a right only warns, so the
/// script stops before `COMMIT`, names the right the role of the bridge would
/// lack and changes nothing. With the grant option it goes through, and the
/// bridge ships and reads. Before any script, a bridge that may not read the
/// version of the journal's table is told the tables are missing; with the
/// tables there and that right taken away, it is told the right is missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_script_stops_when_the_bridge_would_lack_a_right_its_runner_cannot_grant() {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let schema = pg::unique_schema();
    let tag = schema[3..].to_string();
    let (journal_owner, runner, bridge) = (
        format!("tfj_{tag}"),
        format!("tfs_{tag}"),
        format!("tfb_{tag}"),
    );
    let database = pg::database();
    roles_exec(
        &admin,
        &format!(
            "CREATE ROLE \"{journal_owner}\" NOLOGIN; CREATE ROLE \"{runner}\" NOLOGIN; \
             GRANT CREATE ON DATABASE \"{database}\" TO \"{journal_owner}\", \"{runner}\"; \
             CREATE ROLE \"{bridge}\" LOGIN PASSWORD '{BRIDGE_PASSWORD}'"
        ),
    )
    .await;
    let today = chrono::Utc::now().date_naive();
    let as_journal = pg::admin().await;
    pg::exec(&as_journal, &format!("SET ROLE \"{journal_owner}\"")).await;
    pg::exec(
        &as_journal,
        &tentaflow_core::bus::bridge::journal::postgres::external_script(
            &schema, JOURNAL, &bridge, today,
        )
        .expect("the script of the journal"),
    )
    .await;
    pg::exec(
        &as_journal,
        &format!(
            "GRANT USAGE, CREATE ON SCHEMA \"{schema}\" TO \"{runner}\"; \
             GRANT SELECT, INSERT ON \"{schema}\".schema_version TO \"{runner}\""
        ),
    )
    .await;
    let bridge_opens = || {
        let target = Arc::new(target_as(addr, &schema, &bridge, BRIDGE_PASSWORD, false));
        async move {
            PgHistory::open(target)
                .await
                .map(|_| ())
                .map_err(|e| e.code)
        }
    };
    assert_eq!(
        bridge_opens().await.err().as_deref(),
        Some("table_missing"),
        "no script yet, whatever the journal's table lets it read"
    );

    let now = now_ms();
    let script = external_script(&schema, &bridge, now).unwrap();
    let as_runner = pg::admin().await;
    pg::exec(&as_runner, &format!("SET ROLE \"{runner}\"")).await;
    let (code, message, hint) = run_script(&as_runner, &script)
        .await
        .expect_err("a right the runner cannot grant");
    assert_eq!(code, "42501");
    assert!(
        message.contains(&format!("SELECT (version) ON {schema}.schema_version")),
        "{message}"
    );
    assert!(hint.contains("WITH GRANT OPTION"), "{hint}");
    assert_eq!(
        relkind(&admin, &schema, "traffic_minute").await,
        None,
        "nothing changed"
    );
    assert_eq!(layouts(&admin, &schema).await, Vec::<i32>::new());

    pg::exec(
        &as_journal,
        &format!(
            "GRANT USAGE ON SCHEMA \"{schema}\" TO \"{runner}\" WITH GRANT OPTION; \
             GRANT SELECT (version) ON \"{schema}\".schema_version TO \"{runner}\" WITH GRANT OPTION"
        ),
    )
    .await;
    run_script(&as_runner, &script)
        .await
        .expect("the script with the grant option");
    assert_eq!(layouts(&admin, &schema).await, [-2]);
    let recent = now.div_euclid(MINUTE_MS) * MINUTE_MS - 30 * MINUTE_MS;
    let dir = tempfile::tempdir().unwrap();
    let store = node(&dir, "node-a");
    dump_minute(&store, recent, 2);
    let mut shipper = Shipper::new(
        store.clone(),
        Arc::new(Login {
            addr,
            schema: schema.clone(),
            user: bridge.clone(),
            password: BRIDGE_PASSWORD.to_string(),
            managed: false,
        }),
        ShipStatus::new(),
    );
    assert_eq!(
        shipper
            .ship_once(now)
            .await
            .expect("the bridge ships")
            .inserted,
        3
    );
    bridge_opens().await.expect("the bridge reads the layout");

    pg::exec(
        &as_runner,
        &format!("REVOKE SELECT (version) ON \"{schema}\".schema_version FROM \"{bridge}\""),
    )
    .await;
    assert_eq!(
        bridge_opens().await.err().as_deref(),
        Some("permission_denied"),
        "the tables are there, the right to read the layout is not"
    );

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
    roles_exec(
        &admin,
        &format!(
            "DROP OWNED BY \"{journal_owner}\", \"{runner}\", \"{bridge}\"; \
             DROP ROLE \"{journal_owner}\"; DROP ROLE \"{runner}\"; DROP ROLE \"{bridge}\""
        ),
    )
    .await;
}

/// A schema whose statistics a newer build recorded: the script stops before
/// it changes anything (SQLSTATE TFS01), the tables of layout 1 stay where
/// they are and nothing of layout 2 is made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_script_refuses_a_newer_layout_before_it_changes_anything() {
    let admin = pg::admin().await;
    let schema = pg::unique_schema();
    let mut ddl = layout_1_ddl(&schema);
    ddl.push_str(&format!(
        "INSERT INTO \"{schema}\".schema_version (version) VALUES (-3);\n"
    ));
    pg::exec(&admin, &ddl).await;
    let script = external_script(&schema, &pg::user(), now_ms()).unwrap();
    let dba = pg::admin().await;
    let (code, message, _) = run_script(&dba, &script).await.expect_err("refused");
    assert_eq!(code, "TFS01", "{message}");
    assert_eq!(
        relkind(&admin, &schema, "traffic_stats_minute")
            .await
            .as_deref(),
        Some("p")
    );
    assert_eq!(relkind(&admin, &schema, "traffic_minute").await, None);
    assert_eq!(layouts(&admin, &schema).await, [-3, -1]);
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// A schema of layout 2 whose DEFAULT partition was detached (a plain table
/// under its name, with a row) passes every move and every `IF NOT EXISTS`:
/// the last check of the script refuses it with the hint every other refusal
/// gives, `managed` takes it as a conflict, and nothing changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_last_check_of_the_script_refuses_with_the_hint_of_every_refusal() {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let schema = pg::unique_schema();
    let now = now_ms();
    let script = external_script(&schema, &pg::user(), now).unwrap();
    let dba = pg::admin().await;
    run_script(&dba, &script)
        .await
        .expect("the script on an empty database");
    let mut ddl = layout_1_row(&schema, "traffic_minute", "node-a", "stats.a", 0, 3);
    ddl.push_str(&format!(
        "ALTER TABLE \"{schema}\".traffic_minute DETACH PARTITION \"{schema}\".traffic_minute_default;\n"
    ));
    pg::exec(&admin, &ddl).await;

    assert_eq!(
        opened(addr, &schema, true).await.err().as_deref(),
        Some("stats_schema_conflict")
    );
    let (code, message, hint) = run_script(&dba, &script)
        .await
        .expect_err("refused by the last check");
    assert_eq!(code, "TFS02", "{message}");
    assert!(
        message.contains("traffic_minute_default is not the DEFAULT partition of traffic_minute"),
        "{message}"
    );
    assert!(
        hint.contains("Stop every node") && hint.contains("Odmowa TFS02"),
        "{hint}"
    );
    assert_eq!(
        relkind(&admin, &schema, "traffic_minute_default")
            .await
            .as_deref(),
        Some("r"),
        "nothing changed"
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_minute_default").await, 1);
    assert_eq!(layouts(&admin, &schema).await, [-2]);
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// The script in a client that goes on after an error (psql without
/// ON_ERROR_STOP): a statement that fails (the move waits for a session that
/// reads a partition of the day, and gives up) leaves the rest of the
/// transaction failing too, and nothing is changed; no empty table of layout 2
/// is recorded as moved. Run again once the session is gone, it moves the
/// schema, the rows the DEFAULT partition held for a day it makes a partition
/// for go into it, and a third run changes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_script_changes_nothing_when_a_statement_fails_and_moves_everything_when_run_again() {
    let schema = pg::unique_schema();
    let admin = pg::admin().await;
    let now = now_ms();
    let today = now.div_euclid(DAY_MS);
    let mut ddl = layout_1_ddl(&schema);
    ddl.push_str(&format!(
        "CREATE TABLE \"{schema}\".\"traffic_stats_minute_p{}\" PARTITION OF \"{schema}\".traffic_stats_minute \
         FOR VALUES FROM ({}) TO ({});\n",
        stamp(today),
        today * DAY_MS,
        (today + 1) * DAY_MS
    ));
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_minute",
        "node-a",
        "stats.a",
        today * DAY_MS + MINUTE_MS,
        3,
    ));
    // A day ahead nobody made a partition for: in the DEFAULT one.
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_minute",
        "node-a",
        "stats.a",
        (today + 1) * DAY_MS + MINUTE_MS,
        4,
    ));
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_hour",
        "node-a",
        "stats.a",
        (today - 1) * DAY_MS,
        5,
    ));
    pg::exec(&admin, &ddl).await;
    let script = external_script(&schema, &pg::user(), now).unwrap();

    let reader = pg::admin().await;
    pg::exec(
        &reader,
        &format!(
            "BEGIN; SELECT count(*) FROM \"{schema}\".\"traffic_stats_minute_p{}\"",
            stamp(today)
        ),
    )
    .await;
    let dba = pg::admin().await;
    pg::exec(&dba, "SET lock_timeout = '1s'").await;
    let mut failed = Vec::new();
    for statement in statements(&script) {
        if let Err(e) = dba.client().batch_execute(&statement).await {
            failed.push(
                e.as_db_error()
                    .map(|db| db.code().code().to_string())
                    .unwrap_or_default(),
            );
        }
    }
    assert_eq!(
        failed.first().map(String::as_str),
        Some("55P03"),
        "the move gave up waiting: {failed:?}"
    );
    assert!(failed[1..].iter().all(|code| code == "25P02"), "{failed:?}");
    assert_eq!(
        relkind(&admin, &schema, "traffic_stats_minute")
            .await
            .as_deref(),
        Some("p")
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_stats_minute").await, 2);
    assert_eq!(
        relkind(&admin, &schema, "traffic_minute").await,
        None,
        "no empty table of layout 2"
    );
    assert_eq!(layouts(&admin, &schema).await, [-1]);

    pg::exec(&reader, "COMMIT").await;
    run_script(&dba, &script).await.expect("the script, again");
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 2);
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, 1);
    for (part, rows) in [(stamp(today), 1), (stamp(today + 1), 1)] {
        assert_eq!(
            pg::scalar(
                &admin,
                &format!("SELECT count(*) FROM \"{schema}\".\"traffic_minute_p{part}\"")
            )
            .await,
            rows,
            "{part}"
        );
    }
    assert_eq!(rows_in(&admin, &schema, "traffic_minute_default").await, 0);
    assert_eq!(layouts(&admin, &schema).await, [-2, -1]);
    run_script(&dba, &script).await.expect("a third run");
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 2);

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// A schema a test build left (minutes under both names, hours moved with
/// tables without columns under the old names, both layouts recorded) in the
/// schema of a message journal: a node of either mode refuses it, the script
/// refuses it with nothing changed and names the procedure, and the procedure
/// of docs/BUS_MOSTKI.md drops the statistics and nothing of the journal. A
/// node that is still running cannot ship meanwhile and keeps its rows; once
/// the script ran again, it ships them and the history reads them back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_schema_a_test_build_left_is_refused_and_the_documented_reset_keeps_the_journal() {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let schema = pg::unique_schema();
    let now = now_ms();
    let minute = now.div_euclid(MINUTE_MS) * MINUTE_MS - 30 * MINUTE_MS;
    journal_with_two_messages(&admin, &schema).await;
    let journal = journal_state(&admin, &schema).await;
    assert_eq!(journal.0, 2);
    let mut ddl = test_build_left_ddl(&schema);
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
        "traffic_minute",
        "node-b",
        "stats.a",
        minute,
        4,
    ));
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_hour",
        "node-a",
        "stats.a",
        minute - HOUR_MS,
        5,
    ));
    pg::exec(&admin, &ddl).await;

    for managed in [false, true] {
        assert_eq!(
            opened(addr, &schema, managed).await.err().as_deref(),
            Some("stats_schema_conflict"),
            "managed: {managed}"
        );
    }
    let script = external_script(&schema, &pg::user(), now).unwrap();
    let dba = pg::admin().await;
    let (code, message, hint) = run_script(&dba, &script).await.expect_err("refused");
    assert_eq!(code, "TFS02");
    assert!(
        message.contains("traffic_stats_minute") && message.contains("traffic_minute"),
        "{message}"
    );
    assert!(
        hint.contains("Stop every node") && hint.contains("Odmowa TFS02") && !hint.contains("DROP"),
        "the procedure, not a repair: {hint}"
    );
    assert_eq!(rows_in(&admin, &schema, "traffic_stats_minute").await, 1);
    assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 1);
    assert_eq!(rows_in(&admin, &schema, "traffic_hour").await, 1);
    assert_eq!(layouts(&admin, &schema).await, [-2, -1]);

    let blocks = documented("### Odmowa TFS02", &schema);
    let [look, reset] = blocks.as_slice() else {
        panic!("the section shows what goes, then the transaction: {blocks:?}");
    };
    let listed: Vec<String> = admin
        .timed(admin.client().query(look.as_str(), &[]))
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(
        listed.iter().any(|name| name == "traffic_stats_minute")
            && listed.iter().any(|name| name == "traffic_hour")
            && listed.iter().all(|name| !name.starts_with(JOURNAL)),
        "{listed:?}"
    );
    pg::exec(&admin, reset).await;
    assert_eq!(
        journal_state(&admin, &schema).await,
        journal,
        "the journal stays"
    );
    assert_eq!(statistics_relations(&admin, &schema).await, 0);
    assert_eq!(layouts(&admin, &schema).await, Vec::<i32>::new());

    // A node nobody stopped: nothing to write to, its rows wait in its file.
    let dir = tempfile::tempdir().unwrap();
    let store = node(&dir, "node-c");
    dump_minute(&store, minute, 2);
    let mut late = Shipper::new(
        store.clone(),
        Arc::new(Login {
            addr,
            schema: schema.clone(),
            user: pg::user(),
            password: pg::password(),
            managed: false,
        }),
        ShipStatus::new(),
    );
    assert_eq!(
        late.ship_once(now).await.err().map(|e| e.code).as_deref(),
        Some("table_missing")
    );

    run_script(&dba, &script)
        .await
        .expect("the script after the reset");
    assert_eq!(layouts(&admin, &schema).await, [-2]);
    assert_eq!(late.ship_once(now).await.expect("ship").inserted, 3);
    let read = opened(addr, &schema, false)
        .await
        .expect("external")
        .query(
            &query(minute - MINUTE_MS, now, false),
            RETENTION,
            now,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(read.rows.iter().map(|r| r.totals.calls).sum::<u64>(), 6);
    assert_eq!(
        journal_state(&admin, &schema).await,
        journal,
        "the journal stays"
    );

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}

/// A partition of layout 1 that is not the UTC day its name says: named
/// another way than `<table>_pYYYYMMDD` (a job of the administrator), named
/// after another day or after no day at all, covering more than a day, or in
/// another schema (beside a table of the parent's schema that has its name).
/// The maintenance takes the day from the name and drops by it, so the
/// script and a node refuse the schema with nothing changed; a partition
/// that covers one day moves once it has the name of that day.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_partition_that_is_not_the_day_its_name_says_is_refused_until_it_is() {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let now = now_ms();
    let today = now.div_euclid(DAY_MS);
    let day = |d: i64| format!("FOR VALUES FROM ({}) TO ({})", d * DAY_MS, (d + 1) * DAY_MS);
    let cases = [
        (
            "named another way",
            format!("traffic_stats_minute_{}", stamp(today)),
            None,
            day(today),
        ),
        (
            "named after another day",
            format!("traffic_stats_minute_p{}", stamp(today - 365)),
            None,
            day(today),
        ),
        (
            "named after no day",
            "traffic_stats_minute_p20260231".to_string(),
            None,
            day(today),
        ),
        (
            "two days",
            format!("traffic_stats_minute_p{}", stamp(today)),
            None,
            format!(
                "FOR VALUES FROM ({}) TO ({})",
                today * DAY_MS,
                (today + 2) * DAY_MS
            ),
        ),
        (
            "in another schema",
            format!("traffic_stats_minute_p{}", stamp(today)),
            Some("x"),
            day(today),
        ),
    ];
    for (label, name, elsewhere, range) in cases {
        let schema = pg::unique_schema();
        let mut ddl = layout_1_ddl(&schema);
        let home = match elsewhere {
            Some(suffix) => {
                let other = format!("{schema}_{suffix}");
                // A table of the parent's schema under the name of the partition.
                ddl.push_str(&format!(
                    "CREATE SCHEMA \"{other}\";\n\
                     CREATE TABLE \"{schema}\".\"{name}\" (note text);\n\
                     INSERT INTO \"{schema}\".\"{name}\" VALUES ('not a partition');\n"
                ));
                other
            }
            None => schema.clone(),
        };
        ddl.push_str(&format!(
            "CREATE TABLE \"{home}\".\"{name}\" PARTITION OF \"{schema}\".traffic_stats_minute {range};\n"
        ));
        ddl.push_str(&layout_1_row(
            &schema,
            "traffic_stats_minute",
            "node-a",
            "stats.a",
            today * DAY_MS,
            3,
        ));
        pg::exec(&admin, &ddl).await;

        assert_eq!(
            opened(addr, &schema, true).await.err().as_deref(),
            Some("stats_schema_conflict"),
            "{label}"
        );
        let script = external_script(&schema, &pg::user(), now).unwrap();
        let dba = pg::admin().await;
        let (code, message, hint) = run_script(&dba, &script).await.expect_err(label);
        assert_eq!(code, "TFS02", "{label}: {message}");
        assert!(message.contains(&name), "{label}: {message}");
        assert!(
            hint.contains("traffic_stats_minute_pYYYYMMDD") && hint.contains("Odmowa TFS02"),
            "{label}: {hint}"
        );
        assert_eq!(
            relkind(&admin, &schema, "traffic_stats_minute")
                .await
                .as_deref(),
            Some("p"),
            "{label}"
        );
        assert_eq!(
            relkind(&admin, &schema, "traffic_minute").await,
            None,
            "{label}"
        );
        assert_eq!(
            rows_in(&admin, &schema, "traffic_stats_minute").await,
            1,
            "{label}"
        );
        if elsewhere.is_some() {
            assert_eq!(
                pg::scalar(
                    &admin,
                    &format!("SELECT count(*) FROM \"{schema}\".\"{name}\" WHERE note IS NOT NULL")
                )
                .await,
                1,
                "the table of the parent's schema keeps its name"
            );
        }

        if label == "named another way" {
            pg::exec(
                &admin,
                &format!(
                    "ALTER TABLE \"{schema}\".\"{name}\" RENAME TO \"traffic_stats_minute_p{}\"",
                    stamp(today)
                ),
            )
            .await;
            run_script(&dba, &script)
                .await
                .expect("the script after the rename");
            assert_eq!(
                parent_of(
                    &admin,
                    &schema,
                    &format!("traffic_minute_p{}", stamp(today))
                )
                .await
                .as_deref(),
                Some("traffic_minute")
            );
            assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 1);
        }
        pg::exec(
            &admin,
            &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
        )
        .await;
        if let Some(suffix) = elsewhere {
            pg::exec(
                &admin,
                &format!("DROP SCHEMA IF EXISTS \"{schema}_{suffix}\" CASCADE"),
            )
            .await;
        }
    }
}

/// Partitions of layout 2 that are not the day their names say (a job of
/// the administrator): one covering today under the name of a day past the
/// retention, and one in another schema under the name of an old day, beside
/// a table of that name in the schema of the statistics. The maintenance
/// counts neither as its day, drops neither (nor that table) and says so; the
/// rows stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn the_maintenance_keeps_a_partition_that_is_not_the_day_its_name_says() {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let schema = pg::unique_schema();
    let other = format!("{schema}_x");
    let now = now_ms();
    let today = now.div_euclid(DAY_MS);
    let history = opened(addr, &schema, true).await.expect("managed");
    let misnamed = format!("traffic_minute_p{}", stamp(today - 400));
    let elsewhere = format!("traffic_minute_p{}", stamp(today - 300));
    pg::exec(
        &admin,
        &format!(
            "CREATE TABLE \"{schema}\".\"{misnamed}\" PARTITION OF \"{schema}\".traffic_minute \
             FOR VALUES FROM ({}) TO ({});\n\
             CREATE SCHEMA \"{other}\";\n\
             CREATE TABLE \"{other}\".\"{elsewhere}\" PARTITION OF \"{schema}\".traffic_minute \
             FOR VALUES FROM ({}) TO ({});\n\
             CREATE TABLE \"{schema}\".\"{elsewhere}\" (note text);\n\
             INSERT INTO \"{schema}\".\"{elsewhere}\" VALUES ('not a partition');\n{}{}",
            today * DAY_MS,
            (today + 1) * DAY_MS,
            (today - 300) * DAY_MS,
            (today - 299) * DAY_MS,
            layout_1_row(
                &schema,
                "traffic_minute",
                "node-a",
                "stats.a",
                today * DAY_MS,
                3
            ),
            layout_1_row(
                &schema,
                "traffic_minute",
                "node-a",
                "stats.a",
                (today - 300) * DAY_MS,
                4
            ),
        ),
    )
    .await;

    let report = history.maintain(now, 48, 90).await;
    assert!(
        report.failed.iter().any(|f| f.code == "partition_mismatch"),
        "{report:?}"
    );
    assert!(
        !report.dropped.contains(&misnamed) && !report.dropped.contains(&elsewhere),
        "{report:?}"
    );
    assert_eq!(
        rows_in(&admin, &schema, "traffic_minute").await,
        2,
        "every row stays"
    );
    assert_eq!(
        parent_of(&admin, &schema, &misnamed).await.as_deref(),
        Some("traffic_minute")
    );
    assert_eq!(
        pg::scalar(
            &admin,
            &format!("SELECT count(*) FROM \"{schema}\".\"{elsewhere}\"")
        )
        .await,
        1,
        "the table of the schema of the statistics stays"
    );
    drop(history);
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{other}\" CASCADE"),
    )
    .await;
}

/// Six nodes of this build open one schema of layout 1 at once: the
/// migrations wait for each other under the advisory lock and read the layout
/// again, so every node opens it and the history moves once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn nodes_that_open_a_schema_of_layout_1_at_once_all_open_it() {
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let now = now_ms();
    let today = now.div_euclid(DAY_MS);
    for _ in 0..3 {
        let schema = pg::unique_schema();
        let mut ddl = layout_1_ddl(&schema);
        for day in today - 2..=today {
            ddl.push_str(&format!(
                "CREATE TABLE \"{schema}\".\"traffic_stats_minute_p{}\" PARTITION OF \"{schema}\".traffic_stats_minute \
                 FOR VALUES FROM ({}) TO ({});\n",
                stamp(day),
                day * DAY_MS,
                (day + 1) * DAY_MS
            ));
            ddl.push_str(&layout_1_row(
                &schema,
                "traffic_stats_minute",
                "node-a",
                "stats.a",
                day * DAY_MS,
                1,
            ));
        }
        pg::exec(&admin, &ddl).await;
        let opens: Vec<_> = (0..6)
            .map(|_| {
                let schema = schema.clone();
                tokio::spawn(async move { opened(addr, &schema, true).await.map(|_| ()) })
            })
            .collect();
        for open in opens {
            open.await.unwrap().expect("every node opens the schema");
        }
        assert_eq!(rows_in(&admin, &schema, "traffic_minute").await, 3);
        for day in today - 2..=today {
            assert_eq!(
                parent_of(&admin, &schema, &format!("traffic_minute_p{}", stamp(day)))
                    .await
                    .as_deref(),
                Some("traffic_minute")
            );
        }
        assert_eq!(layouts(&admin, &schema).await, [-2, -1]);
        pg::exec(
            &admin,
            &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
        )
        .await;
    }
}

/// A job that does not take the advisory lock (a cron job of the
/// administrator, made for layout 1) attaches a partition while a node moves
/// the schema: the move waits for it and takes it along under the new name, so
/// the maintenance knows its day and drops it past the retention, the old name
/// takes no partition any more, and the shipper writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_partition_attached_while_the_schema_moves_moves_with_it() {
    let schema = pg::unique_schema();
    let addr = pg::server_addr();
    let admin = pg::admin().await;
    let now = now_ms();
    let today = now.div_euclid(DAY_MS);
    let old_day = today - 5;
    let mut ddl = layout_1_ddl(&schema);
    ddl.push_str(&layout_1_row(
        &schema,
        "traffic_stats_minute",
        "node-a",
        "stats.a",
        today * DAY_MS,
        1,
    ));
    pg::exec(&admin, &ddl).await;

    let job = pg::admin().await;
    pg::exec(
        &job,
        &format!(
            "BEGIN; CREATE TABLE \"{schema}\".\"traffic_stats_minute_p{}\" PARTITION OF \"{schema}\".traffic_stats_minute \
             FOR VALUES FROM ({}) TO ({}); \
             INSERT INTO \"{schema}\".\"traffic_stats_minute_p{}\" VALUES ('{ORG}', 'inst', 'publish', 'stats.a', 'node-a', \
             {}, 1, 1, 0, 100, 100, 1000, 1000, '\\x'::bytea, '\\x'::bytea, 0)",
            stamp(old_day),
            old_day * DAY_MS,
            (old_day + 1) * DAY_MS,
            stamp(old_day),
            old_day * DAY_MS,
        ),
    )
    .await;
    let opening = tokio::spawn({
        let schema = schema.clone();
        async move { opened(addr, &schema, true).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    pg::exec(&job, "COMMIT").await;
    let history = opening.await.unwrap().expect("the node opens the schema");

    let moved = format!("traffic_minute_p{}", stamp(old_day));
    assert_eq!(
        parent_of(&admin, &schema, &moved).await.as_deref(),
        Some("traffic_minute")
    );
    assert_eq!(
        relkind(
            &admin,
            &schema,
            &format!("traffic_stats_minute_p{}", stamp(old_day))
        )
        .await,
        None
    );
    // The job runs again on the old name: there is no table to attach to.
    let again = admin
        .timed(admin.client().batch_execute(&format!(
            "CREATE TABLE \"{schema}\".\"traffic_stats_minute_p{}\" PARTITION OF \"{schema}\".traffic_stats_minute \
             FOR VALUES FROM ({}) TO ({})",
            stamp(today + 6),
            (today + 6) * DAY_MS,
            (today + 7) * DAY_MS
        )))
        .await;
    assert!(again.is_err(), "the old name takes no partition");

    let report = history.maintain(now, 48, 90).await;
    assert!(report.failed.is_empty(), "{report:?}");
    assert!(report.dropped.contains(&moved), "{report:?}");
    drop(history);

    let dir = tempfile::tempdir().unwrap();
    let store = node(&dir, "node-b");
    let recent = now.div_euclid(MINUTE_MS) * MINUTE_MS - 30 * MINUTE_MS;
    dump_minute(&store, recent, 2);
    let round = shipper(&store, addr, &schema)
        .ship_once(now)
        .await
        .expect("ship");
    assert_eq!(round.inserted, 3);

    pg::exec(
        &admin,
        &format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"),
    )
    .await;
}
