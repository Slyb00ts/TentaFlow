// =============================================================================
// File: tests/bus_bridge_mqtt_chaos.rs - the MQTT bridge when things break
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 7, "Chaos" and "Asercje jakosci".
//
// Every scenario runs traffic in BOTH directions through the real runtime
// (supervisor + MQTT driver + engine) while something breaks, and then asserts
// the quality rules of the plan:
//
//   * every id arrives (0 lost), counted by unique (partition, sequence);
//   * duplicates stay within what at-least-once allows: at most one batch per
//     pump restart or broker restart (`BATCH` below is the pump's batch), and
//     at most 0.5 s of traffic after a failover (the 3-node test);
//   * per partition the first arrivals are in order;
//   * the routes are `running` again within 60 s of the fault going away.
//
// The scenarios share one broker and break it, so they take `EXCLUSIVE` and run
// one at a time. Run with `-- --ignored --test-threads=1` (the gate script does).
// =============================================================================

#[path = "bridges/common.rs"]
mod common;
#[path = "bridges/three_node.rs"]
mod three;

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::task::JoinHandle;

use common::*;
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;
use tentaflow_core::bus::ReplicationCoordinator;

/// One chaos scenario at a time: they break the one shared broker.
static EXCLUSIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The out pump's batch (`PumpLimits::default().max_batch_msgs`): a pump that
/// restarts sends again from the last committed offset, so one batch at most.
const BATCH: usize = 500;
const SIZE: usize = 256;
const WAIT: Duration = Duration::from_secs(60);

