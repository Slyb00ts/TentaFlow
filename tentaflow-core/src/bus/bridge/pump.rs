// =============================================================================
// File: bus/bridge/pump.rs - what the two pumps of a route have in common
// =============================================================================

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::bus::{BusCallContext, BusService};

use crate::metrics::traffic::{self, StatsCell, TrafficKind};

use super::backoff::{Backoff, Clock};
use super::driver::{AccessState, DriverError, DriverRoute, ErrorClass, SharedConnection};
use super::journal::{JournalOrigin, JournalRoute};
use super::mapping::{RouteMapping, WireIdentity};
use super::status::{BridgeState, PumpStats};

/// Default memory budget of one pump (`limits.max_inflight_bytes`).
pub const DEFAULT_MAX_INFLIGHT_BYTES: usize = 8 * 1024 * 1024;
pub const MIN_INFLIGHT_BYTES: usize = 1024 * 1024;
pub const MAX_INFLIGHT_BYTES: usize = 64 * 1024 * 1024;
/// The largest fetch of an out pump.
pub const FETCH_MAX_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_BATCH_MSGS: usize = 1000;
pub const DEFAULT_MAX_MSG_BYTES: usize = 8 * 1024 * 1024;
/// How long the role of partition 0 must have been stable before an `in`
/// pump starts (two bridges reading one MQTT session would fight over it).
pub const IN_STABLE_ROLE: Duration = Duration::from_secs(1);

/// The waits of the loops. Production values by default; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct PumpTimings {
    /// Nothing to do on this node (leads no partition, not the leader).
    pub idle: Duration,
    /// How long an out pump's `fetch` may wait for records. Zero: the fetch
    /// never parks a blocking-pool thread; an empty round waits `fetch_poll`
    /// on the async runtime instead.
    pub fetch_wait_ms: u32,
    /// The async wait after a fetch that found nothing (PLAN-M5-MOSTKI 14.5:
    /// polling bounds the delivery latency of an idle route by this).
    pub fetch_poll: Duration,
    /// How long an in pump's `receive` may wait for messages.
    pub receive_wait: Duration,
    /// How often the led partitions are looked at again.
    pub led_refresh: Duration,
    /// Wait while the route's group is paused.
    pub paused: Duration,
    /// Backoff delays are divided by this (tests only).
    pub backoff_divisor: u32,
}

