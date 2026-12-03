// =============================================================================
// File: bus/bridge/metrics.rs - what the bridges of an instance add up to
// =============================================================================
// PLAN-M5-MOSTKI section 5.5. The Zabbix exporter shows one figure per metric
// per bus instance, no per-bridge or per-route labels. Everything here is
// NODE-LOCAL: it describes the pumps this node runs. A node that leads no
// partition of an out route has no pump for it, so its out counters stay where
// they were and its state for that route is `idle` (not a failure); a
// follower of an in route reports nothing for it either. A mesh-wide figure is
// the sum over the nodes, which Zabbix does per host.
//
// The counters must never go backwards (Zabbix takes their rate). A pump's
// `PumpStats` are carried over restarts, pauses and key switches, but they are
// dropped with a removed or changed route and with a deleted bridge. The
// `BridgeLedger` keeps the totals of every dropped `PumpStats` (it is told by
// `PumpStats::drop`), so `live + retired` only ever grows. It lives as long as
// the process (one per bus instance, `supervisor::ledger_for`), so disabling
// and re-enabling an instance does not reset it either.
// =============================================================================

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use serde::Serialize;

use super::model::RouteDirection;
use super::status::PumpStats;

/// The monotonic counters of an instance on this node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub out_msgs: u64,
    pub in_msgs: u64,
    pub out_bytes: u64,
    pub in_bytes: u64,
    /// Errors of out routes that the route retries (`PumpStats::errors`: a
    /// connection, a fetch, a send or an access check that failed), the same
    /// events as the `bus.bridge.delivery_retry` audit rows. Messages set aside
    /// (`delivery_failed`) are counted in `dlq`.
    pub delivery_errors: u64,
    /// Connections a pump dropped to open a new one (`SharedConnection::
    /// invalidate`). A driver that heals its own connection without telling
    /// the pump is not seen here.
    pub reconnects: u64,
    /// Messages set aside in the unprocessed ones (`PumpStats::rejected`),
    /// both directions.
    pub dlq: u64,
    pub loop_dropped: u64,
}

impl Totals {
    fn add_pump(&mut self, direction: RouteDirection, stats: &PumpStats) {
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        match direction {
            RouteDirection::Out => {
                self.out_msgs += load(&stats.msgs);
                self.out_bytes += load(&stats.bytes);
                self.delivery_errors += load(&stats.errors);
            }
            RouteDirection::In => {
                self.in_msgs += load(&stats.msgs);
                self.in_bytes += load(&stats.bytes);
            }
        }
        self.dlq += load(&stats.rejected);
        self.loop_dropped += load(&stats.loop_dropped);
    }

    fn raise_to(&mut self, other: &Totals) {
        self.out_msgs = self.out_msgs.max(other.out_msgs);
        self.in_msgs = self.in_msgs.max(other.in_msgs);
        self.out_bytes = self.out_bytes.max(other.out_bytes);
        self.in_bytes = self.in_bytes.max(other.in_bytes);
        self.delivery_errors = self.delivery_errors.max(other.delivery_errors);
        self.reconnects = self.reconnects.max(other.reconnects);
        self.dlq = self.dlq.max(other.dlq);
        self.loop_dropped = self.loop_dropped.max(other.loop_dropped);
    }
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    /// The totals of every `PumpStats` that has been dropped.
    retired: Totals,
    /// The `PumpStats` alive now.
    live: HashMap<u64, (RouteDirection, Weak<PumpStats>)>,
    /// The largest totals handed out so far. A stats object whose last owner
    /// has let go but has not moved its totals yet is in neither `live` nor
    /// `retired` for a moment; the floor keeps that moment from showing.
    floor: Totals,
}

/// Keeps the counters of an instance's bridges monotonic (see the header).
#[derive(Default)]
pub struct BridgeLedger {
    reconnects: Arc<AtomicU64>,
    inner: parking_lot::Mutex<Inner>,
}

impl BridgeLedger {
    /// The counter `SharedConnection` adds a dropped connection to.
    pub fn reconnect_counter(&self) -> Arc<AtomicU64> {
        self.reconnects.clone()
    }

    pub(super) fn next_id(&self) -> u64 {
        let mut inner = self.inner.lock();
        inner.next_id += 1;
        inner.next_id
    }

    pub(super) fn register(&self, id: u64, direction: RouteDirection, stats: &Arc<PumpStats>) {
        self.inner
            .lock()
            .live
            .insert(id, (direction, Arc::downgrade(stats)));
    }

    /// Called by `PumpStats::drop`: the totals stay in the ledger.
    pub(super) fn retire(&self, id: u64, direction: RouteDirection, stats: &PumpStats) {
        let mut inner = self.inner.lock();
        inner.live.remove(&id);
        inner.retired.add_pump(direction, stats);
    }

    /// The totals now: the retired ones plus those of the live stats, never
    /// less than what an earlier call returned.
    pub fn totals(&self) -> Totals {
        let (mut sum, held) = {
            let inner = self.inner.lock();
            let held: Vec<(RouteDirection, Arc<PumpStats>)> = inner
                .live
                .values()
                .filter_map(|(d, weak)| weak.upgrade().map(|stats| (*d, stats)))
                .collect();
            (inner.retired, held)
        };
        for (direction, stats) in &held {
            sum.add_pump(*direction, stats);
        }
        sum.reconnects = self.reconnects.load(Ordering::Relaxed);
        let result = {
            let mut inner = self.inner.lock();
            inner.floor.raise_to(&sum);
            inner.floor
        };
        // Dropped after the lock is released: the last owner of a stats object
        // retires it into this very ledger.
        drop(held);
        result
    }
}

