// =============================================================================
// File: bus/bridge/kafka/cursor.rs - the read position of one in route
// =============================================================================
// PLAN-M5-MOSTKI section 18.4. The positions of a route live here in memory
// (`next_offset` per partition, moved forward as TentaBus acknowledges the
// records) and are written to the cursor topic of the bridge by the route's
// housekeeping task: at most once per write interval and only after a change,
// and once in a while without one so that the size limit of the topic never
// pushes out the record of a route that is running. A write is the whole
// picture of the route.
//
// The position moves only on acknowledgement, never on fetch: what is saved
// is in TentaBus. A crash between an acknowledgement and the next write costs
// a repeat of at most the records of that interval.
// =============================================================================

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::time::Instant;

use super::super::cursor_store::{
    CursorPosition, CursorRecord, CursorReset, CursorStore, CursorStoreError,
};
use rskafka::record::Record;

use super::settings::now_ms;

/// How much of a key, a header value or a value goes into the fingerprint of
/// a record, from each end: the cost of one record stays bounded whatever its
/// size, and the length is mixed in as well.
const FINGERPRINT_SPAN: usize = 256;

/// A fingerprint of what compaction and a log cleaner never rewrite in a
/// record (key, headers, value; not the offset and not the time, which a topic
/// that stamps the append time has rewritten by the cleaner). Written to the
/// cursor with the position, so that the record behind a saved position can
/// be told again after a restart. The hash is FNV-1a, spelled out here
/// because its value is persisted and must not change with a library.
pub fn fingerprint(record: &Record) -> u32 {
    fingerprint_of(
        record.key.as_deref(),
        record.value.as_deref(),
        record
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_ref())),
    )
}

/// `fingerprint` of the parts of a record: a caller that keeps only the key
/// and the value of a record without headers makes the same hash later.
pub fn fingerprint_of<'a>(
    key: Option<&[u8]>,
    value: Option<&[u8]>,
    headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
) -> u32 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash = (*hash ^ u64::from(*byte)).wrapping_mul(PRIME);
        }
    }
    fn field(hash: &mut u64, bytes: Option<&[u8]>) {
        let Some(bytes) = bytes else {
            mix(hash, &[0]);
            return;
        };
        mix(hash, &[1]);
        mix(hash, &(bytes.len() as u64).to_be_bytes());
        if bytes.len() <= 2 * FINGERPRINT_SPAN {
            mix(hash, bytes);
        } else {
            mix(hash, &bytes[..FINGERPRINT_SPAN]);
            mix(hash, &bytes[bytes.len() - FINGERPRINT_SPAN..]);
        }
    }
    let mut hash = OFFSET;
    field(&mut hash, key);
    field(&mut hash, value);
    for (name, value) in headers {
        field(&mut hash, Some(name.as_bytes()));
        field(&mut hash, Some(value));
    }
    (hash ^ (hash >> 32)) as u32
}

struct State {
    positions: Vec<CursorPosition>,
    /// Changed since the last write.
    dirty: bool,
    last_write: Instant,
}

pub struct RouteCursor {
    store: Arc<dyn CursorStore>,
    route_id: String,
    epoch: u32,
    /// A higher epoch was seen: this driver's picture is out of date and is
    /// never written again.
    superseded: AtomicBool,
    /// The picture of the higher epoch that was seen: `tail_epoch` shows each
    /// record once, and the session's housekeeping and the pump both ask.
    newer: Mutex<Option<CursorRecord>>,
    /// The last manual move of the position (the record this cursor was
    /// opened from has it): every picture written carries it on, so a
    /// reader of the newest record of the epoch still finds who moved it.
    reset: Option<CursorReset>,
    state: Mutex<State>,
}

impl RouteCursor {
    pub fn new(
        store: Arc<dyn CursorStore>,
        route_id: &str,
        epoch: u32,
        positions: Vec<CursorPosition>,
    ) -> Self {
        Self {
            store,
            route_id: route_id.to_string(),
            epoch,
            superseded: AtomicBool::new(false),
            newer: Mutex::new(None),
            reset: None,
            state: Mutex::new(State {
                positions,
                dirty: false,
                last_write: Instant::now(),
            }),
        }
    }

