// ===== File: metrics/traffic/service.rs - the once-a-minute dump of the traffic counters =====
//
// One loop per process, not per TentaBus instance: the statistics cover flows
// outside any bus too. It wakes on every minute boundary, drains the recorder
// (the only reader that resets counters; the 1 s rate ticker works from deltas
// and relies on that), and writes the minute that just ended to the node's
// statistics file on the blocking pool. After the dump it folds finished hours
// and applies the retention settings.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use tracing::warn;

use crate::db::DbPool;

use super::query::{TrafficQuery, TrafficResult, MINUTE_MS};
use super::recorder::{recorder, set_enabled, CellSample, StatsKey};
use super::settings::TrafficSettings;
use super::store::{now_ms, StatsStore, FILE_NAME};

/// How long shutdown waits for the final dump.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Minutes whose dump failed and are tried again with the next one; older ones
/// are dropped, so a file that cannot be written does not grow memory.
const MAX_PENDING_MINUTES: usize = 5;

static STORE: OnceLock<Arc<StatsStore>> = OnceLock::new();

/// The store of this process, once [`spawn`] has run.
pub fn store() -> Option<&'static Arc<StatsStore>> {
    STORE.get()
}

/// Answers a statistics query from this node (the file plus the minute in
/// memory). The entry point for the local side of the cluster query.
pub fn local_query(query: &TrafficQuery) -> Result<TrafficResult> {
    store()
        .ok_or_else(|| anyhow!("traffic statistics are not running"))?
        .query(query)
}

struct Dumper {
    store: Arc<StatsStore>,
    pool: DbPool,
    pending: Vec<(i64, Vec<(StatsKey, CellSample)>)>,
}

impl Dumper {
    /// One round. `bucket_ms` is the minute the drained counters belong to.
    fn round(&mut self, bucket_ms: i64, now_ms: i64) {
        apply_enabled(&self.pool);
        self.store.set_settings(TrafficSettings::load(&self.pool));
        let drained = recorder().drain();
        if !drained.is_empty() {
            self.pending.push((bucket_ms, drained));
        }
        while self.pending.len() > MAX_PENDING_MINUTES {
            let (minute, _) = self.pending.remove(0);
            warn!(
                minute,
                "traffic statistics: dropping a minute that could not be written"
            );
        }
        while let Some((minute, samples)) = self.pending.first() {
            if let Err(e) = self.store.dump(samples, *minute) {
                warn!(error = %e, "traffic statistics: dump failed, will retry");
                break;
            }
            self.pending.remove(0);
        }
        if let Err(e) = self.store.maintain(now_ms) {
            warn!(error = %e, "traffic statistics: maintenance failed");
        }
    }
}

/// Sets the process-wide recording switch from the `stats.enabled` setting. Read
/// by the dump loop, not by a bus instance, so it holds on every node whether or
/// not it runs TentaBus; a switch changed in the console takes effect by the
/// next minute boundary.
fn apply_enabled(pool: &DbPool) {
    if let Some(on) = TrafficSettings::load_enabled(pool) {
        set_enabled(on);
    }
}

/// Starts the dump loop. It runs until `shutdown` turns `true` (or its sender is
/// dropped), then writes the partial minute still in memory. The caller keeps the
/// handle and awaits it (bounded by [`SHUTDOWN_GRACE`]) before the process ends.
/// The statistics file is `<data dir>/traffic-stats.db`, created by the first
/// dump.
pub fn spawn(
    pool: DbPool,
    node_id: String,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    spawn_at(
        crate::paths::data_dir().join(FILE_NAME),
        pool,
        node_id,
        shutdown,
    )
}

fn spawn_at(
    path: PathBuf,
    pool: DbPool,
    node_id: String,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    // The switch is in force from the start, not from the first minute boundary.
    apply_enabled(&pool);
    let store = Arc::new(StatsStore::new(path, node_id));
    let _ = STORE.set(store.clone());
    let dumper = Arc::new(parking_lot::Mutex::new(Dumper {
        store,
        pool,
        pending: Vec::new(),
    }));
    tokio::spawn(async move {
        loop {
            let now = now_ms();
            // A few ms past the boundary, so the clock never reads the old minute.
            let wait = MINUTE_MS - now.rem_euclid(MINUTE_MS) + 20;
            tokio::select! {
                biased;
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(wait as u64)) => {
                    // The counters drained at a boundary belong to the minute
                    // that just ended.
                    let now = now_ms();
                    let bucket = now.div_euclid(MINUTE_MS) * MINUTE_MS - MINUTE_MS;
                    run_round(&dumper, bucket, now).await;
                }
            }
        }
        // The minute in progress is written under its own start; a restart in
        // the same minute adds to that row.
        let now = now_ms();
        run_round(&dumper, now.div_euclid(MINUTE_MS) * MINUTE_MS, now).await;
    })
}

async fn run_round(dumper: &Arc<parking_lot::Mutex<Dumper>>, bucket: i64, now: i64) {
    let dumper = dumper.clone();
    let round = tokio::task::spawn_blocking(move || dumper.lock().round(bucket, now));
    if let Err(e) = round.await {
        warn!(error = %e, "traffic statistics round panicked");
    }
}
