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
//     pump restart or broker restart (`BATCH` below is the pump's batch);
//   * per partition the first arrivals are in order;
//   * the routes are `running` again within 60 s of the fault going away.
//
// The scenarios share one broker and break it, so they take `EXCLUSIVE` and run
// one at a time. Run with `-- --ignored --test-threads=1` (the gate script does).
// =============================================================================

#[path = "bridges/common.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::task::JoinHandle;

use common::*;
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;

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