    /// Carries the last manual move of the position on in every record.
    pub fn with_reset(mut self, reset: Option<CursorReset>) -> Self {
        self.reset = reset;
        self
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn reset(&self) -> Option<CursorReset> {
        self.reset.clone()
    }

    /// The positions as they are now, in the order of the partitions of the
    /// route.
    pub fn positions(&self) -> Vec<CursorPosition> {
        self.state.lock().positions.clone()
    }

    /// Adds the position of a partition that came into being, and returns its
    /// index.
    pub fn push(&self, position: CursorPosition) -> usize {
        let mut state = self.state.lock();
        state.positions.push(position);
        state.dirty = true;
        state.positions.len() - 1
    }

    /// Moves partition `index` forward to `next_offset` (never back).
    /// `behind` is the timestamp and the fingerprint of the record behind it,
    /// when there is one.
    pub fn advance(&self, index: usize, next_offset: i64, behind: Option<(i64, u32)>) {
        let mut state = self.state.lock();
        let Some(position) = state.positions.get_mut(index) else {
            return;
        };
        if next_offset <= position.next_offset {
            return;
        }
        position.next_offset = next_offset;
        if let Some((ts, identity)) = behind {
            position.last_ts_ms = ts;
            position.identity = Some(identity);
        }
        state.dirty = true;
    }

    /// Notes the leader epoch the metadata gives for partition `index`.
    /// `false` when it is below the one saved: epochs only grow, so a topic
    /// that starts again at a lower one is another topic. An epoch that grew
    /// is kept (and written with the next change).
    pub fn observe_leader_epoch(&self, index: usize, current: Option<i32>) -> bool {
        let Some(current) = current else {
            return true;
        };
        let mut state = self.state.lock();
        let Some(position) = state.positions.get_mut(index) else {
            return true;
        };
        match position.leader_epoch {
            Some(saved) if current < saved => return false,
            Some(saved) if current == saved => return true,
            _ => position.leader_epoch = Some(current),
        }
        state.dirty = true;
        true
    }

    fn image(&self) -> CursorRecord {
        let mut image = CursorRecord::new(
            &self.route_id,
            self.epoch,
            self.state.lock().positions.clone(),
            now_ms() as i64,
        );
        image.reset = self.reset.clone();
        image
    }

    /// Writes the whole picture of the route now. Once a higher epoch is
    /// known nothing is written (and nothing is owed): the picture of an old
    /// epoch must not come after the administrator's.
    pub async fn save(&self) -> Result<(), CursorStoreError> {
        if self.superseded.load(Ordering::SeqCst) {
            return Ok(());
        }
        let image = self.image();
        self.store.save(&image).await?;
        let mut state = self.state.lock();
        // Positions that moved while the write was under way go out with the
        // next one.
        state.dirty = state.positions != image.positions;
        state.last_write = Instant::now();
        Ok(())
    }

    /// Writes when the positions changed, or when the last write is older
    /// than `refresh`.
    pub async fn save_if_due(&self, refresh: Duration) -> Result<(), CursorStoreError> {
        let due = {
            let state = self.state.lock();
            state.dirty || state.last_write.elapsed() >= refresh
        };
        if due {
            self.save().await?;
        }
        Ok(())
    }

    /// Writes only when something changed (the end of a route's session).
    pub async fn save_if_changed(&self) -> Result<(), CursorStoreError> {
        let changed = self.state.lock().dirty;
        if changed {
            self.save().await?;
        }
        Ok(())
    }

    /// The picture a writer other than this driver made of the route, when it
    /// is of a higher epoch (an administrator moved the read position). From
    /// then on this cursor writes nothing.
    pub async fn newer_epoch(&self) -> Result<Option<CursorRecord>, CursorStoreError> {
        if let Some(seen) = self.newer.lock().clone() {
            return Ok(Some(seen));
        }
        let newer = self
            .store
            .tail_epoch(&self.route_id)
            .await?
            .filter(|record| record.epoch > self.epoch);
        if let Some(record) = &newer {
            self.superseded.store(true, Ordering::SeqCst);
            *self.newer.lock() = Some(record.clone());
        }
        Ok(newer)
    }
}
