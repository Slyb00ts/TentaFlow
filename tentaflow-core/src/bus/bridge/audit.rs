// =============================================================================
// File: bus/bridge/audit.rs - windowed audit rows of the bridge runtime
// =============================================================================
// PLAN-M5-MOSTKI section 5.4 / 15. A bridge that flaps or fails per message
// must not flood the hash-chained audit log, so the three runtime rows
// (`bus.bridge.state`, `bus.bridge.delivery_failed`, `bus.bridge.loop_dropped`)
// are written at most once per window and bridge, and fold what happened in
// between into one `count`. The first occurrence is written at once (an
// isolated failure is never invisible), the rest wait for the window to pass,
// the way `AuditWindows` of the engine treats `bus.quota.exceeded` - but per
// bridge, which the engine's per-(org, action) bucket cannot do.
//
// A row names the bridge, its routes and counts. Never a payload value, a
// secret, or text a broker sent.
// =============================================================================

use std::collections::{HashMap, HashSet};

use parking_lot::Mutex;

use crate::db::DbPool;

use super::status::{BridgeSnapshot, BridgeState};

/// At most one row per bridge and action in this window.
pub const AUDIT_WINDOW_MS: i64 = 60_000;

pub const ACTION_STATE: &str = "bus.bridge.state";
/// A message an `out` route gave up on and set aside (`rejected` grew).
pub const ACTION_DELIVERY_FAILED: &str = "bus.bridge.delivery_failed";
/// Messages the retention of the source removed before the route read them:
/// lost (`gap_msgs` grew; `count` is the number of messages).
pub const ACTION_DATA_GAP: &str = "bus.bridge.data_gap";
/// An `out` route met an error and tries again (`errors` grew): a refused
/// connection, a key that lost its right, a send that is retried. Nothing is
/// lost by it.
pub const ACTION_DELIVERY_RETRY: &str = "bus.bridge.delivery_retry";
pub const ACTION_LOOP_DROPPED: &str = "bus.bridge.loop_dropped";

/// One row due to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    pub org_id: String,
    pub bridge_id: String,
    pub action: &'static str,
    /// Occurrences this row stands for (state changes, failed deliveries,
    /// dropped messages).
    pub count: u64,
    /// `key=value` facts of the latest occurrence.
    pub details: String,
}

struct Bucket {
    org_id: String,
    last_write_ms: i64,
    pending: u64,
    detail: String,
}

#[derive(Default)]
struct Seen {
    state: Option<BridgeState>,
    errors: HashMap<String, u64>,
    rejected: HashMap<String, u64>,
    gaps: HashMap<String, u64>,
    loop_dropped: HashMap<String, u64>,
}

#[derive(Default)]
struct Inner {
    buckets: HashMap<(String, &'static str), Bucket>,
    seen: HashMap<String, Seen>,
}

/// Remembers what was already reported and when a row was last written.
#[derive(Default)]
pub struct BridgeAudit {
    inner: Mutex<Inner>,
}

impl Inner {
    /// Adds `add` occurrences; a row comes back when the window allows one.
    fn note(
        &mut self,
        org_id: &str,
        bridge_id: &str,
        action: &'static str,
        add: u64,
        detail: &str,
        now_ms: i64,
    ) -> Option<AuditRow> {
        let key = (bridge_id.to_string(), action);
        let Some(bucket) = self.buckets.get_mut(&key) else {
            if add == 0 {
                return None;
            }
            self.buckets.insert(
                key,
                Bucket {
                    org_id: org_id.to_string(),
                    last_write_ms: now_ms,
                    pending: 0,
                    detail: String::new(),
                },
            );
            return Some(AuditRow {
                org_id: org_id.to_string(),
                bridge_id: bridge_id.to_string(),
                action,
                count: add,
                details: detail.to_string(),
            });
        };
        if add > 0 {
            bucket.pending = bucket.pending.saturating_add(add);
            bucket.detail = detail.to_string();
        }
        if bucket.pending > 0 && now_ms.saturating_sub(bucket.last_write_ms) >= AUDIT_WINDOW_MS {
            let row = AuditRow {
                org_id: bucket.org_id.clone(),
                bridge_id: bridge_id.to_string(),
                action,
                count: std::mem::take(&mut bucket.pending),
                details: std::mem::take(&mut bucket.detail),
            };
            bucket.last_write_ms = now_ms;
            return Some(row);
        }
        None
    }
}

impl BridgeAudit {
    /// Takes every pending bucket of the bridges `select` names, drops those
    /// buckets and returns their rows.
    fn drain(inner: &mut Inner, select: impl Fn(&str) -> bool) -> Vec<AuditRow> {
        let mut rows = Vec::new();
        inner.buckets.retain(|(bridge, action), bucket| {
            if !select(bridge) {
                return true;
            }
            if bucket.pending > 0 {
                rows.push(AuditRow {
                    org_id: bucket.org_id.clone(),
                    bridge_id: bridge.clone(),
                    action: *action,
                    count: bucket.pending,
                    details: std::mem::take(&mut bucket.detail),
                });
            }
            false
        });
        rows
    }

