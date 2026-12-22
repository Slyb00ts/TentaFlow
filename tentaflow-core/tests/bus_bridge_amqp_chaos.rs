// =============================================================================
// File: tests/bus_bridge_amqp_chaos.rs - the AMQP bridge when things break
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 17.10, "Chaos". The counterpart of
// `bus_bridge_mqtt_chaos.rs`: every scenario runs traffic in BOTH directions
// through the real runtime (supervisor + AMQP driver + engine) against the
// RabbitMQ of `tests/bridges/docker-compose.yml` while something breaks, and
// then asserts the quality rules of the plan:
//
//   * every id arrives at least once (0 lost), counted by unique
//     (partition, sequence);
//   * duplicates stay within what at-least-once allows: at most one pump batch
//     (out) and one prefetch window (in) per lost connection;
//   * per partition the first arrivals are in order;
//   * the bridge is flowing again by itself within a stated bound after the
//     fault goes away (both routes `running` and new messages moving).
//
// What breaks: `docker restart` of the broker, three times, during traffic.
//
// The foreign clients (the reader of the out queue and the feeder of the in
// queue) are lapin clients of this file that survive a broker restart: they
// reconnect, and the reader acknowledges a message only after it recorded it,
// so what the broker held at the moment of a fault is redelivered, never lost.
//
// The scenarios share one broker and break it, so they take `EXCLUSIVE` and run
// one at a time. Run with `-- --ignored --test-threads=1` (the gate script does).
// =============================================================================

#[path = "bridges/common.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::json;
use tokio::task::JoinHandle;

use common::*;
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;

/// One chaos scenario at a time: they break the one shared broker.
static EXCLUSIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The out pump's batch (`DEFAULT_MAX_BATCH_MSGS`): a pump that loses its
/// connection sends again from the last committed offset, so one batch at most.
const BATCH: usize = 1000;
/// The in route's default prefetch: what the broker may hold unacknowledged,
/// and so redeliver after a lost connection.
const PREFETCH: usize = 500;
/// What the reader of the out queue holds unacknowledged.
const TAP_PREFETCH: u16 = 200;
/// Duplicates one lost connection may cost on the out wire: the pump's batch,
/// plus what the reader had not acknowledged when its own connection went.
const WIRE_PER_LOSS: usize = BATCH + TAP_PREFETCH as usize;
/// Duplicates one lost connection may cost in the topic: the unacknowledged
/// window, and the batch the pump had already written but not acknowledged.
const IN_PER_LOSS: usize = 2 * PREFETCH;
const SIZE: usize = 256;
/// The bound of "recovers by itself": the pump backoff caps at 60 s.
const WAIT: Duration = Duration::from_secs(60);
const HEARTBEAT_S: u64 = 5;