impl Default for PumpTimings {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(1),
            fetch_wait_ms: 0,
            fetch_poll: Duration::from_millis(50),
            receive_wait: Duration::from_millis(100),
            led_refresh: Duration::from_secs(1),
            paused: Duration::from_secs(1),
            backoff_divisor: 1,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PumpLimits {
    pub max_inflight_bytes: usize,
    pub max_batch_msgs: usize,
    pub max_msg_bytes: usize,
}

impl Default for PumpLimits {
    fn default() -> Self {
        Self {
            max_inflight_bytes: DEFAULT_MAX_INFLIGHT_BYTES,
            max_batch_msgs: DEFAULT_MAX_BATCH_MSGS,
            max_msg_bytes: DEFAULT_MAX_MSG_BYTES,
        }
    }
}

impl PumpLimits {
    /// Reads `limits` of the bridge; a value out of range is clamped.
    pub fn from_json(limits: Option<&serde_json::Map<String, Value>>) -> Self {
        let mut out = Self::default();
        let Some(limits) = limits else {
            return out;
        };
        let number = |name: &str| limits.get(name).and_then(Value::as_u64);
        if let Some(n) = number("max_inflight_bytes") {
            out.max_inflight_bytes = (n as usize).clamp(MIN_INFLIGHT_BYTES, MAX_INFLIGHT_BYTES);
        }
        if let Some(n) = number("max_inflight_msgs") {
            out.max_batch_msgs = (n as usize).clamp(1, 10_000);
        }
        if let Some(n) = number("max_msg_bytes") {
            out.max_msg_bytes = (n as usize).clamp(1, MAX_INFLIGHT_BYTES);
        }
        out
    }
}

/// One route as the pump sees it.
#[derive(Debug, Clone)]
pub struct RouteRuntime {
    pub route_id: String,
    pub topic: String,
    pub external: Value,
    pub mapping: RouteMapping,
    /// When the route was added; see `BridgeRoute::created_at_ms`.
    pub created_at_ms: Option<i64>,
    /// `Some` for a route of a message journal (`BridgeKind::MessageLog`):
    /// the pump then reads as a journal (`JournalRead`) and hands the driver
    /// the record metadata instead of mapping the message.
    pub journal: Option<JournalRoute>,
}

/// Everything a pump runs on.
pub struct PumpEnv {
    pub svc: Arc<BusService>,
    pub conn: Arc<SharedConnection>,
    pub clock: Arc<dyn Clock>,
    pub cancel: CancellationToken,
    pub stats: Arc<PumpStats>,
    pub timings: PumpTimings,
    /// The bridge's own key: `ActorKind::ApiKey`, `origin = "bridge"`.
    pub ctx: BusCallContext,
    pub identity: WireIdentity,
    pub bridge_id: String,
    /// The bridge's name, for the dead letters of its routes.
    pub bridge_name: String,
    pub route: RouteRuntime,
    pub limits: PumpLimits,
}

/// The group an out pump consumes under: `k:<key uid>.br-<route uuid>`. The
/// whole route id, not a prefix of it: two routes can never share offsets.
pub fn out_group(key_uid: &str, route_id: &str) -> String {
    format!("k:{key_uid}.br-{route_id}")
}

/// A short text for where a route points in the external system: the filters
/// (`filters`, or the `topics` of a Kafka route) of an in route or the topic
/// of an out route. Empty when there is none. An out route whose destination
/// expression picks the place per message is named by that expression (after its exchange on AMQP), not by the fixed topic or
/// routing key the expression replaces.
fn external_label(external: &serde_json::Value, destination: Option<&str>) -> String {
    let text = if let Some(cel) = destination {
        let exchange = external
            .get("exchange")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty());
        exchange
            .into_iter()
            .chain(std::iter::once(cel))
            .collect::<Vec<_>>()
            .join(" / ")
    } else if let Some(filters) = ["filters", "topics"]
        .iter()
        .find_map(|k| external.get(k).and_then(|v| v.as_array()))
    {
        filters
            .iter()
            .filter_map(|f| f.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        let text_of = |k: &str| {
            external
                .get(k)
                .and_then(|v| v.as_str())
                .filter(|t| !t.is_empty())
        };
        match ["filter", "topic", "topic_template", "queue"]
            .iter()
            .find_map(|k| text_of(k))
        {
            Some(found) => found.to_string(),
            // AMQP out: `exchange` and `routing_key` together.
            None => [text_of("exchange"), text_of("routing_key")]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" / "),
        }
    };
    text.chars().filter(|c| !c.is_control()).take(120).collect()
}

impl PumpEnv {
    /// The route's statistics cell for `kind` (`BridgeOut` or `BridgeIn`), keyed
    /// by `bridge_id`, `route_id` and the topic of the route: who may see the
    /// traffic is decided by the topic it went through, so a route moved to
    /// another topic starts a new key. Taken once per pump run (a change of
    /// the route restarts the pump).
    pub fn traffic_cell(&self, kind: TrafficKind) -> Arc<StatsCell> {
        traffic::recorder().cell(
            kind,
            self.ctx.instance_id.as_str(),
            &self.ctx.org_id,
            &traffic::subject(&[&self.bridge_id, &self.route.route_id, &self.route.topic]),
        )
    }