    /// Everything still folded, for a supervisor that is closing.
    pub fn flush_all(&self) -> Vec<AuditRow> {
        let mut inner = self.inner.lock();
        inner.seen.clear();
        Self::drain(&mut inner, |_| true)
    }

    /// Compares what the bridges of this node report now with what was
    /// reported before and returns the rows that are due. `now_ms` is the
    /// caller's clock, so a test can step through windows.
    pub fn observe(&self, snapshots: &[(String, BridgeSnapshot)], now_ms: i64) -> Vec<AuditRow> {
        let mut inner = self.inner.lock();
        let mut rows = Vec::new();
        let live: HashSet<&str> = snapshots
            .iter()
            .map(|(_, s)| s.bridge_id.as_str())
            .collect();
        for (org, snapshot) in snapshots {
            let org = org.as_str();
            let bridge = snapshot.bridge_id.as_str();
            let mut seen = inner.seen.remove(bridge).unwrap_or_default();
            // A state change.
            let changed = seen.state != Some(snapshot.state);
            let detail = format!(
                "from={} to={}",
                seen.state.map_or("none", BridgeState::as_str),
                snapshot.state.as_str()
            );
            seen.state = Some(snapshot.state);
            rows.extend(inner.note(
                org,
                bridge,
                ACTION_STATE,
                u64::from(changed),
                &detail,
                now_ms,
            ));
            // Failed deliveries of the `out` routes and dropped loops, as the
            // growth of the counters of each route since the last look. A
            // counter that went down belongs to a pump that restarted.
            let mut gapped = 0u64;
            let mut gapped_detail = String::new();
            let mut retried = 0u64;
            let mut retried_detail = String::new();
            let mut failed = 0u64;
            let mut failed_detail = String::new();
            let mut looped = 0u64;
            let mut looped_detail = String::new();
            for route in &snapshot.routes {
                let before = seen.errors.get(&route.route_id).copied().unwrap_or(0);
                let grown = if route.errors >= before {
                    route.errors - before
                } else {
                    route.errors
                };
                let last = route
                    .last_error
                    .as_ref()
                    .map_or("none", |e| e.code.as_str());
                if route.direction == "out" && grown > 0 {
                    retried += grown;
                    retried_detail =
                        format!("route={} topic={} last={last}", route.route_id, route.topic);
                }
                seen.errors.insert(route.route_id.clone(), route.errors);
                let before = seen.rejected.get(&route.route_id).copied().unwrap_or(0);
                let grown = if route.rejected >= before {
                    route.rejected - before
                } else {
                    route.rejected
                };
                if route.direction == "out" && grown > 0 {
                    failed += grown;
                    failed_detail =
                        format!("route={} topic={} last={last}", route.route_id, route.topic);
                }
                seen.rejected.insert(route.route_id.clone(), route.rejected);
                let before = seen.gaps.get(&route.route_id).copied().unwrap_or(0);
                let grown = if route.gap_msgs >= before {
                    route.gap_msgs - before
                } else {
                    route.gap_msgs
                };
                if grown > 0 {
                    gapped += grown;
                    let mut sources: Vec<&str> = route
                        .source_positions
                        .iter()
                        .map(|p| p.topic.as_str())
                        .collect();
                    sources.dedup();
                    gapped_detail = format!(
                        "route={} direction={} topic={}{}",
                        route.route_id,
                        route.direction,
                        route.topic,
                        if sources.is_empty() {
                            String::new()
                        } else {
                            format!(" source_topic={}", sources.join(","))
                        }
                    );
                }
                seen.gaps.insert(route.route_id.clone(), route.gap_msgs);
                let before = seen.loop_dropped.get(&route.route_id).copied().unwrap_or(0);
                let grown = if route.loop_dropped >= before {
                    route.loop_dropped - before
                } else {
                    route.loop_dropped
                };
                if grown > 0 {
                    looped += grown;
                    looped_detail = format!("route={} topic={}", route.route_id, route.topic);
                }
                seen.loop_dropped
                    .insert(route.route_id.clone(), route.loop_dropped);
            }
            rows.extend(inner.note(org, bridge, ACTION_DATA_GAP, gapped, &gapped_detail, now_ms));
            rows.extend(inner.note(
                org,
                bridge,
                ACTION_DELIVERY_RETRY,
                retried,
                &retried_detail,
                now_ms,
            ));
            rows.extend(inner.note(
                org,
                bridge,
                ACTION_DELIVERY_FAILED,
                failed,
                &failed_detail,
                now_ms,
            ));
            rows.extend(inner.note(
                org,
                bridge,
                ACTION_LOOP_DROPPED,
                looped,
                &looped_detail,
                now_ms,
            ));
            inner.seen.insert(bridge.to_string(), seen);
        }
        // A bridge that is gone leaves nothing to remember, but what it had
        // folded is written now, not lost with it.
        inner
            .seen
            .retain(|bridge, _| live.contains(bridge.as_str()));
        rows.extend(Self::drain(&mut inner, |bridge| !live.contains(bridge)));
        rows
    }
}

/// Writes one row: resource `bridge:<id>` like the rows of the store, details
/// with the organisation and the count.
pub fn write_row(db: &DbPool, node_id: &str, row: &AuditRow) {
    let details = format!("org_id={} count={} {}", row.org_id, row.count, row.details);
    if let Err(e) = crate::db::repository::log_audit(
        db,
        None,
        None,
        row.action,
        Some(&format!("bridge:{}", row.bridge_id)),
        Some(details.trim_end()),
        None,
        Some(node_id),
    ) {
        tracing::warn!(action = row.action, error = %e, "bridges: audit row not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::status::RouteSnapshot;

    fn route(id: &str, direction: &str, errors: u64, loop_dropped: u64) -> RouteSnapshot {
        RouteSnapshot {
            route_id: id.to_string(),
            direction: direction.to_string(),
            topic: "orders".to_string(),
            state: BridgeState::Running,
            since_ms: 0,
            detail: None,
            lag: 0,
            msgs: 0,
            bytes: 0,
            errors,
            rejected: 0,
            dropped: 0,
            loop_dropped,
            fenced: 0,
            deduplicated: 0,
            gap_msgs: 0,
            inflight_bytes: 0,
            last_ok_ms: 0,
            last_error: None,
            source_positions: Vec::new(),
            cursor_reset: None,
            session_epoch: 0,
        }
    }

    fn snapshot(state: BridgeState, routes: Vec<RouteSnapshot>) -> Vec<(String, BridgeSnapshot)> {
        vec![(
            "org".to_string(),
            BridgeSnapshot {
                v: 1,
                bridge_id: "b1".to_string(),
                node_id: "n".to_string(),
                ts_ms: 0,
                generation: 1,
                state,
                since_ms: 0,
                detail: None,
                cert_expires_ms: None,
                protocol: None,
                routes,
            },
        )]
    }

    fn by_action(rows: &[AuditRow], action: &str) -> Vec<AuditRow> {
        rows.iter()
            .filter(|r| r.action == action)
            .cloned()
            .collect()
    }

    #[test]
    fn the_gap_of_an_in_route_names_its_direction_and_the_topics_of_the_source() {
        let audit = BridgeAudit::default();
        audit.observe(
            &snapshot(BridgeState::Running, vec![route("r-in", "in", 0, 0)]),
            0,
        );
        let mut skipped = route("r-in", "in", 0, 0);
        skipped.gap_msgs = 50;
        skipped.source_positions = ["orders", "orders", "refunds"]
            .iter()
            .enumerate()
            .map(|(i, topic)| super::super::driver::SourcePosition {
                topic: topic.to_string(),
                partition: i as i32,
                next_offset: 1,
                high_watermark: 1,
                last_ts_ms: 0,
            })
            .collect();
        let rows = audit.observe(&snapshot(BridgeState::Running, vec![skipped]), 1_000);
        let gap = by_action(&rows, ACTION_DATA_GAP);
        assert_eq!((gap.len(), gap[0].count), (1, 50));
        assert!(
            gap[0].details.contains("direction=in")
                && gap[0].details.contains("source_topic=orders,refunds"),
            "{}",
            gap[0].details
        );
    }

    #[test]
    fn rows_name_the_bridge_and_counts_and_nothing_else() {
        let local = {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            std::sync::Arc::new(crate::db::Db::from_connection(conn))
        };
        let row = AuditRow {
            org_id: "org-1".to_string(),
            bridge_id: "b1".to_string(),
            action: ACTION_DELIVERY_FAILED,
            count: 4,
            details: "route=r topic=orders last=connect_failed".to_string(),
        };
        write_row(&local, "node-a", &row);
        let logs = crate::db::repository::list_audit_logs(
            &local,
            &crate::db::models::AuditLogFilters {
                action: Some(ACTION_DELIVERY_FAILED.to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].resource.as_deref(), Some("bridge:b1"));
        assert_eq!(
            logs[0].details.as_deref(),
            Some("org_id=org-1 count=4 route=r topic=orders last=connect_failed")
        );
        assert_eq!(logs[0].node_id.as_deref(), Some("node-a"));
    }
}