fn rate_of(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// ---------------------------------------------------------------------------
// Traffic in both directions through one bridge
// ---------------------------------------------------------------------------

struct FlowCfg {
    /// Messages a second TentaBus -> broker (two partitions share it).
    out_rate: u64,
    /// Messages a second broker -> TentaBus.
    in_rate: u64,
    seconds: u64,
    /// Where the bridge connects; traffic is made and read at the broker itself.
    bridge_addr: Addr,
    user: Option<(&'static str, &'static str)>,
}

struct Flow {
    rig: Arc<Rig>,
    sup: Arc<BridgeSupervisor>,
    bridge: Bridge,
    tap: Tap,
    out_topic: String,
    in_topic: String,
    out_task: JoinHandle<()>,
    in_task: JoinHandle<Result<(), String>>,
    out_total: u64,
    in_total: u64,
}

impl Flow {
    async fn start(b: &Brokers, cfg: FlowCfg) -> Flow {
        Self::start_with(b, cfg, "v5", 1, None).await
    }

    async fn start_with(
        b: &Brokers,
        cfg: FlowCfg,
        version: &str,
        out_qos: u8,
        request_timeout_ms: Option<u64>,
    ) -> Flow {
        let rig = Arc::new(Rig::new());
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let (out_topic, in_topic) = (format!("chaos.{run}.out"), format!("chaos.{run}.in"));
        let (mqtt_out, mqtt_in) = (format!("chaos/{run}/o"), format!("chaos/{run}/i"));
        rig.topic(&out_topic, 2);
        rig.topic(&in_topic, 1);
        let tap = Tap::start(
            b,
            &b.plain,
            &mqtt_out,
            TapOptions {
                store: false,
                clean: false,
                client_id: Some(format!("tap-{run}")),
                ..Default::default()
            },
        )
        .await;
        let mut def = BridgeDef::mqtt(&format!("chaos-{run}"), b, &cfg.bridge_addr, version)
            .route(RouteDef::out(&out_topic, &mqtt_out, out_qos))
            .route(RouteDef::inbound(&in_topic, &format!("{mqtt_in}/#"), 1));
        if let Some(ms) = request_timeout_ms {
            def = def.endpoint("request_timeout_ms", json!(ms));
        }
        if let Some((user, pass)) = cfg.user {
            def = def
                .auth(json!({"mechanism": "plain", "username": user}))
                .secret("password", pass);
        }
        let bridge = rig.create_bridge(def);
        rig.set_enabled(&bridge, true);
        let sup = rig.supervisor();
        assert!(
            wait_running(&sup, &bridge, 0, WAIT).await.is_some()
                && wait_running(&sup, &bridge, 1, WAIT).await.is_some(),
            "the bridge did not start: {:?}",
            snapshot_of(&sup, &bridge)
        );
        tokio::time::sleep(Duration::from_millis(500)).await;

        let out_total = cfg.out_rate * cfg.seconds / 2 * 2;
        let in_total = cfg.in_rate * cfg.seconds;
        let out_task = {
            let (rig, topic) = (rig.clone(), out_topic.clone());
            let per_partition = out_total / 2;
            let rate = cfg.out_rate;
            tokio::spawn(async move {
                let started = Instant::now();
                let mut next = 0u64;
                while next < per_partition {
                    let end = (next + 100).min(per_partition);
                    for p in 0..2 {
                        rig.publish_seq(&topic, p, next..end, SIZE, &[], false);
                    }
                    next = end;
                    let due = Duration::from_secs_f64(2.0 * next as f64 / rate as f64);
                    if let Some(wait) = due.checked_sub(started.elapsed()) {
                        tokio::time::sleep(wait).await;
                    }
                }
            })
        };
        let in_task = {
            let b = b.clone();
            let addr = b.plain.clone();
            let topic = format!("{mqtt_in}/x");
            tokio::spawn(async move {
                feed_paced(&b, &addr, true, in_total, 500, cfg.in_rate, move |i| Feed {
                    topic: topic.clone(),
                    payload: payload(0, i, SIZE),
                    props: Vec::new(),
                    content_type: None,
                    retain: false,
                    qos: 1,
                })
                .await
            })
        };
        Flow {
            rig,
            sup,
            bridge,
            tap,
            out_topic,
            in_topic,
            out_task,
            in_task,
            out_total,
            in_total,
        }
    }

    fn both_running(&self) -> bool {
        route_state(&self.sup, &self.bridge, 0) == Some(BridgeState::Running)
            && route_state(&self.sup, &self.bridge, 1) == Some(BridgeState::Running)
    }

    /// How long until both routes are `running`, from now.
    async fn recovery(&self, within: Duration) -> Option<Duration> {
        let started = Instant::now();
        wait_until(within, || self.both_running())
            .await
            .then(|| started.elapsed())
    }

    /// Lets the generators finish, waits for everything to arrive and returns
    /// the quality of what the broker saw (out) and of what the topic holds (in).
    async fn finish(self) -> (Quality, Quality) {
        self.out_task.await.expect("out generator");
        self.in_task
            .await
            .expect("in generator")
            .expect("every message of the feeder was acknowledged");
        let per_partition = self.out_total / 2;
        let mut last = (0usize, 0u64);
        let mut last_change = Instant::now();
        let started = Instant::now();
        let mut reported = Instant::now();
        loop {
            let seen = (self.tap.len(), self.rig.count(&self.in_topic));
            if reported.elapsed() > Duration::from_secs(10) {
                reported = Instant::now();
                let wire = quality(&self.tap.ids(), 2, per_partition);
                eprintln!(
                    "  [drain {:.0}s] wire total={} lost={} | topic {} of {} | {:?}",
                    started.elapsed().as_secs_f64(),
                    self.tap.len(),
                    wire.lost.len(),
                    seen.1,
                    self.in_total,
                    snapshot_of(&self.sup, &self.bridge).map(|s| s
                        .routes
                        .iter()
                        .map(|r| (r.direction.clone(), r.state, r.lag, r.msgs, r.errors))
                        .collect::<Vec<_>>())
                );
            }
            if seen != last {
                last = seen;
                last_change = Instant::now();
            }
            let wire = quality(&self.tap.ids(), 2, per_partition);
            if wire.lost.is_empty() && self.rig.count(&self.in_topic) >= self.in_total {
                break;
            }
            assert!(
                last_change.elapsed() < Duration::from_secs(90)
                    && started.elapsed() < Duration::from_secs(240),
                "no progress for 90 s or not drained in 240 s: wire {} of {} (lost {}), topic {} of {}; {:?}",
                self.tap.len(),
                self.out_total,
                wire.lost.len(),
                self.rig.count(&self.in_topic),
                self.in_total,
                snapshot_of(&self.sup, &self.bridge)
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // Let late duplicates land before they are counted.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let wire = quality(&self.tap.ids(), 2, per_partition);
        let ids = self.rig.ids_of(&self.in_topic);
        let inbound = quality(&ids, 1, self.in_total);
        self.sup.close(Duration::from_secs(5)).await;
        (wire, inbound)
    }
}

fn judge(label: &str, wire: &Quality, inbound: &Quality, wire_dups: usize, in_dups: usize) {
    eprintln!(
        "[{label}] wire: total={} unique={} dup={} lost={} order_violations={} | topic: total={} unique={} dup={} lost={} order_violations={}",
        wire.total, wire.unique, wire.duplicates, wire.lost.len(), wire.order_violations,
        inbound.total, inbound.unique, inbound.duplicates, inbound.lost.len(), inbound.order_violations,
    );
    assert!(
        wire.lost.is_empty(),
        "{label}: out lost {:?}",
        &wire.lost[..wire.lost.len().min(10)]
    );
    assert!(
        inbound.lost.is_empty(),
        "{label}: in lost {:?}",
        &inbound.lost[..inbound.lost.len().min(10)]
    );
    assert_eq!(
        wire.order_violations, 0,
        "{label}: out order per partition, e.g. {:?}",
        wire.order_examples
    );
    assert_eq!(
        inbound.order_violations, 0,
        "{label}: in order, e.g. {:?}",
        inbound.order_examples
    );
    assert!(
        wire.duplicates <= wire_dups,
        "{label}: {} out duplicates, bound {wire_dups}",
        wire.duplicates
    );
    assert!(
        inbound.duplicates <= in_dups,
        "{label}: {} in duplicates, bound {in_dups}",
        inbound.duplicates
    );
}

// ---------------------------------------------------------------------------
// The broker restarts under traffic, three times in a row
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_broker_restarts_three_times_under_traffic_in_both_directions() {
    let _one = EXCLUSIVE.lock().await;
    let b = brokers();
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 5_000);
    let flow = Flow::start(
        &b,
        FlowCfg {
            out_rate: rate,
            in_rate: rate,
            seconds: 40,
            bridge_addr: b.plain.clone(),
            user: None,
        },
    )
    .await;
    let mut recoveries = Vec::new();
    for n in 1..=3 {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let broker = b.clone();
        let away = tokio::task::spawn_blocking(move || broker.restart())
            .await
            .unwrap();
        let back = flow.recovery(WAIT).await.unwrap_or_else(|| {
            panic!(
                "restart {n}: not running 60 s after the broker came back: {:?}",
                snapshot_of(&flow.sup, &flow.bridge)
            )
        });
        eprintln!(
            "[restart {n}] broker away {:.1}s, both routes running {:.1}s after it listened",
            away.as_secs_f64(),
            back.as_secs_f64()
        );
        recoveries.push(back);
    }
    let (wire, inbound) = flow.finish().await;
    // Per restart: the out pump resends one batch; the broker may also resend
    // what the in route had not acknowledged.
    judge("broker restarts", &wire, &inbound, 3 * BATCH, 3 * 2 * BATCH);
}

// ---------------------------------------------------------------------------
// toxiproxy: slow, cut and starved connections
// ---------------------------------------------------------------------------

/// Runs 30 s of traffic through the proxy with `apply` in force from second 6
/// to second 18, then checks the quality rules.
async fn through_the_proxy(
    label: &str,
    rate: u64,
    wire_dups: usize,
    in_dups: usize,
    apply: impl FnOnce(
        &Toxiproxy,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
    window: Duration,
    lift: Option<Box<dyn FnOnce() + Send>>,
) {
    let _one = EXCLUSIVE.lock().await;
    let b = brokers();
    let proxy = Toxiproxy::new(&b);
    proxy.clear().await;
    let flow = Flow::start(
        &b,
        FlowCfg {
            out_rate: rate,
            in_rate: rate,
            seconds: 30,
            bridge_addr: Brokers::need("proxy", &b.proxy).clone(),
            user: None,
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    apply(&proxy).await;
    tokio::time::sleep(window).await;
    if let Some(lift) = lift {
        lift();
    }
    proxy.clear().await;
    let back = flow.recovery(WAIT).await;
    eprintln!("[{label}] fault lifted, both routes running again after {back:?}");
    assert!(
        back.is_some(),
        "{label}: not running 60 s after the fault went away: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound) = flow.finish().await;
    judge(label, &wire, &inbound, wire_dups, in_dups);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn half_a_second_of_latency_in_both_directions_loses_nothing() {
    through_the_proxy(
        "latency 500 ms",
        3_000,
        // No connection is lost: nothing may be sent twice.
        0,
        0,
        |p| {
            Box::pin(async move {
                p.add(
                    "lat-down",
                    "latency",
                    "downstream",
                    1.0,
                    json!({"latency": 500, "jitter": 50}),
                )
                .await;
                p.add(
                    "lat-up",
                    "latency",
                    "upstream",
                    1.0,
                    json!({"latency": 500, "jitter": 50}),
                )
                .await;
            })
        },
        Duration::from_secs(12),
        None,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn connection_resets_lose_nothing_and_the_bridge_comes_back() {
    // Three cuts of the connection, one per second of fault, each answered
    // with a reset by the proxy: every connection made in the window is reset.
    through_the_proxy(
        "reset_peer",
        5_000,
        4 * BATCH,
        8 * BATCH,
        |p| {
            Box::pin(async move {
                p.add(
                    "reset",
                    "reset_peer",
                    "downstream",
                    1.0,
                    json!({"timeout": 0}),
                )
                .await;
            })
        },
        Duration::from_secs(5),
        None,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_connection_that_dies_after_a_fixed_amount_of_data_loses_nothing() {
    // limit_data: every connection is closed after 300 KB in each direction
    // (about 1000 messages of this test), so the bridge reconnects over and
    // over for the whole window. The duplicates are one batch per cut, and the
    // number of cuts is the traffic of the window over 300 KB.
    through_the_proxy(
        "limit_data 300 KB",
        3_000,
        // 12 s x 3000 msg/s x ~300 B / 300 KB is about 36 cuts per direction.
        80 * BATCH,
        160 * BATCH,
        |p| {
            Box::pin(async move {
                p.add(
                    "lim-down",
                    "limit_data",
                    "downstream",
                    1.0,
                    json!({"bytes": 300_000}),
                )
                .await;
                p.add(
                    "lim-up",
                    "limit_data",
                    "upstream",
                    1.0,
                    json!({"bytes": 300_000}),
                )
                .await;
            })
        },
        Duration::from_secs(12),
        None,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn five_percent_of_the_connections_reset_at_random_loses_nothing() {
    // toxiproxy cannot drop packets; the closest it offers is a toxic that
    // applies to a share of the connections (`toxicity`). Here 5 % of the
    // connections are reset 300 ms after they are made, while 30 % are cut
    // after 150 KB (`limit_data`), so the bridge reconnects all the time.
    through_the_proxy(
        "reset_peer 5%",
        3_000,
        80 * BATCH,
        160 * BATCH,
        |p| {
            Box::pin(async move {
                p.add(
                    "reset5",
                    "reset_peer",
                    "downstream",
                    0.05,
                    json!({"timeout": 300}),
                )
                .await;
                p.add(
                    "cut",
                    "limit_data",
                    "downstream",
                    0.3,
                    json!({"bytes": 150_000}),
                )
                .await;
            })
        },
        Duration::from_secs(12),
        None,
    )
    .await;
}

/// Unfreezes the broker container when it goes out of scope, also on a panic.
struct Paused(String);

impl Drop for Paused {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["unpause", &self.0])
            .output();
    }
}

/// The broker stops reading but keeps its TCP connections open (`docker pause`
/// freezes the process; the kernel still accepts and buffers). The socket
/// buffers of the bridge fill and a write blocks. The route must notice within
/// its request timeout (30 s) plus slack, record the error, and be `running`
/// again once the broker is unfrozen. QoS 0 at a rate that fills the buffers in
/// seconds (a QoS 1 window never lets enough data out); QoS 0 gives no delivery
/// promise, so no loss is counted. Both wire versions.
///
/// The route-level bound here is the request timeout, not the network timeout:
/// the driver keeps the unanswered messages across a reconnect, so the event
/// loop giving up on the stuck write (10 s, vendored rumqttc patch 3) is not
/// visible in the route state. That timeout is pinned by the driver test
/// `a_peer_that_stops_reading_ends_a_stuck_write_with_the_network_timeout`.
/// toxiproxy cannot make this fault: its `timeout` toxic keeps reading and
/// buffers in memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_frozen_broker_is_noticed_and_the_route_recovers_when_it_wakes() {
    for version in ["v5", "v3"] {
        let _one = EXCLUSIVE.lock().await;
        let b = brokers();
        let flow = Flow::start_with(
            &b,
            FlowCfg {
                out_rate: 30_000,
                in_rate: 500,
                seconds: 120,
                bridge_addr: b.plain.clone(),
                user: None,
            },
            version,
            0,
            None,
        )
        .await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let frozen = Paused(b.container().to_string());
        docker(&["pause", &frozen.0]);
        let applied = Instant::now();
        // A stuck write leaves the state at `running`, so the sign of the
        // timeout is the error the route records.
        let noticed = wait_until(Duration::from_secs(60), || {
            route_state(&flow.sup, &flow.bridge, 0) != Some(BridgeState::Running)
                || route_error_code(&flow.sup, &flow.bridge, 0).is_some()
        })
        .await;
        let after = applied.elapsed();
        eprintln!(
            "[frozen broker {version}] the out route noticed after {after:?}: {noticed}, error {:?}",
            route_error_code(&flow.sup, &flow.bridge, 0)
        );
        drop(frozen);
        assert!(
            noticed && after < Duration::from_secs(40),
            "{version}: a frozen broker was not noticed within 40 s ({noticed}, {after:?}); {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
        let back = flow.recovery(WAIT).await;
        eprintln!(
            "[frozen broker {version}] broker unfrozen, both routes running again after {back:?}"
        );
        flow.out_task.abort();
        flow.in_task.abort();
        let state = snapshot_of(&flow.sup, &flow.bridge);
        flow.sup.close(Duration::from_secs(5)).await;
        assert!(back.is_some(), "{version}: not running again: {state:?}");
    }
}

/// Real packet loss: `tc netem` in the network namespace of the proxy
/// container (needs the image named by TENTAFLOW_BRIDGE_NETEM_IMAGE, default
/// `nicolaka/netshoot`, and `docker run --cap-add NET_ADMIN`). Skipped when the
/// image is not there: the gate script pulls it when it can.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn five_percent_packet_loss_between_the_bridge_and_the_broker_loses_nothing() {
    let image = std::env::var("TENTAFLOW_BRIDGE_NETEM_IMAGE")
        .unwrap_or_else(|_| "nicolaka/netshoot".to_string());
    let have = std::process::Command::new("docker")
        .args(["image", "inspect", &image])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !have {
        // The gate script sets BRIDGE_NETEM=1 and pulls the image; a run that
        // asked for the scenario must not pass without it.
        assert!(
            std::env::var("BRIDGE_NETEM").as_deref() != Ok("1"),
            "BRIDGE_NETEM=1 but the image {image} for tc netem is not present"
        );
        eprintln!("skipped: the image {image} for tc netem is not present");
        return;
    }
    let netem = move |image: String, args: Vec<&'static str>| {
        let mut full = vec![
            "run",
            "--rm",
            "--cap-add",
            "NET_ADMIN",
            "--network",
            "container:tf-bridge-toxiproxy",
            image.as_str(),
            "tc",
            "qdisc",
        ];
        full.extend(args);
        docker(&full)
    };
    let (on, off) = (image.clone(), image);
    through_the_proxy(
        "netem loss 5%",
        1_000,
        // A lost packet is retransmitted by TCP; connections that give up
        // cost one batch each.
        40 * BATCH,
        80 * BATCH,
        move |_| {
            Box::pin(async move {
                netem(
                    on,
                    vec!["replace", "dev", "eth0", "root", "netem", "loss", "5%"],
                );
            })
        },
        Duration::from_secs(15),
        // The qdisc is lifted with the window, before the recovery is timed.
        Some(Box::new(move || {
            let _ = std::process::Command::new("docker")
                .args([
                    "run",
                    "--rm",
                    "--cap-add",
                    "NET_ADMIN",
                    "--network",
                    "container:tf-bridge-toxiproxy",
                    off.as_str(),
                    "tc",
                    "qdisc",
                    "del",
                    "dev",
                    "eth0",
                    "root",
                ])
                .output();
        })),
    )
    .await;
}

// ---------------------------------------------------------------------------
// The broker starts refusing the login in the middle of a run
// ---------------------------------------------------------------------------

fn rotate_password(b: &Brokers, to: &str) {
    docker(&[
        "exec",
        b.container(),
        "mosquitto_passwd",
        "-b",
        "/mosquitto/passwd",
        "rot",
        to,
    ]);
    docker(&["kill", "-s", "HUP", b.container()]);
}

struct RestorePassword(Brokers);

impl Drop for RestorePassword {
    fn drop(&mut self) {
        rotate_password(&self.0, "rot1");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_password_changes_at_the_broker_in_the_middle_of_a_run() {
    let _one = EXCLUSIVE.lock().await;
    let b = brokers();
    let _restore = RestorePassword(b.clone());
    rotate_password(&b, "rot1");
    let proxy = Toxiproxy::new(&b);
    proxy.clear().await;
    let flow = Flow::start(
        &b,
        FlowCfg {
            out_rate: 3_000,
            in_rate: 3_000,
            seconds: 40,
            bridge_addr: Brokers::need("proxy", &b.proxy).clone(),
            user: Some(("rot", "rot1")),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(5)).await;

    // The broker changes the password, then every connection is cut once: the
    // bridge reconnects with the old one.
    let rotated_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    rotate_password(&b, "rot2");
    proxy.enable(false).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    proxy.enable(true).await;
    let refused = wait_until(Duration::from_secs(120), || {
        route_state(&flow.sup, &flow.bridge, 0) == Some(BridgeState::AccessRefused)
            && route_state(&flow.sup, &flow.bridge, 1) == Some(BridgeState::AccessRefused)
    })
    .await;
    assert!(
        refused,
        "both routes should say access_refused: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The route's error counter keeps counting the pump's retries against the
    // paused access; what must stop is the traffic to the broker.
    let attempts = b.refused_logins_since(rotated_unix);
    assert!(attempts >= 1, "the broker never refused the old password");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(
        b.refused_logins_since(rotated_unix),
        attempts,
        "no further login while the access is refused"
    );
    // Traffic piles up behind the bridge, in TentaBus and at the broker's session.
    let held = flow.rig.count(&flow.in_topic);
    eprintln!("[auth] refused; topic of the in route holds {held} while the broker keeps the rest");

    // The operator gives the bridge the new password: it connects and drains.
    flow.rig.set_secret(&flow.bridge, "password", "rot2");
    let back = flow.recovery(WAIT).await;
    eprintln!("[auth] new password set, both routes running after {back:?}");
    assert!(
        back.is_some(),
        "not running after the right password: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound) = flow.finish().await;
    judge("auth", &wire, &inbound, 4 * BATCH, 8 * BATCH);
}

// ---------------------------------------------------------------------------
// kill -9 of the node while it pumps
// ---------------------------------------------------------------------------

/// The node of the process-level tests: this binary started again by
/// `loop_scenario` with `TF_BRIDGE_CHILD=1`. A plain run of it does nothing.
#[test]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
fn child_node() {
    if std::env::var(CHILD_ENV).is_err() {
        return;
    }
    child_main();
}

pub fn child_args() -> Vec<String> {
    [
        "--exact",
        "child_node",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn kill_9_of_the_node_during_pumping_loses_nothing() {
    let _one = EXCLUSIVE.lock().await;
    let b = brokers();
    let total = rate_of("TENTAFLOW_BRIDGE_CHAOS_KILL_TOTAL", 100_000);
    let kills = 2;
    let report = loop_scenario(
        &b,
        &LoopSpec {
            total,
            size: SIZE,
            restarts: 0,
            kills,
            rate: 5_000,
            broker: b.plain.clone(),
            child_args: child_args(),
            limit: Duration::from_secs(240),
        },
    )
    .await;
    eprintln!("[kill -9] {}", report.summary());
    assert!(
        report.wire.lost.is_empty(),
        "out lost {:?}",
        &report.wire.lost[..report.wire.lost.len().min(10)]
    );
    assert!(
        report.inbound.lost.is_empty(),
        "in lost {:?}",
        &report.inbound.lost[..report.inbound.lost.len().min(10)]
    );
    assert_eq!(report.wire.order_violations, 0);
    assert_eq!(report.inbound.order_violations, 0);
    // A killed pump sends again from its committed offset: one batch each time
    // at most on the wire; the in route's unacknowledged messages come back too.
    // Net of what topic A holds twice itself (see `LoopReport::source`).
    let wire_dups = report
        .wire
        .duplicates
        .saturating_sub(report.source.duplicates);
    assert!(
        wire_dups <= kills * BATCH,
        "{wire_dups} duplicates on the wire of the bridge ({} gross, {} from the source)",
        report.wire.duplicates,
        report.source.duplicates
    );
    assert!(
        report
            .inbound
            .duplicates
            .saturating_sub(report.source.duplicates)
            <= kills * 3 * BATCH,
        "{} duplicates in the topic",
        report.inbound.duplicates
    );
    for e in &report.events {
        assert!(
            e.recovery < WAIT,
            "{} took {:?} to run again",
            e.kind,
            e.recovery
        );
    }
}

/// G-0 at a size a gate run can afford: the same loop with three broker
/// restarts and one kill -9. The full 1 000 000 messages run in the perf bench
/// (`benches/bus_bridge_perf.rs`, `G-0`).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn three_broker_restarts_and_a_kill_9_lose_nothing_from_topic_to_broker_to_topic() {
    let _one = EXCLUSIVE.lock().await;
    let b = brokers();
    let total = rate_of("TENTAFLOW_BRIDGE_CHAOS_LOOP_TOTAL", 200_000);
    let report = loop_scenario(
        &b,
        &LoopSpec {
            total,
            size: 1024,
            restarts: 3,
            kills: 1,
            rate: rate_of("TENTAFLOW_BRIDGE_CHAOS_LOOP_RATE", 0),
            broker: b.plain.clone(),
            child_args: child_args(),
            limit: Duration::from_secs(1800),
        },
    )
    .await;
    eprintln!("[g-0 small] {}", report.summary());
    assert!(
        report.wire.lost.is_empty(),
        "out lost {:?}",
        &report.wire.lost[..report.wire.lost.len().min(10)]
    );
    assert!(
        report.inbound.lost.is_empty(),
        "in lost {:?}",
        &report.inbound.lost[..report.inbound.lost.len().min(10)]
    );
    assert_eq!(report.wire.order_violations, 0);
    assert_eq!(report.inbound.order_violations, 0);
    let events = report.events.len();
    let wire_dups = report
        .wire
        .duplicates
        .saturating_sub(report.source.duplicates);
    assert!(
        wire_dups <= events * BATCH,
        "{wire_dups} duplicates on the wire of the bridge ({} gross, {} from the source)",
        report.wire.duplicates,
        report.source.duplicates
    );
    assert!(
        report
            .inbound
            .duplicates
            .saturating_sub(report.source.duplicates)
            <= events * 3 * BATCH,
        "{} duplicates in the topic",
        report.inbound.duplicates
    );
    for e in &report.events {
        assert!(
            e.recovery < WAIT,
            "{} took {:?} to run again",
            e.kind,
            e.recovery
        );
    }
}

// ---------------------------------------------------------------------------
// 3 nodes in process: the leadership moves, the bridge follows it
// ---------------------------------------------------------------------------
// The cluster is the one of `bus_replication_three_node.rs` (`bridges/three_node.rs`):
// three engines, a duplex transport, a shared fake ledger. The bridge is the same
// row on every node (copied the way the ledger replicates it) and its out route
// reads `orders`, which the leader of the partition pumps to the broker.
//
// One limit of the harness: a process keeps ONE bridge supervisor per instance id
// (`supervisor::instance_locks`, so that a restarted engine does not run beside its
// predecessor), and the three nodes share the instance id of the suite. So the
// supervisor runs on the node that leads, and a transfer moves it: the old one
// is closed (the pump stops, the connection is closed), the new one is started on
// the new leader. The resume time measured here therefore includes the start of a
// supervisor, which a real node already has running (it pays its 2 s tick instead).

fn copy_rows(
    src: &tentaflow_core::db::DbPool,
    dst: &tentaflow_core::db::DbPool,
    table: &str,
    filter: &str,
    param: &str,
    skip: &[&str],
) {
    let rows = {
        let conn = src.write().expect("source db");
        let cols: Vec<String> = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|c| !skip.contains(&c.as_str()))
            .collect();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM {table} WHERE {filter}",
                cols.join(",")
            ))
            .unwrap();
        let n = cols.len();
        let rows: Vec<Vec<rusqlite::types::Value>> = stmt
            .query_map([param], |r| (0..n).map(|i| r.get(i)).collect())
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        (cols, rows)
    };
    let conn = dst.write().expect("destination db");
    let marks = vec!["?"; rows.0.len()].join(",");
    for row in rows.1 {
        conn.execute(
            &format!(
                "INSERT OR REPLACE INTO {table} ({}) VALUES ({marks})",
                rows.0.join(",")
            ),
            rusqlite::params_from_iter(row.iter()),
        )
        .unwrap_or_else(|e| panic!("copy into {table}: {e}"));
    }
}

fn copy_bridge(from: &three::TestNode, to: &three::TestNode, bridge: &Bridge) {
    copy_rows(
        &from.db,
        &to.db,
        "api_keys",
        "uid = ?1",
        &bridge.key_uid,
        &["id"],
    );
    copy_rows(
        &from.db,
        &to.db,
        "bus_bridges",
        "bridge_id = ?1",
        &bridge.id,
        &[],
    );
    copy_rows(
        &from.db,
        &to.db,
        "bus_bridge_secrets",
        "bridge_id = ?1",
        &bridge.id,
        &[],
    );
}

async fn transfer_to(nodes: &[three::TestNode], from: usize, to: usize) -> u32 {
    let (manager, target) = (nodes[from].manager.clone(), nodes[to].id.clone());
    // The new leader's handle and its replicas' progress settle a moment after
    // its role does: asked too early the answer is "no assignment yet".
    for _ in 0..80 {
        let (m, t) = (manager.clone(), target.clone());
        let done = tokio::task::spawn_blocking(move || {
            tentaflow_core::bus::ReplicationCoordinator::transfer_leader(
                &*m,
                three::ORG,
                three::TOPIC,
                0,
                &t,
            )
        })
        .await
        .expect("transfer task");
        match done {
            Err(tentaflow_core::bus::ReplError::NoAssignment { .. })
            | Err(tentaflow_core::bus::ReplError::NotAReplica { .. })
            | Err(tentaflow_core::bus::ReplError::TransferTargetBehind { .. }) => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
            Ok(epoch) => return epoch,
            Err(e) => panic!("transfer {} -> {}: {e:?}", nodes[from].id, nodes[to].id),
        }
    }
    panic!("the transfer to {target} kept being refused");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn leadership_moves_round_the_cluster_in_a_loop_and_the_bridge_on_the_leader_loses_nothing() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tentaflow_core::bus::topics::Acks;

    let _one = EXCLUSIVE.lock().await;
    let b = brokers();
    let (nodes, _ledger, _registry) = three::build_cluster(1, Acks::Quorum).await;
    assert!(
        three::wait_for_hello_handshake(&nodes, 1, Duration::from_secs(30)).await,
        "replication never came up"
    );
    let nodes = Arc::new(nodes);
    let rigs: Vec<Rig> = nodes
        .iter()
        .map(|n| {
            Rig::from_parts(
                n.svc.clone(),
                n.db.clone(),
                three::TEST_INSTANCE_ID,
                three::ORG,
            )
        })
        .collect();

    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let mqtt = format!("failover/{run}");
    let tap = Tap::start(
        &b,
        &b.plain,
        &mqtt,
        TapOptions {
            store: false,
            clean: false,
            client_id: Some(format!("tap-{run}")),
            ..Default::default()
        },
    )
    .await;
    let bridge = rigs[0].create_bridge(
        BridgeDef::mqtt(&format!("fo-{run}"), &b, &b.plain, "v5").route(RouteDef::out(
            three::TOPIC,
            &mqtt,
            1,
        )),
    );
    rigs[0].set_enabled(&bridge, true);
    for to in 1..3 {
        copy_bridge(&nodes[0], &nodes[to], &bridge);
    }

    // Traffic: 2000 msg/s through whichever node leads, retried across a
    // handover (the topic's dedup key makes a retried record harmless).
    let rate = 2_000u64;
    let leader = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let generator = {
        let (nodes, leader, stop) = (nodes.clone(), leader.clone(), stop.clone());
        tokio::spawn(async move {
            let started = Instant::now();
            let mut next = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let end = next + 50;
                let records: Vec<_> = (next..end)
                    .map(|seq| tentaflow_core::bus::PublishRecord {
                        key: Some(bytes::Bytes::from(format!("k-{seq}"))),
                        headers: Vec::new(),
                        payload: payload(0, seq, SIZE),
                        timestamp_ms: now_ms(),
                        schema_id: 0,
                        seq: None,
                    })
                    .collect();
                loop {
                    let node = &nodes[leader.load(Ordering::Relaxed)];
                    let sent = node
                        .svc
                        .publish_async(
                            &three::ctx(),
                            three::TOPIC,
                            tentaflow_core::bus::PublishBatch {
                                partition: Some(0),
                                producer: None,
                                records: records.clone(),
                            },
                        )
                        .await;
                    if sent.is_ok() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                next = end;
                let due = Duration::from_secs_f64(next as f64 / rate as f64);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    tokio::time::sleep(wait).await;
                }
            }
            next
        })
    };

    let mut current = 0usize;
    let mut sup = rigs[0].supervisor();
    assert!(
        wait_running(&sup, &bridge, 0, WAIT).await.is_some(),
        "the bridge did not start on A: {:?}",
        snapshot_of(&sup, &bridge)
    );
    let transfers = rate_of("TENTAFLOW_BRIDGE_CHAOS_TRANSFERS", 6) as usize;
    let mut resumes = Vec::new();
    for step in 1..=transfers {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let to = (current + 1) % 3;
        let started = Instant::now();
        let epoch = transfer_to(&nodes, current, to).await;
        assert!(
            wait_until(Duration::from_secs(10), || nodes[to].manager.role(
                three::ORG,
                three::TOPIC,
                0
            )
                == tentaflow_core::bus::PartitionRole::Leader { epoch })
            .await,
            "{} never led",
            nodes[to].id
        );
        leader.store(to, Ordering::Relaxed);
        let handed = started.elapsed();
        sup.close(Duration::from_secs(3)).await;
        let quiet = tap.len();
        let moved = Instant::now();
        sup = rigs[to].supervisor();
        let resumed = wait_until(Duration::from_secs(30), || tap.len() > quiet + 10).await;
        let resume = started.elapsed();
        eprintln!(
            "[failover {step}] {} -> {} epoch {epoch}: handover {:.2}s, new supervisor to first message {:.2}s, total {:.2}s",
            nodes[current].id,
            nodes[to].id,
            handed.as_secs_f64(),
            moved.elapsed().as_secs_f64(),
            resume.as_secs_f64()
        );
        assert!(
            resumed,
            "the pump on {} did not resume: {:?}",
            nodes[to].id,
            snapshot_of(&sup, &bridge)
        );
        assert!(
            resume < Duration::from_secs(15),
            "resume took {resume:?}, the gate is 15 s"
        );
        resumes.push(resume);
        current = to;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    stop.store(true, Ordering::Relaxed);
    let total = generator.await.expect("generator");
    let drained = wait_until(Duration::from_secs(60), || {
        quality(&tap.ids(), 1, total).lost.is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let wire = quality(&tap.ids(), 1, total);
    eprintln!(
        "[failover] {} transfers, resumes {:?}: wire total={} unique={} dup={} lost={} order_violations={}",
        transfers,
        resumes.iter().map(|d| format!("{:.2}s", d.as_secs_f64())).collect::<Vec<_>>(),
        wire.total, wire.unique, wire.duplicates, wire.lost.len(), wire.order_violations
    );
    assert!(
        drained && wire.lost.is_empty(),
        "lost {:?}",
        &wire.lost[..wire.lost.len().min(10)]
    );
    assert_eq!(wire.order_violations, 0);
    // At most half a second of traffic per handover (the window of unreplicated
    // commits) or one pump batch, whichever is larger.
    let bound = transfers * (rate as usize / 2).max(BATCH);
    assert!(
        wire.duplicates <= bound,
        "{} duplicates, bound {bound}",
        wire.duplicates
    );
    sup.close(Duration::from_secs(3)).await;
    three::shutdown_all(&nodes);
}

/// Puts the scaled timers of the 3-node harness back, also when a scenario
/// panics, so the next scenario of the process does not inherit production ones.
struct ProductionTimers;

impl ProductionTimers {
    fn on() -> Self {
        three::use_production_timers(true);
        Self
    }
}

impl Drop for ProductionTimers {
    fn drop(&mut self) {
        three::use_production_timers(false);
    }
}

/// G-F, node loss: the node that leads the partition (and runs the pump) dies
/// without a farewell. Three nodes, a supervisor on each (the pump runs only
/// where the partition is led), the production timers of replication (lease
/// 3 s, lease check 500 ms, assignment poll 1 s, the real election). The leader
/// node is cut out of the transport and torn down the way the replication suite
/// simulates `kill -9` (manager shutdown, no handover), together with its
/// supervisor. Measured: from that instant to the first message that reaches the
/// broker through the pump of a survivor. Gate: at most 15 s, nothing lost, at
/// most 0.5 s of traffic repeated. The OS-level part of a kill (a socket closed
/// by the kernel, a half-written disk page) is not reproduced in one process.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_loss_of_the_leader_node_is_replaced_and_the_pump_resumes_within_15_seconds() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tentaflow_core::bus::topics::Acks;

    let _one = EXCLUSIVE.lock().await;
    let _timers = ProductionTimers::on();
    let b = brokers();
    let (nodes, _ledger, registry) = three::build_cluster(1, Acks::Quorum).await;
    assert!(
        three::wait_for_hello_handshake(&nodes, 1, Duration::from_secs(60)).await,
        "replication never came up"
    );
    let nodes = Arc::new(nodes);
    let rigs: Vec<Rig> = nodes
        .iter()
        .map(|n| {
            Rig::from_parts(
                n.svc.clone(),
                n.db.clone(),
                three::TEST_INSTANCE_ID,
                three::ORG,
            )
        })
        .collect();

    let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
    let mqtt = format!("nodeloss/{run}");
    let tap = Tap::start(
        &b,
        &b.plain,
        &mqtt,
        TapOptions {
            store: false,
            clean: false,
            client_id: Some(format!("tap-{run}")),
            ..Default::default()
        },
    )
    .await;
    let bridge = rigs[0].create_bridge(
        BridgeDef::mqtt(&format!("nl-{run}"), &b, &b.plain, "v5").route(RouteDef::out(
            three::TOPIC,
            &mqtt,
            1,
        )),
    );
    rigs[0].set_enabled(&bridge, true);
    for to in 1..3 {
        copy_bridge(&nodes[0], &nodes[to], &bridge);
    }
    let mut sups: Vec<_> = rigs.iter().map(|r| Some(r.supervisor())).collect();

    // 2000 msg/s through the nodes that are alive; a publish a node refuses
    // (it is not the leader yet) is retried on the next one.
    let rate = 2_000u64;
    let dead = Arc::new(AtomicUsize::new(usize::MAX));
    let stop = Arc::new(AtomicBool::new(false));
    let generator = {
        let (nodes, dead, stop) = (nodes.clone(), dead.clone(), stop.clone());
        tokio::spawn(async move {
            let started = Instant::now();
            let mut next = 0u64;
            let mut turn = 0usize;
            while !stop.load(Ordering::Relaxed) {
                let end = next + 50;
                let records: Vec<_> = (next..end)
                    .map(|seq| tentaflow_core::bus::PublishRecord {
                        key: Some(bytes::Bytes::from(format!("k-{seq}"))),
                        headers: Vec::new(),
                        payload: payload(0, seq, SIZE),
                        timestamp_ms: now_ms(),
                        schema_id: 0,
                        seq: None,
                    })
                    .collect();
                loop {
                    turn += 1;
                    let index = turn % 3;
                    if index == dead.load(Ordering::Relaxed) {
                        continue;
                    }
                    let sent = tokio::time::timeout(
                        Duration::from_secs(3),
                        nodes[index].svc.publish_async(
                            &three::ctx(),
                            three::TOPIC,
                            tentaflow_core::bus::PublishBatch {
                                partition: Some(0),
                                producer: None,
                                records: records.clone(),
                            },
                        ),
                    )
                    .await;
                    if matches!(sent, Ok(Ok(_))) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                next = end;
                let due = Duration::from_secs_f64(next as f64 / rate as f64);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    tokio::time::sleep(wait).await;
                }
            }
            next
        })
    };

    let up = wait_until(WAIT, || {
        route_state(sups[0].as_ref().unwrap(), &bridge, 0) == Some(BridgeState::Running)
    })
    .await;
    assert!(
        up,
        "the pump did not start on the leader: {:?}",
        snapshot_of(sups[0].as_ref().unwrap(), &bridge)
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    let before = tap.len();
    assert!(before > 1_000, "no traffic before the kill: {before}");

    // The kill: out of the transport, manager torn down, supervisor gone.
    registry.remove_node("A");
    let killed = Instant::now();
    dead.store(0, Ordering::Relaxed);
    nodes[0].manager.shutdown();
    sups[0]
        .take()
        .expect("supervisor of A")
        .close(Duration::from_secs(3))
        .await;
    let quiet = tap.len();

    let mut led_after = None;
    let resumed = wait_until(Duration::from_secs(60), || {
        if led_after.is_none() {
            let led = (1..3).any(|i| {
                matches!(
                    nodes[i].manager.role(three::ORG, three::TOPIC, 0),
                    tentaflow_core::bus::PartitionRole::Leader { epoch } if epoch > 1
                )
            });
            if led {
                led_after = Some(killed.elapsed());
            }
        }
        tap.len() > quiet + 10
    })
    .await;
    let resume = killed.elapsed();
    eprintln!(
        "[g-f node loss] leader A killed: a survivor led after {:?}, first message through the new pump after {:.2}s (gate 15 s)",
        led_after,
        resume.as_secs_f64()
    );
    assert!(
        resumed && resume < Duration::from_secs(15),
        "the pump resumed after {resume:?} (resumed {resumed}), the gate is 15 s: {:?}",
        sups.iter()
            .flatten()
            .map(|s| snapshot_of(s, &bridge))
            .collect::<Vec<_>>()
    );

    tokio::time::sleep(Duration::from_secs(3)).await;
    stop.store(true, Ordering::Relaxed);
    let total = generator.await.expect("generator");
    let drained = wait_until(Duration::from_secs(60), || {
        quality(&tap.ids(), 1, total).lost.is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let wire = quality(&tap.ids(), 1, total);
    eprintln!(
        "[g-f node loss] wire total={} unique={} dup={} lost={} order_violations={}",
        wire.total,
        wire.unique,
        wire.duplicates,
        wire.lost.len(),
        wire.order_violations
    );
    assert!(
        drained && wire.lost.is_empty(),
        "lost {:?}",
        &wire.lost[..wire.lost.len().min(10)]
    );
    assert_eq!(wire.order_violations, 0);
    // Half a second of traffic, or one pump batch when that is more.
    let bound = (rate as usize / 2).max(BATCH);
    assert!(
        wire.duplicates <= bound,
        "{} duplicates, bound {bound}",
        wire.duplicates
    );
    for sup in sups.iter().flatten() {
        sup.close(Duration::from_secs(3)).await;
    }
    three::shutdown_all(&nodes);
}