    /// Where the dead letters of this route say they came from.
    pub fn dlq_origin(&self, direction: &'static str) -> crate::bus::dlq::BridgeDlqOrigin {
        crate::bus::dlq::BridgeDlqOrigin {
            bridge_id: self.bridge_id.clone(),
            bridge: self.bridge_name.clone(),
            route_id: self.route.route_id.clone(),
            direction,
            external: external_label(
                &self.route.external,
                // Only an out route sends by the expression; an in route ignores it.
                self.route
                    .mapping
                    .destination
                    .as_deref()
                    .filter(|_| direction == "out"),
            ),
        }
    }

    pub fn now_ms(&self) -> i64 {
        crate::bus::now_ms()
    }

    /// The node id the rows of a journal carry as `logged_by`: the one of the
    /// replication coordinator once there is one.
    pub fn node_id(&self) -> String {
        self.svc
            .replication()
            .map(|c| c.local_node_id())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| "local".to_string())
    }

    /// Who writes the rows of a journal route.
    pub fn journal_origin(&self) -> Arc<JournalOrigin> {
        Arc::new(JournalOrigin {
            source_id: self.ctx.instance_id.as_str().to_string(),
            org_id: self.ctx.org_id.clone(),
            node_id: self.node_id(),
        })
    }

    pub fn group(&self) -> String {
        out_group(
            self.ctx.actor.as_deref().unwrap_or(""),
            &self.route.route_id,
        )
    }

    pub fn driver_route(&self) -> DriverRoute {
        DriverRoute {
            route_id: self.route.route_id.clone(),
            external: self.route.external.clone(),
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Sleeps `duration` or until the pump is told to stop; `true` when it
    /// was told to stop.
    pub async fn sleep(&self, duration: Duration) -> bool {
        tokio::select! {
            _ = self.cancel.cancelled() => true,
            _ = tokio::time::sleep(duration) => false,
        }
    }

    pub fn set_state(&self, state: BridgeState, detail: Option<&str>) {
        self.stats.set_state(state, detail, self.now_ms());
    }

    /// The next backoff wait.
    pub fn backoff_delay(&self, backoff: &mut Backoff) -> Duration {
        backoff.next_delay(self.clock.now(), super::backoff::jitter_unit())
            / self.timings.backoff_divisor.max(1)
    }

    /// A driver call failed: the state, the counters and the shared access
    /// bookkeeping follow from the class of the error.
    pub fn note_driver_error(&self, error: &DriverError) {
        if error.class == ErrorClass::Auth {
            self.conn.note_auth_refused();
        }
        self.note_connect_error(error);
    }

    /// Like `note_driver_error` for a failure of `SharedConnection::get`,
    /// which has already counted a refusal itself.
    pub fn note_connect_error(&self, error: &DriverError) {
        let state = match error.class {
            ErrorClass::Transient => BridgeState::Reconnecting,
            ErrorClass::Auth => match self.conn.access() {
                AccessState::Paused { .. } => BridgeState::AccessRefused,
                _ => BridgeState::Reconnecting,
            },
            ErrorClass::Config => BridgeState::ConfigInvalid,
            ErrorClass::Unsupported => BridgeState::DriverUnavailable,
        };
        self.stats
            .record_fault(&error.code, &error.message, error.scope, self.now_ms());
        self.set_state(state, Some(&error.message));
    }
}

/// Runs `work` on the blocking pool and waits for it. The engine calls the
/// pumps make (fetch, commit, delivery failure) are synchronous and may wait
/// on disk or on another node.
pub async fn blocking<T, F>(work: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work).await.ok()
}

#[cfg(test)]
mod tests {
    use super::external_label;
    use serde_json::json;

    #[test]
    fn a_kafka_in_route_is_named_by_its_topics() {
        let kafka = json!({ "topics": ["plant.a", "plant.b"], "start": "earliest" });
        assert_eq!(external_label(&kafka, None), "plant.a, plant.b");
        let out = json!({ "topic": "plant.out", "partitioner": "key" });
        assert_eq!(external_label(&out, None), "plant.out");
    }
}
