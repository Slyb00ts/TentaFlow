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
// What breaks, per scenario (the list of 17.10, plus the lead move of 16.9):
//   1. `docker restart` of the broker, three times, during traffic;
//   2. `DELETE /api/connections/{name}` of the `-pub` connection, then of the
//      `-ctl` connection, then of both;
//   3. `docker pause` (a frozen broker): the missed heartbeat ends the
//      connection within about twice `heartbeat_s`;
//   4. toxiproxy `latency` and `reset_peer`;
//   5. a memory alarm (`rabbitmqctl set_vm_memory_high_watermark absolute 1`):
//      out says `broker_blocked` and does not reconnect, in keeps acking,
//      and the flow resumes when the alarm clears;
//   6. the queue deleted under an in route and the exchange deleted under an
//      out route: that route errors, the other one runs;
//   7. the leadership of the topic moves round a 3-node cluster during traffic.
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
#[path = "bridges/three_node.rs"]
mod three;

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::task::JoinHandle;

use common::*;
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;
use tentaflow_core::bus::ReplicationCoordinator;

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
/// The request timeout of the memory-alarm scenario: a send already waiting for
/// its confirms when the alarm comes learns of it only at this deadline.
const REQUEST_TIMEOUT_MS: u64 = 5_000;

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

/// Polls an async condition until it holds or `within` has passed.
async fn eventually<F, Fut>(within: Duration, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + within;
    loop {
        if check().await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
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

/// A raised memory alarm; lowered again when it goes out of scope.
struct MemoryAlarm(String);

impl MemoryAlarm {
    fn raise(b: &AmqpBrokers) -> Self {
        docker(&[
            "exec",
            container(b),
            "rabbitmqctl",
            "set_vm_memory_high_watermark",
            "absolute",
            "1",
        ]);
        MemoryAlarm(container(b).to_string())
    }

    fn lower_now(&self) {
        let _ = std::process::Command::new("docker")
            .args([
                "exec",
                &self.0,
                "rabbitmqctl",
                "set_vm_memory_high_watermark",
                "0.6",
            ])
            .output();
    }
}

impl Drop for MemoryAlarm {
    fn drop(&mut self) {
        self.lower_now();
    }
}

/// The connection of `role` (`pub` or `ctl`) of `bridge` as the management API
/// shows it: (name, connected_at, state). The newest one when there are two.
async fn broker_connection(
    b: &AmqpBrokers,
    bridge: &Bridge,
    role: &str,
) -> Option<(String, u64, String)> {
    let head: String = bridge
        .id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let suffix = format!("-{head}-{role}");
    b.connections()
        .await
        .into_iter()
        .filter(|c| {
            c.get("user_provided_name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.starts_with("tf-") && n.ends_with(&suffix))
        })
        .filter_map(|c| {
            Some((
                c.get("name")?.as_str()?.to_string(),
                c.get("connected_at")?.as_u64()?,
                c.get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
            ))
        })
        .max_by_key(|c| c.1)
}

/// `DELETE /api/connections/{name}`: the broker closes that connection.
async fn close_at_the_broker(b: &AmqpBrokers, name: &str) {
    let base = b.mgmt.as_deref().expect("management API url");
    let mut url = reqwest::Url::parse(&format!("{base}/api/connections/")).expect("url");
    url.path_segments_mut()
        .expect("path")
        .pop_if_empty()
        .push(name);
    let res = reqwest::Client::new()
        .delete(url)
        .basic_auth(&b.user, Some(&b.pass))
        .send()
        .await
        .expect("management answers");
    // 404: the driver had already dropped it, which is the same end.
    assert!(
        res.status().is_success() || res.status() == reqwest::StatusCode::NOT_FOUND,
        "closing connection {name}: {}",
        res.status()
    );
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

// ---------------------------------------------------------------------------
// 2. The broker closes one connection of the bridge
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_broker_closing_the_pub_and_the_ctl_connection_is_survived_by_both_routes() {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 3_000);
    let flow = Flow::start(&b, FlowCfg::steady(rate, 60, b.plain.clone())).await;
    // Both connections exist: the control one from the start, the publish one
    // from the first send.
    for role in ["ctl", "pub"] {
        assert!(
            eventually(Duration::from_secs(20), || async {
                broker_connection(&b, &flow.bridge, role).await.is_some()
            })
            .await,
            "no {role} connection at the broker: {:?}",
            b.connections().await
        );
    }
    // (roles to close, label): the publish one, the control one, both at once.
    let events: [(&[&str], &str); 3] = [
        (&["pub"], "pub connection"),
        (&["ctl"], "ctl connection"),
        (&["pub", "ctl"], "both connections"),
    ];
    for (roles, label) in events {
        tokio::time::sleep(Duration::from_secs(4)).await;
        // Both are read first: closing the publish connection makes the driver
        // drop the control connection too (17.4), so the second one may be gone
        // by the time it is asked for.
        let mut before = Vec::new();
        for role in roles {
            // The management API lists a connection a statistics tick after it
            // was opened, so the one made by the last recovery may not show yet.
            let listed = eventually(Duration::from_secs(10), || async {
                broker_connection(&b, &flow.bridge, role).await.is_some()
            })
            .await;
            assert!(listed, "{label}: no {role} connection to close");
            let (name, at, _) = broker_connection(&b, &flow.bridge, role)
                .await
                .expect("listed a moment ago");
            before.push((*role, name, at));
        }
        for (_, name, _) in &before {
            close_at_the_broker(&b, name).await;
        }
        let back = flow
            .recovery(Duration::from_secs(20))
            .await
            .unwrap_or_else(|| {
                panic!(
                    "{label}: not flowing 20 s after the close: {:?}",
                    snapshot_of(&flow.sup, &flow.bridge)
                )
            });
        // The bridge made new connections, it did not just carry on.
        for (role, _, at) in before {
            let renewed = eventually(Duration::from_secs(10), || async {
                broker_connection(&b, &flow.bridge, role)
                    .await
                    .is_some_and(|(_, now, _)| now > at)
            })
            .await;
            assert!(renewed, "{label}: no new {role} connection after the close");
        }
        eprintln!(
            "[kill {label}] both routes running and moving {:.1}s after the broker closed it",
            back.as_secs_f64()
        );
    }
    let (wire, inbound, resent) = flow.finish().await;
    // Four connections were closed in all; each costs a batch (out) or a window (in).
    judge(
        "connection kills",
        &wire,
        &inbound,
        4 * BATCH,
        4 * IN_PER_LOSS + resent as usize,
    );
}

// ---------------------------------------------------------------------------
// 3. The broker freezes (docker pause)
// ---------------------------------------------------------------------------

/// The broker stops answering but keeps its TCP connections open (`docker pause`
/// freezes the process; the kernel still accepts and buffers). Only the missed
/// heartbeat shows it: lapin sends one every `heartbeat_s / 2` and gives up after
/// two missed ones. Both routes must notice within twice `heartbeat_s` plus 3 s
/// of slack, with the default request timeout, and the bridge must be flowing
/// again within 60 s of the
/// broker being unfrozen (the backoff cap).
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_frozen_broker_is_noticed_by_the_heartbeat_and_the_bridge_recovers_when_it_wakes() {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let rate = rate_of("TENTAFLOW_BRIDGE_CHAOS_RATE", 3_000);
    let flow = Flow::start(&b, FlowCfg::steady(rate, 90, b.plain.clone())).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let errors_before = (
        route_errors(&flow.sup, &flow.bridge, 0),
        route_errors(&flow.sup, &flow.bridge, 1),
    );
    let frozen = Paused(container(&b).to_string());
    docker(&["pause", &frozen.0]);
    let applied = Instant::now();
    let bound = Duration::from_secs(2 * HEARTBEAT_S + 3);
    let mut noticed = [None, None];
    wait_until(Duration::from_secs(60), || {
        for (i, slot) in noticed.iter_mut().enumerate() {
            if slot.is_none()
                && route_errors(&flow.sup, &flow.bridge, i)
                    > if i == 0 {
                        errors_before.0
                    } else {
                        errors_before.1
                    }
            {
                *slot = Some(applied.elapsed());
            }
        }
        noticed.iter().all(Option::is_some)
    })
    .await;
    eprintln!(
        "[frozen broker] heartbeat {HEARTBEAT_S} s: out route noticed after {:?} ({:?}), in route after {:?} ({:?}); bound {bound:?}",
        noticed[0],
        route_error_code(&flow.sup, &flow.bridge, 0),
        noticed[1],
        route_error_code(&flow.sup, &flow.bridge, 1),
    );
    // Stay frozen a while longer: the bridge is retrying against a broker that
    // takes the connection and never answers.
    tokio::time::sleep(Duration::from_secs(10)).await;
    drop(frozen);
    let back = flow.recovery(WAIT).await;
    eprintln!("[frozen broker] unfrozen, both routes running and moving again after {back:?}");
    for (i, n) in noticed.iter().enumerate() {
        assert!(
            n.is_some_and(|n| n <= bound),
            "route {i} noticed the frozen broker after {n:?}, bound {bound:?}: {:?}",
            snapshot_of(&flow.sup, &flow.bridge)
        );
    }
    assert!(
        back.is_some(),
        "not flowing 60 s after the unfreeze: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound, resent) = flow.finish().await;
    // The bridge loses its two connections, the reader and the feeder lose
    // theirs as well; the retries of the pump may repeat more than one batch.
    judge(
        "frozen broker",
        &wire,
        &inbound,
        4 * WIRE_PER_LOSS,
        4 * IN_PER_LOSS + resent as usize,
    );
}

// ---------------------------------------------------------------------------
// 4. toxiproxy: slow and cut connections
// ---------------------------------------------------------------------------

/// Runs 30 s of traffic through the proxy with `apply` in force from second 6
/// for `window`, then checks the quality rules. `cuts`: the fault ends
/// connections, so both routes must have recorded an error (a fault that left
/// no trace would make the scenario a pass for nothing); without it, none may.
async fn through_the_proxy(
    label: &str,
    rate: u64,
    cuts: bool,
    wire_dups: usize,
    in_dups: usize,
    apply: impl FnOnce(
        &Toxiproxy,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>,
    window: Duration,
) {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let proxy = Toxiproxy::amqp(&b);
    proxy.clear().await;
    let flow = Flow::start(
        &b,
        FlowCfg::steady(rate, 30, AmqpBrokers::need("proxy", &b.proxy).clone()),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let errors_before = (
        route_errors(&flow.sup, &flow.bridge, 0),
        route_errors(&flow.sup, &flow.bridge, 1),
    );
    apply(&proxy).await;
    tokio::time::sleep(window).await;
    let errors = (
        route_errors(&flow.sup, &flow.bridge, 0) - errors_before.0,
        route_errors(&flow.sup, &flow.bridge, 1) - errors_before.1,
    );
    proxy.clear().await;
    let back = flow.recovery(WAIT).await;
    eprintln!(
        "[{label}] route errors during the fault: out {}, in {}; fault lifted, both routes running and moving again after {back:?}",
        errors.0, errors.1
    );
    if cuts {
        assert!(
            errors.0 > 0 && errors.1 > 0,
            "{label}: the fault left no error on a route (out {}, in {})",
            errors.0,
            errors.1
        );
    }
    assert!(
        back.is_some(),
        "{label}: not flowing 60 s after the fault went away: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound, resent) = flow.finish().await;
    judge(label, &wire, &inbound, wire_dups, in_dups + resent as usize);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn half_a_second_of_latency_in_both_directions_loses_nothing() {
    through_the_proxy(
        "latency 500 ms",
        2_000,
        false,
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
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn connection_resets_lose_nothing_and_the_bridge_comes_back() {
    // Every connection made in the window is reset by the proxy, so the bridge
    // reconnects and is reset again for the whole window; the connection it
    // holds when the toxic arrives is reset by the toxic's first byte.
    through_the_proxy(
        "reset_peer",
        3_000,
        true,
        6 * BATCH,
        10 * IN_PER_LOSS,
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
    )
    .await;
}

// ---------------------------------------------------------------------------
// 5. Memory alarm: the broker blocks the publishers
// ---------------------------------------------------------------------------

/// `rabbitmqctl set_vm_memory_high_watermark absolute 1` raises the memory
/// alarm: RabbitMQ sends `connection.blocked` and stops reading from every
/// connection that publishes. The bridge's publish connection is one; its
/// control connection is not (it never publishes), so the in route keeps
/// reading and acknowledging a backlog that was waiting. Asserted:
///   * the out route says `broker_blocked` (and the broker shows the publish
///     connection as `blocked`);
///   * no reconnect loop: the same two connections live through the alarm;
///   * the in route moves during the alarm;
///   * after the alarm is lowered the out route flows again within 60 s, and
///     nothing is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_memory_alarm_blocks_out_without_a_reconnect_loop_and_in_keeps_acknowledging() {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let backlog = rate_of("TENTAFLOW_BRIDGE_CHAOS_BACKLOG", 600_000);
    let flow = Flow::start(
        &b,
        FlowCfg {
            out_rate: 3_000,
            out_seconds: 60,
            in_rate: 0,
            in_seconds: 0,
            in_preload: backlog,
            bridge_addr: b.plain.clone(),
            request_timeout_ms: Some(REQUEST_TIMEOUT_MS),
        },
    )
    .await;
    // The publish connection exists once the out route has sent something.
    assert!(
        wait_until(Duration::from_secs(20), || flow.tap.len() > 500).await,
        "no traffic before the alarm: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The management API lists a connection a statistics tick after it opened.
    for role in ["pub", "ctl"] {
        assert!(
            eventually(Duration::from_secs(15), || async {
                broker_connection(&b, &flow.bridge, role).await.is_some()
            })
            .await,
            "no {role} connection before the alarm: {:?}",
            b.connections().await
        );
    }
    let pub_before = broker_connection(&b, &flow.bridge, "pub")
        .await
        .expect("a pub connection before the alarm");
    let ctl_before = broker_connection(&b, &flow.bridge, "ctl")
        .await
        .expect("a ctl connection before the alarm");
    let in_before = flow.rig.count(&flow.in_topic);
    assert!(
        in_before + 20_000 < backlog,
        "the backlog was drained before the alarm ({in_before} of {backlog}); raise TENTAFLOW_BRIDGE_CHAOS_BACKLOG"
    );

    let alarm = MemoryAlarm::raise(&b);
    let raised = Instant::now();
    // The alarm is in force when the broker shows the publish connection as
    // blocked (its memory monitor looks every few seconds).
    let mut broker_says_blocked = false;
    let mut connections_seen = Vec::new();
    while raised.elapsed() < Duration::from_secs(30) && !broker_says_blocked {
        if let Some((_, _, state)) = broker_connection(&b, &flow.bridge, "pub").await {
            broker_says_blocked = state == "blocked";
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let alarm_in_force = raised.elapsed();
    let out_at_alarm = flow.tap.len();
    let in_at_alarm = flow.rig.count(&flow.in_topic);
    // Hold the alarm and watch: the out route must say `broker_blocked` within
    // the request timeout plus 5 s of slack.
    let window = Instant::now();
    let mut said_blocked = None;
    while window.elapsed() < Duration::from_secs(12) || said_blocked.is_none() {
        if said_blocked.is_none()
            && route_error_code(&flow.sup, &flow.bridge, 0).as_deref() == Some("broker_blocked")
        {
            said_blocked = Some(window.elapsed());
        }
        for role in ["pub", "ctl"] {
            if let Some((_, at, _)) = broker_connection(&b, &flow.bridge, role).await {
                connections_seen.push((role, at));
            }
        }
        if window.elapsed() > Duration::from_millis(REQUEST_TIMEOUT_MS) * 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let held = window.elapsed();
    let in_during = flow.rig.count(&flow.in_topic) - in_at_alarm;
    let out_during = flow.tap.len() - out_at_alarm;
    let pub_after = broker_connection(&b, &flow.bridge, "pub").await;
    let ctl_after = broker_connection(&b, &flow.bridge, "ctl").await;
    eprintln!(
        "[memory alarm] alarm in force after {:.1}s; out said broker_blocked {:?} into the hold (bound {:?}); during the {:.1}s hold: out +{out_during}, in +{in_during}; the pub connection shown blocked: {broker_says_blocked}",
        alarm_in_force.as_secs_f64(),
        said_blocked,
        Duration::from_millis(REQUEST_TIMEOUT_MS) + Duration::from_secs(5),
        held.as_secs_f64(),
    );
    alarm.lower_now();
    let lowered = Instant::now();
    let resumed = wait_until(WAIT, || flow.tap.len() > out_at_alarm + out_during + 500).await;
    eprintln!(
        "[memory alarm] alarm lowered, out moving again after {:.1}s ({resumed})",
        lowered.elapsed().as_secs_f64()
    );
    drop(alarm);

    assert!(
        said_blocked.is_some_and(|t| t <= Duration::from_millis(REQUEST_TIMEOUT_MS) + Duration::from_secs(5)),
        "the out route did not say broker_blocked within the request timeout plus 5 s: {said_blocked:?}"
    );
    assert!(
        broker_says_blocked,
        "the broker never showed the publish connection as blocked: {:?}",
        b.connections().await
    );
    assert!(
        connections_seen
            .iter()
            .all(|(role, at)| *at == if *role == "pub" { pub_before.1 } else { ctl_before.1 })
            && pub_after.as_ref().map(|c| c.1) == Some(pub_before.1)
            && ctl_after.as_ref().map(|c| c.1) == Some(ctl_before.1),
        "a connection was replaced during the alarm: pub {pub_before:?} -> {pub_after:?}, ctl {ctl_before:?} -> {ctl_after:?}"
    );
    assert!(
        in_at_alarm + 20_000 < backlog,
        "the backlog was nearly drained when the alarm took effect ({in_at_alarm} of {backlog}); raise TENTAFLOW_BRIDGE_CHAOS_BACKLOG"
    );
    assert!(
        in_during > 2_000,
        "the in route did not keep acknowledging during the alarm: +{in_during}"
    );
    assert!(
        resumed,
        "out did not flow within 60 s of the alarm clearing: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound, resent) = flow.finish().await;
    assert_eq!(resent, 0);
    // Nothing is cut, so a repeat is only what a blocked send retried.
    judge("memory alarm", &wire, &inbound, 2 * BATCH, 0);
}

// ---------------------------------------------------------------------------
// 6. A queue and an exchange disappear under the routes
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_exchange_deleted_under_the_out_route_stops_that_route_only() {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let flow = Flow::start(&b, FlowCfg::steady(2_000, 40, b.plain.clone())).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let connection = b.connect().await;
    let channel = connection.create_channel().await.expect("channel");
    channel
        .exchange_delete(
            flow.exchange.as_str().into(),
            lapin::options::ExchangeDeleteOptions::default(),
        )
        .await
        .expect("delete the exchange");
    let deleted = Instant::now();
    let errored = wait_until(Duration::from_secs(30), || {
        route_error_code(&flow.sup, &flow.bridge, 0).as_deref() == Some("exchange_not_found")
    })
    .await;
    eprintln!(
        "[exchange deleted] out said exchange_not_found after {:.1}s ({errored})",
        deleted.elapsed().as_secs_f64()
    );
    assert!(
        errored,
        "the out route never said exchange_not_found: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The other route runs for as long as the fault lasts.
    let (in0, out0) = (flow.rig.count(&flow.in_topic), flow.tap.len());
    tokio::time::sleep(Duration::from_secs(6)).await;
    let in_moved = flow.rig.count(&flow.in_topic) - in0;
    eprintln!(
        "[exchange deleted] 6 s later: in +{in_moved}, out +{}",
        flow.tap.len() - out0
    );
    assert!(
        in_moved > 6_000 && route_state(&flow.sup, &flow.bridge, 1) == Some(BridgeState::Running),
        "the in route stopped with the out route's exchange: +{in_moved}, {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The exchange and its binding are back: the route resumes by itself.
    b.declare_exchange_with_queue(&flow.exchange, "direct", &flow.out_queue, "ok")
        .await;
    let _ = connection.close(200, "done".into()).await;
    let back = flow.recovery(WAIT).await;
    eprintln!("[exchange deleted] exchange back, both routes running and moving after {back:?}");
    assert!(
        back.is_some(),
        "not flowing 60 s after the exchange came back: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound, resent) = flow.finish().await;
    // The route kept its messages while it was refused: only the batch that hit
    // the missing exchange may repeat.
    judge(
        "exchange deleted",
        &wire,
        &inbound,
        2 * BATCH,
        resent as usize,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_queue_deleted_under_the_in_route_stops_that_route_only() {
    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
    let mut flow = Flow::start(
        &b,
        FlowCfg {
            out_rate: 2_000,
            out_seconds: 40,
            in_rate: 0,
            in_seconds: 0,
            in_preload: 20_000,
            bridge_addr: b.plain.clone(),
            request_timeout_ms: None,
        },
    )
    .await;
    // The first 20 000 are taken in before the queue goes (what a deleted queue
    // held is gone with it: the broker's own rule, not the bridge's).
    assert!(
        wait_until(Duration::from_secs(60), || flow.rig.count(&flow.in_topic)
            >= 20_000)
        .await,
        "the preloaded messages were not taken in: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    b.delete_queue(&flow.in_queue).await;
    let deleted = Instant::now();
    let errored = wait_until(Duration::from_secs(30), || {
        route_error_code(&flow.sup, &flow.bridge, 1).as_deref() == Some("queue_not_found")
    })
    .await;
    eprintln!(
        "[queue deleted] in said queue_not_found after {:.1}s ({errored})",
        deleted.elapsed().as_secs_f64()
    );
    assert!(
        errored,
        "the in route never said queue_not_found: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The out route runs for as long as the fault lasts.
    let out0 = flow.tap.len();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let out_moved = flow.tap.len() - out0;
    eprintln!("[queue deleted] 5 s later: out +{out_moved}");
    assert!(
        out_moved > 5_000 && route_state(&flow.sup, &flow.bridge, 0) == Some(BridgeState::Running),
        "the out route stopped with the in route's queue: +{out_moved}, {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    // The queue is back and gets 20 000 more: the route resumes by itself.
    b.declare_queue(&flow.in_queue, json!({"x-queue-type": "classic"}))
        .await;
    amqp_feed(&b, &flow.in_queue, 0, 20_000..40_000, SIZE, false).await;
    flow.in_total = 40_000;
    let back = flow.recovery(WAIT).await;
    eprintln!("[queue deleted] queue back, both routes running again after {back:?}");
    assert!(
        wait_until(WAIT, || flow.both_running()).await,
        "not running 60 s after the queue came back: {:?}",
        snapshot_of(&flow.sup, &flow.bridge)
    );
    let (wire, inbound, _) = flow.finish().await;
    judge("queue deleted", &wire, &inbound, 2 * BATCH, 0);
}

// ---------------------------------------------------------------------------
// 7. 3 nodes in process: the leadership moves, the bridge follows it
// ---------------------------------------------------------------------------
// The cluster is the one of `bus_replication_three_node.rs` (`bridges/three_node.rs`);
// see the MQTT chaos test for what the harness does and does not reproduce. The
// bridge is the same row on every node (copied the way the ledger replicates it)
// and its out route reads `orders`, which the leader of the partition pumps to
// RabbitMQ.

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
            ReplicationCoordinator::transfer_leader(&*m, three::ORG, three::TOPIC, 0, &t)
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
async fn leadership_moves_round_the_cluster_during_traffic_and_the_bridge_on_the_leader_loses_nothing(
) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tentaflow_core::bus::topics::Acks;

    let _one = EXCLUSIVE.lock().await;
    let b = amqp_brokers();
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
    let (exchange, queue) = (format!("tf.chaos.fo.{run}"), format!("tf.chaos.fo.q.{run}"));
    b.declare_exchange_with_queue(&exchange, "direct", &queue, "ok")
        .await;
    let tap = DurableTap::start(&b, &queue).await;
    let bridge = rigs[0].create_bridge(
        BridgeDef::amqp(&format!("fo-{run}"), &b, &b.plain).route(RouteDef::amqp_out(
            three::TOPIC,
            &exchange,
            "ok",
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
    b.delete_queue(&queue).await;
}