fn rate_of(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// ---------------------------------------------------------------------------
// Foreign clients that survive the broker going away
// ---------------------------------------------------------------------------

/// A connection URI with a short heartbeat, so a frozen broker is noticed in
/// seconds and not after the default minute.
fn quick_uri(b: &AmqpBrokers) -> String {
    format!(
        "{}?heartbeat={HEARTBEAT_S}",
        b.uri(&b.user, &b.pass, &b.vhost)
    )
}

async fn connect_quick(b: &AmqpBrokers) -> Result<lapin::Connection, String> {
    match tokio::time::timeout(
        Duration::from_secs(15),
        lapin::Connection::connect(&quick_uri(b), lapin::ConnectionProperties::default()),
    )
    .await
    {
        Ok(Ok(c)) => Ok(c),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("connect timed out".to_string()),
    }
}

/// A consumer of `queue` that records every id it sees and reconnects when its
/// connection goes. It acknowledges after it recorded, so a fault repeats
/// messages (counted as duplicates) and never loses one.
struct DurableTap {
    ids: Arc<Mutex<Vec<(u32, u64)>>>,
    task: JoinHandle<()>,
}

impl DurableTap {
    async fn start(b: &AmqpBrokers, queue: &str) -> DurableTap {
        let ids = Arc::new(Mutex::new(Vec::new()));
        let task = {
            let (b, queue, ids) = (b.clone(), queue.to_string(), ids.clone());
            tokio::spawn(async move {
                loop {
                    let _ = Self::session(&b, &queue, &ids).await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            })
        };
        let tap = DurableTap { ids, task };
        // The queue is ready when the first session is up: a fault must not
        // beat the reader to its first message.
        tokio::time::sleep(Duration::from_millis(500)).await;
        tap
    }

    async fn session(
        b: &AmqpBrokers,
        queue: &str,
        ids: &Mutex<Vec<(u32, u64)>>,
    ) -> Result<(), String> {
        let connection = connect_quick(b).await?;
        let channel = connection
            .create_channel()
            .await
            .map_err(|e| e.to_string())?;
        channel
            .basic_qos(TAP_PREFETCH, lapin::options::BasicQosOptions::default())
            .await
            .map_err(|e| e.to_string())?;
        let mut consumer = channel
            .basic_consume(
                queue.into(),
                format!("tap-{}", uuid::Uuid::new_v4().simple())
                    .as_str()
                    .into(),
                lapin::options::BasicConsumeOptions::default(),
                lapin::types::FieldTable::default(),
            )
            .await
            .map_err(|e| e.to_string())?;
        while let Some(delivery) = consumer.next().await {
            let delivery = delivery.map_err(|e| e.to_string())?;
            if let Some(id) = parse_id(&delivery.data) {
                ids.lock().push(id);
            }
            delivery
                .ack(lapin::options::BasicAckOptions::default())
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn len(&self) -> usize {
        self.ids.lock().len()
    }

    fn ids(&self) -> Vec<(u32, u64)> {
        self.ids.lock().clone()
    }
}

impl Drop for DurableTap {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Publishes the sequences `first..total` (partition 0, `SIZE` bytes, persistent)
/// to `queue` through the default exchange at about `rate` a second, with
/// confirms, in chunks of 100. A chunk the broker did not confirm is sent again
/// on a new connection; the number of messages sent again is returned (they are
/// the duplicates this feeder may add to the topic).
async fn feed_durable(
    b: AmqpBrokers,
    queue: String,
    first: u64,
    total: u64,
    rate: u64,
) -> Result<u64, String> {
    async fn open(b: &AmqpBrokers) -> Result<(lapin::Connection, lapin::Channel), String> {
        let connection = connect_quick(b).await?;
        let channel = connection
            .create_channel()
            .await
            .map_err(|e| e.to_string())?;
        channel
            .confirm_select(lapin::options::ConfirmSelectOptions::default())
            .await
            .map_err(|e| e.to_string())?;
        Ok((connection, channel))
    }

    async fn chunk(
        channel: &lapin::Channel,
        queue: &str,
        seqs: std::ops::Range<u64>,
    ) -> Result<(), String> {
        let mut confirms = Vec::with_capacity(100);
        for seq in seqs {
            confirms.push(
                channel
                    .basic_publish(
                        "".into(),
                        queue.into(),
                        lapin::options::BasicPublishOptions::default(),
                        &payload(0, seq, SIZE),
                        lapin::BasicProperties::default().with_delivery_mode(2),
                    )
                    .await
                    .map_err(|e| e.to_string())?,
            );
        }
        let all = async {
            for confirm in confirms {
                match confirm.await {
                    Ok(lapin::Confirmation::Ack(_)) => {}
                    Ok(other) => return Err(format!("not acknowledged: {other:?}")),
                    Err(e) => return Err(e.to_string()),
                }
            }
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(30), all)
            .await
            .map_err(|_| "confirms timed out".to_string())?
    }

    let started = Instant::now();
    let give_up = Instant::now() + Duration::from_secs(900);
    let mut session: Option<(lapin::Connection, lapin::Channel)> = None;
    let mut next = first;
    let mut resent = 0u64;
    while next < total {
        let end = (next + 100).min(total);
        loop {
            if Instant::now() > give_up {
                return Err(format!("the feeder gave up at {next} of {total}"));
            }
            if session.is_none() {
                match open(&b).await {
                    Ok(s) => session = Some(s),
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                }
            }
            let Some((_, channel)) = session.as_ref() else {
                continue;
            };
            match chunk(channel, &queue, next..end).await {
                Ok(()) => break,
                Err(_) => {
                    resent += end - next;
                    session = None;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
        next = end;
        if rate > 0 {
            let due = Duration::from_secs_f64((next - first) as f64 / rate as f64);
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                tokio::time::sleep(wait).await;
            }
        }
    }
    Ok(resent)
}

// ---------------------------------------------------------------------------
// Poking the broker
// ---------------------------------------------------------------------------

fn container(b: &AmqpBrokers) -> &str {
    b.container
        .as_deref()
        .expect("TENTAFLOW_BRIDGE_TEST_AMQP_CONTAINER is not set")
}

/// `docker restart` of the broker; returns how long it was away, counted until
/// a client can log in and open the gate vhost (the TCP port opens earlier).
async fn restart_broker(b: &AmqpBrokers) -> Duration {
    let started = Instant::now();
    let (container, plain) = (container(b).to_string(), b.plain.clone());
    tokio::task::spawn_blocking(move || {
        docker(&["restart", &container]);
        wait_listening(&plain, Duration::from_secs(120));
    })
    .await
    .expect("restart task");
    let deadline = Instant::now() + Duration::from_secs(120);
    while connect_quick(b).await.is_err() {
        assert!(
            Instant::now() < deadline,
            "the broker never took a login again"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    started.elapsed()
}

// ---------------------------------------------------------------------------
// Traffic in both directions through one bridge
// ---------------------------------------------------------------------------

struct FlowCfg {
    /// Messages a second TentaBus -> broker (two partitions share it).
    out_rate: u64,
    out_seconds: u64,
    /// Messages a second broker -> TentaBus, fed live.
    in_rate: u64,
    in_seconds: u64,
    /// Messages already waiting in the in queue when the bridge starts.
    in_preload: u64,
    /// Where the bridge connects; traffic is made and read at the broker itself.
    bridge_addr: Addr,
    /// The bridge's `request_timeout_ms` (its default when `None`).
    request_timeout_ms: Option<u64>,
}

impl FlowCfg {
    fn steady(rate: u64, seconds: u64, bridge_addr: Addr) -> Self {
        FlowCfg {
            out_rate: rate,
            out_seconds: seconds,
            in_rate: rate,
            in_seconds: seconds,
            in_preload: 0,
            bridge_addr,
            request_timeout_ms: None,
        }
    }
}

struct Flow {
    b: AmqpBrokers,
    rig: Arc<Rig>,
    sup: Arc<BridgeSupervisor>,
    bridge: Bridge,
    tap: DurableTap,
    in_topic: String,
    exchange: String,
    out_queue: String,
    in_queue: String,
    out_task: JoinHandle<()>,
    in_task: JoinHandle<Result<u64, String>>,
    out_total: u64,
    in_total: u64,
}

impl Flow {
    async fn start(b: &AmqpBrokers, cfg: FlowCfg) -> Flow {
        let rig = Arc::new(Rig::new());
        let run = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let (out_topic, in_topic) = (format!("chaos.{run}.out"), format!("chaos.{run}.in"));
        let exchange = format!("tf.chaos.ex.{run}");
        let (out_queue, in_queue) = (format!("tf.chaos.out.{run}"), format!("tf.chaos.in.{run}"));
        rig.topic(&out_topic, 2);
        rig.topic(&in_topic, 1);
        b.declare_exchange_with_queue(&exchange, "direct", &out_queue, "ok")
            .await;
        b.declare_queue(&in_queue, json!({"x-queue-type": "classic"}))
            .await;
        if cfg.in_preload > 0 {
            amqp_feed(b, &in_queue, 0, 0..cfg.in_preload, SIZE, false).await;
        }
        let tap = DurableTap::start(b, &out_queue).await;
        let mut def = BridgeDef::amqp(&format!("chaos-{run}"), b, &cfg.bridge_addr)
            .endpoint("heartbeat_s", json!(HEARTBEAT_S));
        if let Some(ms) = cfg.request_timeout_ms {
            def = def.endpoint("request_timeout_ms", json!(ms));
        }
        let def = def
            .route(RouteDef::amqp_out(&out_topic, &exchange, "ok"))
            .route(RouteDef::amqp_in(&in_topic, &in_queue));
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

        let out_total = cfg.out_rate * cfg.out_seconds / 2 * 2;
        let in_total = cfg.in_preload + cfg.in_rate * cfg.in_seconds;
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
        let in_task = if cfg.in_rate > 0 {
            tokio::spawn(feed_durable(
                b.clone(),
                in_queue.clone(),
                cfg.in_preload,
                in_total,
                cfg.in_rate,
            ))
        } else {
            tokio::spawn(async { Ok(0) })
        };
        Flow {
            b: b.clone(),
            rig,
            sup,
            bridge,
            tap,
            in_topic,
            exchange,
            out_queue,
            in_queue,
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

    /// How long until both routes are `running` and new messages move in both
    /// directions (a route can say `running` while its connection is gone), from
    /// now. A direction whose traffic has been fully made is not asked to move.
    async fn recovery(&self, within: Duration) -> Option<Duration> {
        let started = Instant::now();
        let (out0, in0) = (self.tap.len(), self.rig.count(&self.in_topic));
        wait_until(within, || {
            self.both_running()
                && (self.out_task.is_finished() || self.tap.len() >= out0 + 200)
                && (self.in_task.is_finished() || self.rig.count(&self.in_topic) >= in0 + 200)
        })
        .await
        .then(|| started.elapsed())
    }

    /// Lets the generators finish, waits for everything to arrive and returns
    /// the quality of what the broker queue saw (out) and of what the topic
    /// holds (in), and how many messages the feeder had to send again.
    async fn finish(self) -> (Quality, Quality, u64) {
        self.out_task.await.expect("out generator");
        let resent = self
            .in_task
            .await
            .expect("in generator")
            .expect("the feeder published every message");
        let per_partition = self.out_total / 2;
        let mut last = (0usize, 0u64);
        let mut last_change = Instant::now();
        let started = Instant::now();
        let mut reported = Instant::now();
        let mut in_checked = Instant::now() - Duration::from_secs(10);
        let mut in_complete = false;
        loop {
            let seen = (self.tap.len(), self.rig.count(&self.in_topic));
            if reported.elapsed() > Duration::from_secs(10) {
                reported = Instant::now();
                eprintln!(
                    "  [drain {:.0}s] wire total={} of {} | topic {} of {} | {:?}",
                    started.elapsed().as_secs_f64(),
                    seen.0,
                    self.out_total,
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
            // The topic count includes repeats, so it only says when to look.
            if !in_complete
                && seen.1 >= self.in_total
                && in_checked.elapsed() > Duration::from_secs(2)
            {
                in_checked = Instant::now();
                in_complete = quality(&self.rig.ids_of(&self.in_topic), 1, self.in_total)
                    .lost
                    .is_empty();
            }
            let wire_complete = seen.0 as u64 >= self.out_total
                && quality(&self.tap.ids(), 2, per_partition).lost.is_empty();
            if wire_complete && in_complete {
                break;
            }
            assert!(
                last_change.elapsed() < Duration::from_secs(90)
                    && started.elapsed() < Duration::from_secs(300),
                "no progress for 90 s or not drained in 300 s: wire {} of {}, topic {} of {} (in complete: {in_complete}); {:?}",
                seen.0,
                self.out_total,
                seen.1,
                self.in_total,
                snapshot_of(&self.sup, &self.bridge)
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // Let late duplicates land before they are counted.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let wire = quality(&self.tap.ids(), 2, per_partition);
        let inbound = quality(&self.rig.ids_of(&self.in_topic), 1, self.in_total);
        self.sup.close(Duration::from_secs(5)).await;
        cleanup(&self.b, &self.exchange, &[&self.out_queue, &self.in_queue]).await;
        (wire, inbound, resent)
    }
}

/// The queues and the exchange of a scenario go; the broker stays tidy for the
/// next one.
async fn cleanup(b: &AmqpBrokers, exchange: &str, queues: &[&str]) {
    for queue in queues {
        b.delete_queue(queue).await;
    }
    let connection = b.connect().await;
    if let Ok(channel) = connection.create_channel().await {
        let _ = channel
            .exchange_delete(
                exchange.into(),
                lapin::options::ExchangeDeleteOptions::default(),
            )
            .await;
    }
    let _ = connection.close(200, "done".into()).await;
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
// 1. The broker restarts three times in a row
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_broker_restarts_three_times_under_traffic_in_both_directions() {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 3_000);
    let flow = Flow::start(&b, FlowCfg::steady(rate, 150, b.plain.clone())).await;
    for n in 1..=3 {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let away = restart_broker(&b).await;
        let back = flow.recovery(WAIT).await.unwrap_or_else(|| {
            panic!(
                "restart {n}: not flowing 60 s after the broker took logins again: {:?}",
                snapshot_of(&flow.sup, &flow.bridge)
            )
        });
        eprintln!(
            "[restart {n}] broker away {:.1}s, both routes running and moving {:.1}s after it took logins",
            away.as_secs_f64(),
            back.as_secs_f64()
        );
    }
    let (wire, inbound, resent) = flow.finish().await;
    // Per restart: the out pump resends one batch, the reader of the out queue
    // and the in route get back what they had not acknowledged.
    judge(
        "broker restarts",
        &wire,
        &inbound,
        3 * WIRE_PER_LOSS,
        3 * IN_PER_LOSS + resent as usize,
    );
}
