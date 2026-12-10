// =============================================================================
// File: bus/bridge/cursor_store.rs - where in routes keep their read position
// =============================================================================
// PLAN-M5-MOSTKI section 18.4. A source that has no consumer group of its own
// for the bridge (Kafka: the bridge is the only reader of its topics, and does
// not commit to Kafka) needs somewhere to remember how far each route has
// read. That is the cursor topic of the bridge, `__bridge.<bridge_id>.cursor`,
// one record per write:
//
//   key    the route id
//   value  JSON `CursorRecord`: the whole picture of the route (every
//          partition), so a read never has to merge deltas
//
// What a reader makes of the topic:
//   - it reads backwards, a page at a time, and keeps only the records of its
//     own route. The newest record of the route decides; a tombstone
//     (`removed`) means the route is gone and what is older than it is void;
//   - among the live records the highest epoch wins, and within the epoch each
//     partition takes its largest `next_offset`. Every position written was
//     already safe in TentaBus, so the largest is the right one, and two
//     nodes that write for a moment at once cannot move a route back;
//   - a driver that has not yet seen an administrator's higher epoch may still
//     write the old one for a few seconds (it looks every write interval and
//     stops writing at once when it sees it). So the scan does not stop at
//     the first live record: it goes on until what it reads is older than
//     `STALE_WRITE_BOUND_MS` before it, which proves that no higher epoch is
//     hidden behind a run of stale writes;
//   - the topic is made with the first in route of the bridge (the bridge
//     store does it), so a missing topic was deleted: the positions may be
//     lost (`CursorStoreError::Lost`). No record of the route is a first start
//     only when nothing could have been dropped from the topic (it still
//     begins at offset 0, or what it still holds begins before the route was
//     made); otherwise the positions may be lost too. A topic made again
//     after the route (an administrator's move of another route recovered
//     it) is not a topic that was never cut: it begins at offset 0, but it
//     is a new incarnation, and a route with no record in it is lost too.
//     A lost cursor stops the route instead of starting it at the end of its
//     source.
//
// A record is compact: the topic names are listed once and a position is
// `[topic index, partition, next offset, timestamp]`, which keeps a route of
// 256 partitions under 10 KB (see `BRIDGE_CURSOR_RETENTION_BYTES`).
//
// The driver talks to `CursorStore`; it never sees the bus.
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::bus::{BridgeLogFrom, BridgeLogWindow, BusService};

/// The version of the record format.
pub const CURSOR_FORMAT: u32 = 1;

/// How many records one read of the cursor topic takes.
const PAGE: usize = 256;

/// How long before the newest record of a route a scan keeps looking for a
/// higher epoch. A driver that sees one stops writing within a write
/// interval (a few seconds) and the nodes' clocks agree to well within this.
const STALE_WRITE_BOUND_MS: i64 = 60_000;

/// How long a verdict of `Lost` is kept, so the retries of a route that
/// cannot open do not read the topic again each time. A kept verdict is
/// still checked cheaply on every use (`BusCursorStore::still_lost`): a move
/// by an administrator ends it at once.
const LOST_FOR: Duration = Duration::from_secs(30);

/// How much later than its route a topic may be made and still be the one
/// the route was made with: the bridge store stamps the route, then makes the
/// topic. A topic newer than this is a later incarnation.
const TOPIC_AFTER_ROUTE_SLACK_MS: i64 = 60_000;

/// A verdict of `Lost` and what it was drawn from.
#[derive(Debug, Clone, Copy)]
struct LostVerdict {
    at: Instant,
    /// The end of the topic when the verdict was drawn, `None` when there
    /// was no topic.
    seen: Option<u64>,
    /// The incarnation of the topic the verdict was drawn from, `None` when
    /// there was no topic.
    generation: Option<u64>,
}

/// Where `tail_epoch` goes on reading a route from: the incarnation of the
/// topic it looked at, and the end it saw.
#[derive(Debug, Clone, Copy)]
struct Tail {
    generation: u64,
    offset: u64,
}

/// The position of one partition of a source: the offset the next record to
/// read has. Everything before it is in TentaBus.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CursorPosition {
    pub topic: String,
    pub partition: i32,
    pub next_offset: i64,
    /// The source's timestamp (ms) of the last record behind `next_offset`,
    /// 0 when none was read yet.
    pub last_ts_ms: i64,
    /// A fingerprint of the record behind `next_offset` (its key, headers and
    /// start of its value: what compaction never rewrites), `None` when none
    /// was kept (a cursor written before it existed, nothing read yet). The
    /// timestamp alone cannot tell the record again: a log cleaner rewrites
    /// the time of a topic that stamps the append time.
    pub identity: Option<u32>,
    /// The leader epoch of the partition the last time it was looked at. A
    /// topic made again starts at epoch 0 again.
    pub leader_epoch: Option<i32>,
}

/// Who moved the read position by hand, written by the administrator's reset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorReset {
    pub at_ms: i64,
    pub user_id: String,
    pub to: String,
    pub request_id: String,
}

/// One record of the cursor topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorRecord {
    pub v: u32,
    pub route_id: String,
    /// Starts at 1 and grows only when an administrator moves the position:
    /// a running driver that sees a higher one than its own takes the new
    /// positions up.
    pub epoch: u32,
    pub positions: Vec<CursorPosition>,
    pub written_at_ms: i64,
    /// The node that wrote the record (filled in by the store).
    pub node: String,
    pub reset: Option<CursorReset>,
    /// The route is gone from the bridge: what was saved for it is void.
    pub removed: bool,
}