/// The 14 figures of an instance on this node, as the exporter shows them.
/// Field names are the metric names without the `tentaflow_bus_` prefix.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct BridgeMetrics {
    /// Bridges this node knows for the instance, switched off ones included.
    pub bridges_configured: u64,
    /// Bridges whose state on this node is `running`.
    pub bridges_running: u64,
    /// Enabled bridges that are neither running nor merely `idle` on this node
    /// (see `is_failing`).
    pub bridges_failing: u64,
    pub bridge_out_msgs_total: u64,
    pub bridge_in_msgs_total: u64,
    pub bridge_out_bytes_total: u64,
    pub bridge_in_bytes_total: u64,
    pub bridge_delivery_errors_total: u64,
    pub bridge_reconnects_total: u64,
    pub bridge_dlq_total: u64,
    pub bridge_loop_dropped_total: u64,
    /// Records the largest out route still has to send (a route without a pump
    /// shows the backlog of its group, like the bridge screen).
    pub bridge_out_lag_max: u64,
    /// Age in seconds of the oldest record an out pump holds undelivered.
    pub bridge_out_lag_seconds_max: u64,
    /// Bytes the in pumps hold between reading and writing.
    pub bridge_in_inflight_bytes: u64,
}

impl BridgeMetrics {
    pub fn with_totals(totals: Totals) -> Self {
        Self {
            bridge_out_msgs_total: totals.out_msgs,
            bridge_in_msgs_total: totals.in_msgs,
            bridge_out_bytes_total: totals.out_bytes,
            bridge_in_bytes_total: totals.in_bytes,
            bridge_delivery_errors_total: totals.delivery_errors,
            bridge_reconnects_total: totals.reconnects,
            bridge_dlq_total: totals.dlq,
            bridge_loop_dropped_total: totals.loop_dropped,
            ..Self::default()
        }
    }
}

/// Whether a bridge in `state` counts as failing: it is enabled (a switched-off
/// bridge is not a failure) and does not run. `idle` is excluded: it is what a
/// node that has nothing to do for the bridge (it leads none of the partitions)
/// says, and a trigger on it would fire on every follower forever.
pub fn is_failing(state: super::status::BridgeState) -> bool {
    use super::status::BridgeState::*;
    !matches!(state, Running | Idle | BridgeDisabled)
}

/// Seconds since `head_ms`, 0 when there is no head or it lies in the future.
pub fn age_seconds(head_ms: i64, now_ms: i64) -> u64 {
    if head_ms <= 0 {
        return 0;
    }
    u64::try_from(now_ms.saturating_sub(head_ms)).unwrap_or(0) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::status::BridgeState;

    #[test]
    fn only_an_enabled_bridge_that_should_run_and_does_not_is_failing() {
        assert!(!is_failing(BridgeState::Running));
        assert!(!is_failing(BridgeState::Idle));
        assert!(!is_failing(BridgeState::BridgeDisabled));
        for state in [
            BridgeState::Reconnecting,
            BridgeState::AccessRefused,
            BridgeState::KeyDisabled,
            BridgeState::KeyMissing,
            BridgeState::PausedByAdmin,
            BridgeState::EnvironmentMismatch,
            BridgeState::ConfigInvalid,
            BridgeState::DriverUnavailable,
            BridgeState::WaitingForReplication,
        ] {
            assert!(is_failing(state), "{state:?}");
        }
    }

    #[test]
    fn the_age_of_the_head_is_whole_seconds_and_never_negative() {
        assert_eq!(age_seconds(0, 10_000), 0);
        assert_eq!(age_seconds(4_500, 10_000), 5);
        assert_eq!(age_seconds(20_000, 10_000), 0);
    }

    #[test]
    fn dropped_stats_keep_counting_in_the_totals() {
        let ledger = Arc::new(BridgeLedger::default());
        let out = PumpStats::tracked(1, &ledger, RouteDirection::Out);
        let inbound = PumpStats::tracked(1, &ledger, RouteDirection::In);
        out.record_ok(3, 30, 2);
        out.record_error("send", "boom", 2);
        inbound.record_ok(2, 20, 2);
        inbound.note_rejection("mapping", "bad", 2);
        inbound.loop_dropped.fetch_add(4, Ordering::Relaxed);

        let before = ledger.totals();
        assert_eq!(
            (before.out_msgs, before.out_bytes, before.delivery_errors),
            (3, 30, 1)
        );
        assert_eq!((before.in_msgs, before.in_bytes), (2, 20));
        assert_eq!((before.dlq, before.loop_dropped), (1, 4));

        drop(out);
        drop(inbound);
        assert_eq!(ledger.totals(), before, "nothing is lost with the stats");

        let again = PumpStats::tracked(5, &ledger, RouteDirection::Out);
        again.record_ok(1, 10, 6);
        let after = ledger.totals();
        assert_eq!((after.out_msgs, after.out_bytes), (4, 40));
    }

    #[test]
    fn a_carried_stats_object_is_counted_once() {
        let ledger = Arc::new(BridgeLedger::default());
        let stats = PumpStats::tracked(1, &ledger, RouteDirection::Out);
        stats.record_ok(2, 20, 2);
        let carried = stats.clone();
        stats.restart(3);
        drop(stats);
        assert_eq!(ledger.totals().out_msgs, 2);
        carried.record_ok(1, 10, 4);
        assert_eq!(ledger.totals().out_msgs, 3);
    }
}
