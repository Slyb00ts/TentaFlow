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
use super::settings::now_ms;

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
    /// `last_ts_ms` is the timestamp of the record behind it, when there is
    /// one.
    pub fn advance(&self, index: usize, next_offset: i64, last_ts_ms: Option<i64>) {
        let mut state = self.state.lock();
        let Some(position) = state.positions.get_mut(index) else {
            return;
        };
        if next_offset <= position.next_offset {
            return;
        }
        position.next_offset = next_offset;
        if let Some(ts) = last_ts_ms {
            position.last_ts_ms = ts;
        }
        state.dirty = true;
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