impl CursorRecord {
    pub fn new(route_id: &str, epoch: u32, positions: Vec<CursorPosition>, now_ms: i64) -> Self {
        Self {
            v: CURSOR_FORMAT,
            route_id: route_id.to_string(),
            epoch,
            positions,
            written_at_ms: now_ms,
            node: String::new(),
            reset: None,
            removed: false,
        }
    }

    /// The tombstone of a route that was removed.
    pub fn tombstone(route_id: &str, now_ms: i64) -> Self {
        Self {
            removed: true,
            ..Self::new(route_id, 0, Vec::new(), now_ms)
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(&Wire::from(self)).expect("a cursor record is plain data")
    }

    /// `None` for what is not a record of this format (another version, or
    /// bytes that are no record at all): it is not ours to read.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let wire: Wire = serde_json::from_slice(bytes).ok()?;
        if wire.v != CURSOR_FORMAT {
            return None;
        }
        let positions = wire
            .positions
            .iter()
            .enumerate()
            .map(|(at, &(topic, partition, next_offset, last_ts_ms))| {
                Some(CursorPosition {
                    topic: wire.topics.get(usize::try_from(topic).ok()?)?.clone(),
                    partition,
                    next_offset,
                    last_ts_ms,
                    identity: wire.extras.get(at).and_then(|e| e.0),
                    leader_epoch: wire.extras.get(at).and_then(|e| e.1),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            v: wire.v,
            route_id: wire.route_id,
            epoch: wire.epoch,
            positions,
            written_at_ms: wire.written_at_ms,
            node: wire.node,
            reset: wire.reset,
            removed: wire.removed,
        })
    }
}

/// A record as it is written: see the head of this file.
#[derive(Serialize, Deserialize)]
struct Wire {
    v: u32,
    #[serde(rename = "r")]
    route_id: String,
    #[serde(rename = "e")]
    epoch: u32,
    #[serde(rename = "t", default)]
    topics: Vec<String>,
    /// `(topic index, partition, next offset, timestamp ms)`.
    #[serde(rename = "p", default)]
    positions: Vec<(u32, i32, i64, i64)>,
    /// Per position, in the same order: `(identity, leader epoch)`. A field
    /// of its own (not a longer position) so that a record without it, from
    /// before it existed, still reads: its positions have neither.
    #[serde(rename = "f", default, skip_serializing_if = "Vec::is_empty")]
    extras: Vec<(Option<u32>, Option<i32>)>,
    #[serde(rename = "w")]
    written_at_ms: i64,
    #[serde(rename = "n", default, skip_serializing_if = "String::is_empty")]
    node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reset: Option<CursorReset>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
}

impl From<&CursorRecord> for Wire {
    fn from(record: &CursorRecord) -> Self {
        let mut topics: Vec<String> = Vec::new();
        let positions = record
            .positions
            .iter()
            .map(|position| {
                let index = topics
                    .iter()
                    .position(|topic| *topic == position.topic)
                    .unwrap_or_else(|| {
                        topics.push(position.topic.clone());
                        topics.len() - 1
                    });
                (
                    index as u32,
                    position.partition,
                    position.next_offset,
                    position.last_ts_ms,
                )
            })
            .collect();
        let extras = if record
            .positions
            .iter()
            .any(|p| p.identity.is_some() || p.leader_epoch.is_some())
        {
            record
                .positions
                .iter()
                .map(|p| (p.identity, p.leader_epoch))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            v: record.v,
            route_id: record.route_id.clone(),
            epoch: record.epoch,
            topics,
            positions,
            extras,
            written_at_ms: record.written_at_ms,
            node: record.node.clone(),
            reset: record.reset.clone(),
            removed: record.removed,
        }
    }
}

/// The picture to start a route from: the records of one run of live records
/// of a route, oldest first, merged. The highest epoch wins; within it every
/// partition keeps its largest `next_offset`. The fields besides the
/// positions come from the newest record of that epoch.
///
/// Two administrators' moves can land on the same epoch. The newest record
/// that carries a move decides which one counts, and within the epoch only
/// the records of that move are merged (the records of a driver that took
/// it up carry it too): merging the positions of two moves would start the
/// route at the larger of two places nobody asked for.
pub fn merge(records: &[CursorRecord]) -> Option<CursorRecord> {
    let epoch = records.iter().map(|r| r.epoch).max()?;
    let decided = records
        .iter()
        .rev()
        .filter(|r| r.epoch == epoch)
        .find_map(|r| r.reset.as_ref().map(|reset| reset.request_id.as_str()));
    let mut best: BTreeMap<(&str, i32), &CursorPosition> = BTreeMap::new();
    let mut newest = None;
    for record in records.iter().filter(|r| {
        r.epoch == epoch
            && decided.is_none_or(|id| r.reset.as_ref().is_some_and(|m| m.request_id == id))
    }) {
        newest = Some(record);
        for position in &record.positions {
            let key = (position.topic.as_str(), position.partition);
            match best.get(&key) {
                Some(held) if held.next_offset >= position.next_offset => {}
                _ => {
                    best.insert(key, position);
                }
            }
        }
    }
    let newest = newest?;
    Some(CursorRecord {
        positions: best.into_values().cloned().collect(),
        ..newest.clone()
    })
}

/// What `CursorStore::load` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded {
    /// The route has saved positions.
    Saved(CursorRecord),
    /// The route has none and nothing could have been lost: it starts by the
    /// rule of its settings.
    Fresh,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CursorStoreError {
    /// The route has no saved positions, but they may have been dropped from
    /// the topic (retention by size) or the topic may have been deleted.
    #[error("the saved read position may have been lost")]
    Lost,
    /// The topic could not be read or written now.
    #[error("the cursor topic is unavailable: {0}")]
    Unavailable(String),
}

/// The cursor topic of one bridge, as the driver of an in route sees it.
#[async_trait]
pub trait CursorStore: Send + Sync {
    /// The saved positions of `route_id`, and from here on the point
    /// `tail_epoch` reads the news from.
    async fn load(&self, route_id: &str) -> Result<Loaded, CursorStoreError>;

    /// Writes the whole picture of a route. The store fills in the node.
    async fn save(&self, record: &CursorRecord) -> Result<(), CursorStoreError>;

    /// The merged picture of what was written for `route_id` since the last
    /// `load` or `tail_epoch` (by anyone, this driver included), `None` when
    /// nothing was. Only the new records are read.
    async fn tail_epoch(&self, route_id: &str) -> Result<Option<CursorRecord>, CursorStoreError>;

    /// The highest epoch of any deduplication mark the route's records
    /// left in TentaBus (`0`: none, or a store that cannot tell). A route
    /// that starts with no saved cursor begins above it: a cursor that was
    /// lost and made again must not write under an epoch the marks fence.
    async fn mark_epoch(&self, _route_id: &str) -> Result<u32, CursorStoreError> {
        Ok(0)
    }
}

// ---------------------------------------------------------------------------
// The store on the bus
// ---------------------------------------------------------------------------

/// What reading one more page decided.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Not yet: the topic goes on further back.
    More,
    Done(Result<Loaded, CursorStoreError>),
}

/// A scan of the cursor topic backwards for one route: it is fed a page at a
/// time (newest page first) and keeps only the records of the route.
struct Scan<'a> {
    route_id: &'a str,
    /// When the route was made (ms); see `Scan::page`.
    created_at_ms: i64,
    /// The live records of the route met so far, newest first.
    live: Vec<CursorRecord>,
}

/// Whether the topic `window` was read from was made after the route was (a
/// later incarnation than the route's own), which a route that has no record
/// in it cannot start from.
fn made_after(window: &BridgeLogWindow, route_created_at_ms: i64) -> bool {
    route_created_at_ms > 0
        && window.created_at_ms > route_created_at_ms.saturating_add(TOPIC_AFTER_ROUTE_SLACK_MS)
}

impl<'a> Scan<'a> {
    fn new(route_id: &'a str, created_at_ms: i64) -> Self {
        Self {
            route_id,
            created_at_ms,
            live: Vec::new(),
        }
    }

    fn found(&self) -> Option<Loaded> {
        let oldest_first: Vec<CursorRecord> = self.live.iter().rev().cloned().collect();
        merge(&oldest_first).map(Loaded::Saved)
    }

    /// Takes one page (`window.records` oldest first, the page's records
    /// only) and says whether the scan is over.
    fn page(&mut self, window: &BridgeLogWindow) -> Step {
        for record in window.records.iter().rev() {
            if record.key.as_deref() != Some(self.route_id.as_bytes()) {
                continue;
            }
            let Some(decoded) = CursorRecord::decode(&record.payload) else {
                continue;
            };
            if decoded.route_id != self.route_id {
                continue;
            }
            if decoded.removed {
                // What is older than the tombstone is void.
                return Step::Done(Ok(self.found().unwrap_or(Loaded::Fresh)));
            }
            self.live.push(decoded);
        }
        let oldest = window.records.first();
        // An empty page read the whole of what the topic retains.
        let reached_start = oldest.is_none_or(|r| r.offset <= window.earliest_offset);
        if reached_start {
            if let Some(found) = self.found() {
                return Step::Done(Ok(found));
            }
            // The route writes from the moment it is made, so what the topic
            // still holds that is older than the route proves nothing of the
            // route was dropped; so does a topic that was never cut at its
            // start. Neither proves it of a topic made after the route: the
            // route's record, if it had one, went with the old topic.
            if made_after(window, self.created_at_ms) {
                return Step::Done(Err(CursorStoreError::Lost));
            }
            let intact = window.earliest_offset == 0
                || oldest.is_some_and(|r| r.timestamp_ms < self.created_at_ms);
            return Step::Done(if intact {
                Ok(Loaded::Fresh)
            } else {
                Err(CursorStoreError::Lost)
            });
        }
        // Records are in, and the topic goes on: a higher epoch may still
        // hide behind a run of writes of a stale driver, but only within the
        // bound of the newest record.
        if let (Some(newest), Some(oldest)) = (self.live.first(), oldest) {
            if oldest.timestamp_ms < newest.written_at_ms.saturating_sub(STALE_WRITE_BOUND_MS) {
                return Step::Done(Ok(self.found().expect("live records were met")));
            }
        }
        Step::More
    }
}

/// `CursorStore` on the cursor topic of one bridge of this instance.
pub struct BusCursorStore {
    svc: Arc<BusService>,
    org_id: String,
    bridge_id: String,
    /// When each route of the bridge was made (ms): see `Scan::page`.
    created_at: HashMap<String, i64>,
    /// Per route, where the next `tail_epoch` reads from.
    tails: Mutex<HashMap<String, Tail>>,
    /// Routes found lost, and when: see `LOST_FOR`.
    lost: Mutex<HashMap<String, LostVerdict>>,
    /// The topic each route writes to, for `mark_epoch`.
    route_topics: HashMap<String, String>,
}

impl BusCursorStore {
    pub fn new(
        svc: Arc<BusService>,
        org_id: String,
        bridge_id: String,
        created_at: HashMap<String, i64>,
    ) -> Self {
        Self {
            svc,
            org_id,
            bridge_id,
            created_at,
            tails: Mutex::new(HashMap::new()),
            lost: Mutex::new(HashMap::new()),
            route_topics: HashMap::new(),
        }
    }

    /// Tells the store the topic each route writes to (route id to topic).
    pub fn with_route_topics(mut self, route_topics: HashMap<String, String>) -> Self {
        self.route_topics = route_topics;
        self
    }

    async fn read(&self, from: BridgeLogFrom) -> Result<Option<BridgeLogWindow>, CursorStoreError> {
        let (svc, org, bridge) = (
            self.svc.clone(),
            self.org_id.clone(),
            self.bridge_id.clone(),
        );
        tokio::task::spawn_blocking(move || svc.read_bridge_cursor(&org, &bridge, from))
            .await
            .map_err(|e| CursorStoreError::Unavailable(e.to_string()))?
            .map_err(|e| CursorStoreError::Unavailable(e.to_string()))
    }

    fn remember_lost(
        &self,
        route_id: &str,
        seen: Option<u64>,
        generation: Option<u64>,
    ) -> CursorStoreError {
        self.lost.lock().insert(
            route_id.to_string(),
            LostVerdict {
                at: Instant::now(),
                seen,
                generation,
            },
        );
        CursorStoreError::Lost
    }

    /// Whether a kept verdict of `Lost` still holds. It does not when the
    /// topic is another incarnation than the one the verdict was drawn from
    /// (or there was none then): a move of an administrator made it, and a
    /// full look decides whether this route has a record in it or is lost
    /// still (`made_after`). Nor does it when the route has a record in the
    /// topic since. Only what was written after the verdict is read, so the
    /// retries of a lost route stay cheap.
    async fn still_lost(
        &self,
        route_id: &str,
        verdict: LostVerdict,
    ) -> Result<bool, CursorStoreError> {
        let from = match verdict.seen {
            Some(offset) => BridgeLogFrom::Offset(offset),
            None => BridgeLogFrom::Last(0),
        };
        let Some(window) = self.read(from).await? else {
            self.lost.lock().insert(
                route_id.to_string(),
                LostVerdict {
                    seen: None,
                    generation: None,
                    ..verdict
                },
            );
            return Ok(true);
        };
        let Some(seen) = verdict.seen else {
            return Ok(false);
        };
        if verdict.generation != Some(window.generation) || window.high_watermark < seen {
            return Ok(false);
        }
        let written = window.records.iter().any(|record| {
            record.key.as_deref() == Some(route_id.as_bytes())
                && CursorRecord::decode(&record.payload)
                    .is_some_and(|decoded| decoded.route_id == route_id)
        });
        if written {
            return Ok(false);
        }
        self.lost.lock().insert(
            route_id.to_string(),
            LostVerdict {
                seen: Some(window.high_watermark),
                ..verdict
            },
        );
        Ok(true)
    }

    /// Reads the cursor topic backwards for `route_id`, a page at a time,
    /// as far as the scan needs (`Scan`). `Err` only when it cannot be read.
    async fn scan(&self, route_id: &str) -> Result<Scanned, CursorStoreError> {
        let created_at_ms = self.created_at.get(route_id).copied().unwrap_or(0);
        let mut scan = Scan::new(route_id, created_at_ms);
        let mut from = BridgeLogFrom::Last(PAGE);
        let mut first: Option<(u64, u64)> = None;
        loop {
            // No topic: it was made with the route, so it was deleted.
            let Some(window) = self.read(from).await? else {
                return Ok(Scanned {
                    outcome: Err(CursorStoreError::Lost),
                    end: None,
                });
            };
            let end = *first.get_or_insert((window.high_watermark, window.generation));
            match scan.page(&window) {
                Step::Done(outcome) => {
                    return Ok(Scanned {
                        outcome,
                        end: Some(end),
                    })
                }
                Step::More => {
                    let before = window.records.first().map_or(0, |r| r.offset);
                    from = BridgeLogFrom::Before {
                        end: before,
                        count: PAGE,
                    };
                }
            }
        }
    }
}

/// What `BusCursorStore::scan` made of the topic: the verdict, and where the
/// topic ended (and which incarnation it was) when the scan began.
struct Scanned {
    outcome: Result<Loaded, CursorStoreError>,
    /// `(end offset, generation)`; `None` when there was no topic.
    end: Option<(u64, u64)>,
}

#[async_trait]
impl CursorStore for BusCursorStore {
    async fn load(&self, route_id: &str) -> Result<Loaded, CursorStoreError> {
        let kept = self.lost.lock().get(route_id).copied();
        if let Some(verdict) = kept {
            if verdict.at.elapsed() < LOST_FOR && self.still_lost(route_id, verdict).await? {
                return Err(CursorStoreError::Lost);
            }
            self.lost.lock().remove(route_id);
        }
        let scanned = self.scan(route_id).await?;
        if let Some((offset, generation)) = scanned.end {
            self.tails
                .lock()
                .insert(route_id.to_string(), Tail { generation, offset });
        }
        match scanned.outcome {
            Ok(loaded) => {
                self.lost.lock().remove(route_id);
                Ok(loaded)
            }
            Err(CursorStoreError::Lost) => Err(self.remember_lost(
                route_id,
                scanned.end.map(|(offset, _)| offset),
                scanned.end.map(|(_, generation)| generation),
            )),
            Err(other) => Err(other),
        }
    }

    async fn save(&self, record: &CursorRecord) -> Result<(), CursorStoreError> {
        let mut record = record.clone();
        record.node = self.svc.local_node_label();
        let (svc, org, bridge) = (
            self.svc.clone(),
            self.org_id.clone(),
            self.bridge_id.clone(),
        );
        tokio::task::spawn_blocking(move || {
            svc.append_bridge_cursor(
                &org,
                &bridge,
                &record.route_id,
                record.encode(),
                record.written_at_ms,
            )
        })
        .await
        .map_err(|e| CursorStoreError::Unavailable(e.to_string()))?
        .map_err(|e| CursorStoreError::Unavailable(e.to_string()))
    }

    async fn mark_epoch(&self, route_id: &str) -> Result<u32, CursorStoreError> {
        let Some(topic) = self.route_topics.get(route_id).cloned() else {
            return Ok(0);
        };
        let (svc, org, route) = (self.svc.clone(), self.org_id.clone(), route_id.to_string());
        tokio::task::spawn_blocking(move || svc.stream_mark_epoch(&org, &topic, &route))
            .await
            .map_err(|e| CursorStoreError::Unavailable(e.to_string()))?
            .map_err(|e| CursorStoreError::Unavailable(e.to_string()))
    }

    async fn tail_epoch(&self, route_id: &str) -> Result<Option<CursorRecord>, CursorStoreError> {
        let kept = self.tails.lock().get(route_id).copied();
        let from = match kept {
            Some(tail) => BridgeLogFrom::Offset(tail.offset),
            None => BridgeLogFrom::Last(0),
        };
        let Some(window) = self.read(from).await? else {
            return Ok(None);
        };
        // The topic is another incarnation than the last look saw (or is
        // shorter than where it ended): it was made again, by the move of an
        // administrator after it was lost. What it holds is new to this look,
        // but the news of this route are found the way a load finds them (a
        // bounded scan back from the end), not by reading the whole topic.
        if kept.is_some_and(|tail| {
            tail.generation != window.generation || window.high_watermark < tail.offset
        }) {
            let scanned = self.scan(route_id).await?;
            if let Some((offset, generation)) = scanned.end {
                self.tails
                    .lock()
                    .insert(route_id.to_string(), Tail { generation, offset });
            }
            return Ok(match scanned.outcome {
                Ok(Loaded::Saved(record)) => Some(record),
                _ => None,
            });
        }
        self.tails.lock().insert(
            route_id.to_string(),
            Tail {
                generation: window.generation,
                offset: window.high_watermark,
            },
        );
        let live: Vec<CursorRecord> = window
            .records
            .iter()
            .filter(|record| record.key.as_deref() == Some(route_id.as_bytes()))
            .filter_map(|record| CursorRecord::decode(&record.payload))
            .filter(|record| record.route_id == route_id && !record.removed)
            .collect();
        Ok(merge(&live))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn position(topic: &str, partition: i32, next_offset: i64) -> CursorPosition {
        CursorPosition {
            topic: topic.to_string(),
            partition,
            next_offset,
            last_ts_ms: 0,
            ..CursorPosition::default()
        }
    }

    fn record(epoch: u32, positions: Vec<CursorPosition>, at: i64) -> CursorRecord {
        CursorRecord::new("r1", epoch, positions, at)
    }

    fn entry(
        offset: u64,
        ts: i64,
        key: &str,
        record: &CursorRecord,
    ) -> crate::bus::FetchedRecordMeta {
        crate::bus::FetchedRecordMeta {
            topic: "__bridge.b.cursor".to_string(),
            partition: 0,
            offset,
            timestamp_ms: ts,
            key: Some(Bytes::from(key.to_string())),
            headers: Vec::new(),
            payload: Bytes::from(record.encode()),
            schema_id: 0,
        }
    }

    #[test]
    fn a_record_survives_the_codec_and_a_foreign_one_is_not_read() {
        let mut saved = record(3, vec![position("orders", 0, 41)], 1_000);
        saved.node = "n1".into();
        saved.reset = Some(CursorReset {
            at_ms: 900,
            user_id: "u1".into(),
            to: "earliest".into(),
            request_id: "q1".into(),
        });
        let text = String::from_utf8(saved.encode()).unwrap();
        assert!(
            text.contains("\"v\":1") && !text.contains("removed"),
            "{text}"
        );
        assert_eq!(CursorRecord::decode(text.as_bytes()), Some(saved));

        // Another version, and bytes that are no record.
        let other = text.replace("\"v\":1", "\"v\":2");
        assert_eq!(CursorRecord::decode(other.as_bytes()), None);
        assert_eq!(CursorRecord::decode(b"not json"), None);
        // A position that names a topic the record does not list.
        let broken = text.replace("[0,0,41,0]", "[3,0,41,0]");
        assert_ne!(broken, text);
        assert_eq!(CursorRecord::decode(broken.as_bytes()), None);
        // A tombstone round-trips with its flag.
        let gone = CursorRecord::tombstone("r1", 5);
        assert!(CursorRecord::decode(&gone.encode()).unwrap().removed);
    }

    #[test]
    fn the_highest_epoch_wins_and_each_partition_keeps_its_largest_offset() {
        let older = record(1, vec![position("t", 0, 900), position("t", 1, 900)], 1);
        let a = record(2, vec![position("t", 0, 10), position("t", 1, 50)], 2);
        let b = record(2, vec![position("t", 0, 30), position("t", 1, 40)], 3);
        let merged = merge(&[older, a, b]).unwrap();
        assert_eq!(merged.epoch, 2);
        assert_eq!(merged.written_at_ms, 3);
        assert_eq!(
            merged.positions,
            vec![position("t", 0, 30), position("t", 1, 50)]
        );
        assert_eq!(merge(&[]), None);
    }

    fn moved_by(request_id: &str, mut record: CursorRecord) -> CursorRecord {
        record.reset = Some(CursorReset {
            at_ms: 1,
            user_id: "u".into(),
            to: "latest".into(),
            request_id: request_id.into(),
        });
        record
    }

    #[test]
    fn two_moves_of_one_epoch_are_never_merged_the_newest_one_counts() {
        let a = moved_by(
            "a",
            record(3, vec![position("t", 0, 90), position("t", 1, 2)], 1),
        );
        let b = moved_by(
            "b",
            record(3, vec![position("t", 0, 5), position("t", 1, 7)], 2),
        );
        // What the driver that took b up writes carries b too.
        let b_later = moved_by(
            "b",
            record(3, vec![position("t", 0, 9), position("t", 1, 7)], 3),
        );
        let merged = merge(&[a.clone(), b.clone(), b_later]).unwrap();
        assert_eq!(
            merged.positions,
            vec![position("t", 0, 9), position("t", 1, 7)],
            "the larger offsets of a are not mixed in"
        );
        assert_eq!(merged.reset.unwrap().request_id, "b");
        // Written the other way round, the other one is the newest.
        let merged = merge(&[b, a]).unwrap();
        assert_eq!(merged.reset.unwrap().request_id, "a");
        // Without a move in the epoch the largest offsets still win.
        let plain = merge(&[
            record(1, vec![position("t", 0, 3)], 1),
            record(1, vec![position("t", 0, 8)], 2),
        ])
        .unwrap();
        assert_eq!(plain.positions, vec![position("t", 0, 8)]);
    }

    /// The pages of `records` (oldest first) as a backwards scan reads them.
    fn scan_pages(
        records: Vec<crate::bus::FetchedRecordMeta>,
        earliest: u64,
        page: usize,
        created_at_ms: i64,
    ) -> (Result<Loaded, CursorStoreError>, usize) {
        let high = records.last().map_or(earliest, |r| r.offset + 1);
        let mut scan = Scan::new("r1", created_at_ms);
        let mut end = records.len();
        let mut pages = 0;
        loop {
            let start = end.saturating_sub(page);
            let window = BridgeLogWindow {
                records: records[start..end].to_vec(),
                earliest_offset: earliest,
                high_watermark: high,
                ..BridgeLogWindow::default()
            };
            pages += 1;
            match scan.page(&window) {
                Step::Done(done) => return (done, pages),
                Step::More => end = start,
            }
        }
    }

    #[test]
    fn a_record_of_256_partitions_is_small() {
        let positions: Vec<CursorPosition> = (0..256)
            .map(|p| CursorPosition {
                topic: "orders".to_string(),
                partition: p,
                next_offset: 1_234_567_890,
                last_ts_ms: 1_733_000_000_000,
                ..CursorPosition::default()
            })
            .collect();
        let encoded = record(1, positions, 1_733_000_000_000).encode();
        assert!(encoded.len() < 10_500, "{} bytes", encoded.len());
        assert_eq!(CursorRecord::decode(&encoded).unwrap().positions.len(), 256);
    }

    #[test]
    fn a_record_of_256_partitions_with_a_fingerprint_and_an_epoch_each_is_still_small() {
        let positions: Vec<CursorPosition> = (0..256)
            .map(|p| CursorPosition {
                topic: "orders".to_string(),
                partition: p,
                next_offset: 1_234_567_890,
                last_ts_ms: 1_733_000_000_000,
                identity: Some(4_000_000_000),
                leader_epoch: Some(12),
            })
            .collect();
        let encoded = record(1, positions.clone(), 1_733_000_000_000).encode();
        assert!(encoded.len() < 15_000, "{} bytes", encoded.len());
        assert_eq!(CursorRecord::decode(&encoded).unwrap().positions, positions);
    }

    #[test]
    fn a_record_written_before_fingerprints_existed_still_reads_without_them() {
        // The exact shape the first format wrote: no `f` field.
        let old = br#"{"v":1,"r":"r1","e":2,"t":["orders"],"p":[[0,0,5,4000],[0,1,7,0]],"w":9}"#;
        let decoded = CursorRecord::decode(old).expect("an old record reads");
        assert_eq!(decoded.positions.len(), 2);
        assert_eq!(decoded.positions[0].next_offset, 5);
        assert_eq!(decoded.positions[0].last_ts_ms, 4000);
        assert!(decoded
            .positions
            .iter()
            .all(|p| p.identity.is_none() && p.leader_epoch.is_none()));
        // Written again without them, it is the old shape (no new field).
        assert!(!String::from_utf8(decoded.encode())
            .unwrap()
            .contains("\"f\""));
    }

    #[test]
    fn a_position_keeps_what_it_has_of_the_fingerprint_and_the_epoch_one_by_one() {
        let mut with = position("t", 0, 5);
        with.identity = Some(77);
        with.leader_epoch = Some(3);
        let mut epoch_only = position("t", 1, 6);
        epoch_only.leader_epoch = Some(0);
        let bare = position("t", 2, 7);
        let wrote = record(1, vec![with, epoch_only, bare], 1);
        assert_eq!(CursorRecord::decode(&wrote.encode()).unwrap(), wrote);
    }

    #[test]
    fn a_tombstone_ends_what_came_before_it() {
        let live = record(1, vec![position("t", 0, 5)], 1);
        let gone = CursorRecord::tombstone("r1", 2);
        let again = record(1, vec![position("t", 0, 9)], 3);
        let all = vec![
            entry(0, 1, "r1", &live),
            entry(1, 2, "r1", &gone),
            entry(2, 3, "r1", &again),
        ];
        // The newest run after the tombstone counts, whatever the page size.
        for page in [1, 2, 3] {
            assert_eq!(
                scan_pages(all.clone(), 0, page, 0).0,
                Ok(Loaded::Saved(record(1, vec![position("t", 0, 9)], 3)))
            );
        }
        // Tombstone newest: the route starts fresh.
        assert_eq!(scan_pages(all[..2].to_vec(), 0, 1, 0).0, Ok(Loaded::Fresh));
    }

    #[test]
    fn a_missing_record_is_a_first_start_only_when_nothing_could_have_been_dropped() {
        let other = CursorRecord::new("r2", 1, vec![position("t", 0, 5)], 100);
        // The topic still begins at offset 0.
        let from_zero = vec![entry(0, 100, "r2", &other)];
        assert_eq!(scan_pages(from_zero, 0, 8, 50).0, Ok(Loaded::Fresh));
        // Cut at its start, and what is left is older than the route: the
        // route's own records (all newer than it) would still be there.
        let cut_old = vec![entry(7, 100, "r2", &other)];
        assert_eq!(scan_pages(cut_old.clone(), 7, 8, 200).0, Ok(Loaded::Fresh));
        // As old as the route is not older: it may have been the first.
        assert_eq!(
            scan_pages(cut_old.clone(), 7, 8, 100).0,
            Err(CursorStoreError::Lost)
        );
        // Cut at its start and what is left is newer than the route: the
        // record of the route may be among what went.
        assert_eq!(scan_pages(cut_old, 7, 8, 50).0, Err(CursorStoreError::Lost));
        // Nothing retained at all, though the topic had records once.
        assert_eq!(
            scan_pages(Vec::new(), 7, 8, 50).0,
            Err(CursorStoreError::Lost)
        );
    }

    #[test]
    fn a_scan_goes_back_through_the_stale_writes_of_a_driver_to_a_higher_epoch() {
        // The administrator moved the route (epoch 2, offset 0) at 100 s; the
        // old driver wrote its epoch 1 twice more before it noticed.
        let moved = record(2, vec![position("t", 0, 0)], 100_000);
        let stale_a = record(1, vec![position("t", 0, 900)], 101_000);
        let stale_b = record(1, vec![position("t", 0, 910)], 103_000);
        let all = vec![
            entry(
                0,
                50_000,
                "r1",
                &record(1, vec![position("t", 0, 800)], 50_000),
            ),
            entry(1, 100_000, "r1", &moved),
            entry(2, 101_000, "r1", &stale_a),
            entry(3, 103_000, "r1", &stale_b),
        ];
        // One record to a page: the first live record is epoch 1, and the
        // scan must go on to meet epoch 2.
        let (loaded, pages) = scan_pages(all.clone(), 0, 1, 0);
        let Ok(Loaded::Saved(found)) = loaded else {
            panic!("saved");
        };
        assert_eq!(found.epoch, 2);
        assert_eq!(found.positions, vec![position("t", 0, 0)]);
        assert!(pages >= 3, "{pages} pages");
        // Far enough behind the newest record, it stops without reading the
        // rest of the topic: two pages of two, with an ancient record on the
        // second and offset 0 never reached.
        let ancient = entry(1, 1_000, "r1", &record(1, vec![position("t", 0, 1)], 1_000));
        let mut shifted: Vec<_> = all[1..].to_vec();
        for (i, e) in shifted.iter_mut().enumerate() {
            e.offset = i as u64 + 2;
        }
        shifted.insert(0, ancient);
        let (loaded, pages) = scan_pages(shifted, 0, 2, 0);
        assert_eq!(pages, 2);
        assert!(matches!(loaded, Ok(Loaded::Saved(found)) if found.epoch == 2));
    }

    mod on_the_bus {
        use super::super::super::test_support::{Fixture, RouteSpec};
        use super::*;

        fn store(fixture: &Fixture, created: i64) -> BusCursorStore {
            BusCursorStore::new(
                fixture.svc.clone(),
                fixture.row.org_id.clone(),
                fixture.row.bridge_id.clone(),
                HashMap::from([("r1".to_string(), created), ("r2".to_string(), created)]),
            )
        }

        /// A bridge of a kind that does not make a cursor topic by itself,
        /// and the cursor topic as the store makes it for a Kafka bridge.
        fn fixture() -> Fixture {
            let fixture = Fixture::new(&[("tt", 1)], vec![RouteSpec::inbound("tt")], false);
            make_topic(&fixture);
            fixture
        }

        fn make_topic(fixture: &Fixture) {
            crate::bus::topics::create_internal_topic(
                &fixture.db,
                &fixture.row.instance_id,
                &fixture.row.org_id,
                &crate::bus::topics::bridge_cursor_topic_name(&fixture.row.bridge_id),
                crate::bus::topics::bridge_cursor_options(),
                crate::services::environment::get_node_environment(&fixture.db),
                crate::bus::now_ms(),
            )
            .expect("cursor topic");
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_route_is_fresh_in_an_empty_topic_and_finds_its_record_behind_many_others() {
            let fixture = fixture();
            let store = store(&fixture, 0);
            assert_eq!(store.load("r1").await.unwrap(), Loaded::Fresh);

            store
                .save(&CursorRecord::new("r1", 1, vec![position("t", 0, 5)], 10))
                .await
                .unwrap();
            // More than two pages of records of another route.
            for n in 0..600 {
                let mut other = CursorRecord::new("r2", 1, vec![position("t", 0, n)], 20);
                other.route_id = "r2".into();
                store.save(&other).await.unwrap();
            }
            let Loaded::Saved(found) = store.load("r1").await.unwrap() else {
                panic!("the record of r1 is behind 600 others");
            };
            assert_eq!(found.positions, vec![position("t", 0, 5)]);
            assert_eq!(found.epoch, 1);
            // The newest of r2 wins by its largest offset.
            let Loaded::Saved(other) = store.load("r2").await.unwrap() else {
                panic!("r2 has records");
            };
            assert_eq!(other.positions, vec![position("t", 0, 599)]);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn the_tail_shows_only_what_was_written_after_the_load() {
            let fixture = fixture();
            let store = store(&fixture, 0);
            store
                .save(&CursorRecord::new("r1", 1, vec![position("t", 0, 5)], 10))
                .await
                .unwrap();
            store.load("r1").await.unwrap();
            assert_eq!(store.tail_epoch("r1").await.unwrap(), None);

            // Another node moved the route: epoch 2, an older position.
            store
                .save(&CursorRecord::new("r1", 2, vec![position("t", 0, 0)], 20))
                .await
                .unwrap();
            let news = store
                .tail_epoch("r1")
                .await
                .unwrap()
                .expect("a news record");
            assert_eq!(news.epoch, 2);
            assert_eq!(news.positions, vec![position("t", 0, 0)]);
            // Read once, not again.
            assert_eq!(store.tail_epoch("r1").await.unwrap(), None);
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_removed_route_starts_fresh_and_a_deleted_topic_is_a_lost_one_that_is_never_made_again(
        ) {
            let fixture = fixture();
            let store = store(&fixture, 0);
            store
                .save(&CursorRecord::new("r1", 1, vec![position("t", 0, 5)], 10))
                .await
                .unwrap();
            store
                .save(&CursorRecord::tombstone("r1", 11))
                .await
                .unwrap();
            assert_eq!(store.load("r1").await.unwrap(), Loaded::Fresh);

            let svc = fixture.svc.clone();
            let (org, bridge) = (fixture.row.org_id.clone(), fixture.row.bridge_id.clone());
            let deleted = tokio::task::spawn_blocking(move || {
                (
                    svc.delete_bridge_cursor(&org, &bridge).unwrap(),
                    svc.delete_bridge_cursor(&org, &bridge).unwrap(),
                )
            })
            .await
            .unwrap();
            assert_eq!(deleted, (true, false));
            // The route had positions once: without the topic they are lost,
            // not a start at the end of the source.
            assert_eq!(store.load("r1").await, Err(CursorStoreError::Lost));
            // Writing does not bring the topic back: a lagging node that
            // makes a topic of the same name would be a second incarnation.
            let error = store
                .save(&CursorRecord::new("r1", 1, vec![position("t", 0, 7)], 30))
                .await
                .unwrap_err();
            assert!(matches!(error, CursorStoreError::Unavailable(_)), "{error}");
            assert_eq!(store.load("r1").await, Err(CursorStoreError::Lost));
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn the_cursor_methods_take_only_a_uuid_for_a_bridge_id() {
            let fixture = fixture();
            let svc = fixture.svc.clone();
            let org = fixture.row.org_id.clone();
            tokio::task::spawn_blocking(move || {
                for bad in ["", "x", "ABCDEF01-2345-6789-ABCD-EF0123456789", "a.b/c"] {
                    assert!(svc
                        .read_bridge_cursor(&org, bad, BridgeLogFrom::Last(1))
                        .is_err());
                    assert!(svc.append_bridge_cursor(&org, bad, "r", vec![], 0).is_err());
                    assert!(svc.delete_bridge_cursor(&org, bad).is_err());
                }
            })
            .await
            .unwrap();
        }
    }
}
