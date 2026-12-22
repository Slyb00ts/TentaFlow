// =============================================================================
// File: tentanas/scheduler.rs - the node's recurring work (plan-02 §5.2, tab
//       "Zadania"): scrubs, automatic snapshots with GFS retention, SMART
//       self-tests and the automatic Elastic cache mover. One loop per node, one tick a minute, every decision made
//       in the node's LOCAL time - "daily at 02:00" means 02:00 where the
//       disks are, not 02:00 UTC.
//
//       The loop also closes four-eyes requests (§5.10) whose TTL passed, so
//       an operation nobody decided on expires on the clock rather than on
//       somebody opening a tab.
//
//       The loop owns no state: `next_run_at` lives in tentanas.db, so a
//       restart resumes exactly where it stopped and a schedule the admin
//       disables simply stops matching. Work is handed to `jobs::spawn`, so
//       every run has a log, a progress percentage and a cancel button like
//       any other job.
// =============================================================================

use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use tentaflow_protocol::tentanas::{NasSchedule, NasSnapshotSchedule};

use tentanas_helper::elastic::ElasticCacheAge;

use super::db as store;
use super::elastic::{
    mover_trigger, ArrayObservation, CacheStuckVerdict, ElasticArrayRow, MoverClock, MoverTrigger,
};
use super::snapshots;
use crate::db::DbPool;

const TICK: Duration = Duration::from_secs(60);

/// Who the Tasks tab shows as the starter of an unattended run.
pub const STARTED_BY: &str = "scheduler";

// ----- the outcome of one slot ------------------------------------------------------

/// What one due slot of a schedule came to - the `last_result` column of
/// every schedule table, stored as JSON.
///
/// WHY a structure and not the sentence it replaces: the column used to hold
/// "started job <uuid>" / "failed to start: <error>" / "pominięto: …", which
/// a screen could only pattern-match, and whose job id it then had to look
/// up by hand to learn what happened - the id riding the wire into the
/// browser to get there. Now the node resolves the job's status itself when
/// it answers the list (`dispatch` `schedules_list`), and the id stays here.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ScheduleOutcome {
    /// A job ran from the slot; its status is the slot's result.
    Started { job_id: String },
    /// The node refused to start one: `insert_job`'s serialisation (a busy
    /// array, a running self-test) or a failed spawn. `detail` is the node's
    /// own sentence; a CODED refusal (`tentanas::refusal`, wave 13) is kept
    /// as its code and parameters in `refusal`, and `detail` is then only its
    /// sentence - never the wire form, which is not text to show.
    StartFailed {
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refusal: Option<StoredRefusal>,
    },
    /// Declined on purpose, with the reason as a code
    /// ('elastic_scrub_errors_unrepaired', 'elastic_parity_fault_unacknowledged',
    /// 'array_not_created'). `detail` is the sentence of a skip stored before
    /// the codes, and '' otherwise.
    Skipped {
        reason: String,
        #[serde(default)]
        detail: String,
    },
}

/// A coded refusal as a schedule outcome stores it: the code and its
/// parameters (no ids, `tentanas::refusal`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredRefusal {
    pub code: String,
    #[serde(default)]
    pub params: Vec<(String, String)>,
}

impl StoredRefusal {
    /// The refusal as the screens read it (`refusal:<code>?k=v <sentence>`).
    pub fn wire(&self, sentence: &str) -> String {
        super::refusal::wire_form(&self.code, self.params.iter().map(|(k, v)| (k.as_str(), v.as_str())), sentence)
    }
}

/// The prefix of the stored (and legacy wire) form of a skipped run. It is
/// Polish because the rows and the older screens that read it are; it is
/// data, and a screen of this build reads the structured fields instead. The
/// wave-15 scan allows exactly this literal.
const SKIPPED_PREFIX: &str = "pominięto";

impl ScheduleOutcome {
    /// The outcome of one spawn attempt. A coded refusal is stored as its
    /// code and parameters, with its sentence as the detail.
    pub fn of_spawn(started: &anyhow::Result<tentaflow_protocol::tentanas::NasJob>) -> Self {
        match started {
            Ok(job) => Self::Started { job_id: job.job_id.clone() },
            Err(e) => match super::refusal::Refusal::find(e) {
                Some(refusal) => Self::StartFailed {
                    detail: refusal.text.clone(),
                    refusal: Some(StoredRefusal {
                        code: refusal.code.to_string(),
                        params: refusal.params.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
                    }),
                },
                None => Self::StartFailed { detail: e.to_string(), refusal: None },
            },
        }
    }

    pub fn skipped(reason: &str) -> Self {
        Self::Skipped { reason: reason.to_string(), detail: String::new() }
    }

    /// The column's value.
    pub fn stored(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// A stored value read back - the JSON this build writes, or the
    /// sentence an older build wrote. `None` for a slot that never ran and
    /// for a form nothing here understands.
    pub fn parse(stored: &str) -> Option<Self> {
        let stored = stored.trim();
        if stored.is_empty() {
            return None;
        }
        if stored.starts_with('{') {
            return serde_json::from_str(stored).ok();
        }
        if let Some(job_id) = stored.strip_prefix("started job ") {
            let job_id = job_id.trim();
            return (!job_id.is_empty() && !job_id.contains(char::is_whitespace))
                .then(|| Self::Started { job_id: job_id.to_string() });
        }
        if let Some(detail) = stored.strip_prefix("failed to start") {
            let detail = detail.trim_start_matches(':').trim();
            return Some(Self::StartFailed { detail: detail.to_string(), refusal: None });
        }
        // `SKIPPED_PREFIX` is a stored token, not a message: rows written
        // before the structured form carry it, and a screen that predates
        // the structured fields still reads it (`legacy_sentence`).
        if let Some(why) = stored.strip_prefix(SKIPPED_PREFIX) {
            let why = why.trim_start_matches(':').trim();
            return Some(match why.strip_prefix("reason:") {
                Some(code) if !code.is_empty() && code.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') => {
                    Self::skipped(code)
                }
                _ => Self::Skipped { reason: String::new(), detail: why.to_string() },
            });
        }
        None
    }

    /// The older sentence form, for a screen that predates the structured
    /// fields (`NasScheduleRow::last_result`).
    pub fn legacy_sentence(&self) -> String {
        match self {
            Self::Started { job_id } => format!("started job {job_id}"),
            Self::StartFailed { detail, .. } => format!("failed to start: {detail}"),
            Self::Skipped { reason, .. } if !reason.is_empty() => format!("{SKIPPED_PREFIX}: reason:{reason}"),
            Self::Skipped { detail, .. } => format!("{SKIPPED_PREFIX}: {detail}"),
        }
    }

    /// The wire word (`NasScheduleRow::last_outcome`).
    pub fn wire_word(&self) -> &'static str {
        match self {
            Self::Started { .. } => "started",
            Self::StartFailed { .. } => "start_failed",
            Self::Skipped { .. } => "skipped",
        }
    }
}

// ----- next run -------------------------------------------------------------------

fn at_local(naive: chrono::NaiveDateTime) -> Option<DateTime<Local>> {
    // A DST spring-forward makes some local wall-clock times not exist; the
    // earliest valid instant is the one a cron-like schedule wants.
    Local.from_local_datetime(&naive).earliest()
}

/// Minutes between two runs of a sub-daily cadence, and the offset inside
/// that period the schedule's `hour`/`minute` select.
fn period_and_offset(schedule: &NasSchedule) -> Option<(i64, i64)> {
    let minute = i64::from(schedule.minute.min(59));
    let hour = i64::from(schedule.hour.min(23));
    match schedule.every.as_str() {
        "15m" => Some((15, minute % 15)),
        "30m" => Some((30, minute % 30)),
        "1h" => Some((60, minute)),
        "6h" => Some((360, (hour % 6) * 60 + minute)),
        _ => None,
    }
}

/// Minutes between two runs of `schedule` - the length of one 'frequent'
/// retention slot. The calendar cadences use their nominal length (a month is
/// 30 days): this answers "how much history do N snapshots cover", which is a
/// budget, not a timestamp. `None` for a cadence the node does not know, the
/// same cadences `next_run_after` refuses to fire.
pub fn cadence_minutes(schedule: &NasSchedule) -> Option<i64> {
    if let Some((period, _)) = period_and_offset(schedule) {
        return Some(period);
    }
    match schedule.every.as_str() {
        "daily" => Some(24 * 60),
        "weekly" => Some(7 * 24 * 60),
        "monthly" => Some(30 * 24 * 60),
        _ => None,
    }
}

/// The first run of `schedule` strictly after `after`, in node local time.
/// `None` for a cadence string the node does not know - an unknown schedule
/// never fires rather than firing at a guessed time.
pub fn next_run_after(schedule: &NasSchedule, after: DateTime<Local>) -> Option<DateTime<Local>> {
    // Whole minutes only: the loop ticks once a minute.
    let after = after.with_second(0)?.with_nanosecond(0)?;
    if let Some((period, offset)) = period_and_offset(schedule) {
        let midnight = at_local(after.date_naive().and_hms_opt(0, 0, 0)?)?;
        let elapsed = (after - midnight).num_minutes();
        // The first slot strictly after `after`.
        let steps = (elapsed - offset).div_euclid(period) + 1;
        return Some(midnight + chrono::Duration::minutes(offset + steps * period));
    }
    let hour = u32::from(schedule.hour.min(23));
    let minute = u32::from(schedule.minute.min(59));
    match schedule.every.as_str() {
        "daily" => (0..3).find_map(|day| {
            let date = after.date_naive() + chrono::Duration::days(day);
            let candidate = at_local(date.and_hms_opt(hour, minute, 0)?)?;
            (candidate > after).then_some(candidate)
        }),
        "weekly" => {
            // 0 = Sunday, matching the protocol.
            let target = u32::from(schedule.weekday.min(6));
            (0..15).find_map(|day| {
                let date = after.date_naive() + chrono::Duration::days(day);
                if date.weekday().num_days_from_sunday() != target {
                    return None;
                }
                let candidate = at_local(date.and_hms_opt(hour, minute, 0)?)?;
                (candidate > after).then_some(candidate)
            })
        }
        "monthly" => {
            // 1..=28 only, so every month has the day.
            let day = u32::from(schedule.day.clamp(1, 28));
            (0..3).find_map(|step| {
                let (year, month) = month_after(after.year(), after.month(), step);
                let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
                let candidate = at_local(date.and_hms_opt(hour, minute, 0)?)?;
                (candidate > after).then_some(candidate)
            })
        }
        _ => None,
    }
}

fn month_after(year: i32, month: u32, steps: u32) -> (i32, u32) {
    let zero_based = month - 1 + steps;
    (year + (zero_based / 12) as i32, zero_based % 12 + 1)
}

/// `next_run_after` as the RFC 3339 UTC string the database and the protocol
/// carry.
pub fn next_run_utc(schedule: &NasSchedule, after: DateTime<Local>) -> Option<String> {
    next_run_after(schedule, after).map(|t| {
        t.with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    })
}

/// A first slot that could not be written is tried again on the next tick
/// (the row stays unarmed); it is only worth a line in the log.
fn arm_logged(result: anyhow::Result<bool>, kind: &str) {
    if let Err(e) = result {
        tracing::warn!("tentanas scheduler: first {kind} slot not recorded: {e}");
    }
}

fn is_due(next_run_at: Option<&str>, now: DateTime<Local>) -> bool {
    let Some(next) = next_run_at else {
        // A schedule with no computed next run has one computed on this tick;
        // it does not fire retroactively.
        return false;
    };
    DateTime::parse_from_rfc3339(next).is_ok_and(|t| t <= now)
}

// ----- snapshot tiers ---------------------------------------------------------------

/// The retention tiers a run at `now` fills. `frequent` is every run; a
/// coarser tier is filled only when this run is the first one on the far side
/// of that tier's boundary, which is what makes "30 daily snapshots" mean 30
/// distinct days rather than 30 runs.
pub fn crossed_tiers(previous: Option<DateTime<Local>>, now: DateTime<Local>) -> Vec<&'static str> {
    let mut tiers = vec!["frequent"];
    let Some(prev) = previous else {
        // The first run of a schedule seeds every tier it keeps.
        tiers.extend(["hourly", "daily", "weekly", "monthly"]);
        return tiers;
    };
    if prev.date_naive() != now.date_naive() || prev.hour() != now.hour() {
        tiers.push("hourly");
    }
    if prev.date_naive() != now.date_naive() {
        tiers.push("daily");
    }
    if prev.iso_week() != now.iso_week() {
        tiers.push("weekly");
    }
    if prev.year() != now.year() || prev.month() != now.month() {
        tiers.push("monthly");
    }
    tiers
}

/// The tiers a run actually takes: the crossed ones the schedule still keeps
/// a copy of. A tier with `keep = 0` is disabled, so it is neither taken nor
/// retained.
pub fn tiers_to_take(schedule: &NasSnapshotSchedule, previous: Option<DateTime<Local>>, now: DateTime<Local>) -> Vec<&'static str> {
    let keep = snapshots::Keep::from_schedule(schedule);
    crossed_tiers(previous, now)
        .into_iter()
        .filter(|t| keep.of(t) > 0)
        .collect()
}

// ----- the loop ----------------------------------------------------------------------

fn stopped() -> &'static std::sync::atomic::AtomicBool {
    static FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    &FLAG
}

/// Stops the loop for good - the uninstall teardown, before it touches the
/// services a schedule would otherwise use half a second later.
pub fn stop() {
    stopped().store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Starts the node's schedule loop once per process. Called next to the disk
/// sampler from the native init hook; a second call is a no-op, and a node
/// without ZFS simply finds nothing due.
pub fn start(main_db: DbPool, db: DbPool) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::warn!("tentanas: no tokio runtime, scheduler not started");
        return;
    };
    handle.spawn(async move {
        loop {
            if stopped().load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            if super::instance_should_run(&main_db, &db) {
                tick(&main_db, &db).await;
            }
            tokio::time::sleep(TICK).await;
        }
    });
}

async fn tick(main_db: &DbPool, db: &DbPool) {
    let now = Local::now();
    // A parked red-path operation must expire on the clock, not on somebody
    // opening the Tasks tab (§5.10) - an operation nobody decided on may never
    // become executable a week later.
    let node_id = crate::sync::runtime::local_node_id().unwrap_or_else(|| "local".to_string());
    for expired in super::approvals::expire_due(main_db, db, &node_id) {
        tracing::info!(
            request_id = %expired.request_id,
            operation = %expired.operation,
            "tentanas: approval expired unexecuted"
        );
    }
    run_due_pool_tasks(db, store::PoolTask::Scrub, now).await;
    run_due_pool_tasks(db, store::PoolTask::Trim, now).await;
    run_due_snapshots(db, now).await;
    run_due_smart_tests(
        db,
        now,
        super::disks::snapshot()
            .0
            .into_iter()
            // `(disk_id, kernel name)`: a line of the one job is named, and
            // only a disk that reports SMART can take a self-test.
            .filter(|d| d.smart_available)
            .map(|d| (d.disk_id, d.name))
            .collect(),
    )
    .await;
    run_elastic_passes(db, now, super::elastic::MoverClock::global(), &HelperCacheObserver { db }).await;
    // The access audit and the outbound forwarding are per-minute work of the
    // same loop: both are cheap when there is nothing to do, and neither may
    // depend on somebody having a tab open (§5.10).
    super::access_log::collect_tick(db).await;
    super::forward::forward_tick(main_db, db).await;
}

/// The Elastic passes of one tick: scheduled SnapRAID runs and the automatic
/// mover.
///
/// NOTHING RUNS WHILE THE STARTUP RESTORES DO (A1 of the second review).
/// After a boot every private array waits for its Restore; a run started
/// before it is refused by the helper - and for the mover that refusal cost
/// the whole retrigger cooldown - while the probe it takes first holds the
/// node lock the Restore needs, which refused the Restore as busy.
async fn run_elastic_passes(
    db: &DbPool,
    now: DateTime<Local>,
    clock: &super::elastic::MoverClock,
    observer: &impl CacheObserver,
) {
    if super::elastic::startup_restores_pending() {
        return;
    }
    // Both Elastic passes read ONE snapshot of the arrays: the second pass
    // would otherwise re-read rows the first pass has just changed, and the
    // work below is the same for both.
    let arrays = match store::elastic_arrays_all(db) {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!("tentanas scheduler: Elastic arrays unreadable: {e}");
            Vec::new()
        }
    };
    run_due_elastic_tasks(db, &arrays, now).await;
    run_automatic_movers(db, &arrays, clock, observer).await;
    // In the background: a cold walk of a large array takes minutes, and it
    // paces itself (`FolderUsageCache::due`), so most ticks start nothing.
    super::elastic::spawn_folder_usage_pass(db, arrays);
}

/// The recurring scrub and the recurring TRIM (§5.10) are the same loop over
/// two tables: one row per pool, one verb each, both started as a job so the
/// Tasks tab shows them like any other run.
async fn run_due_pool_tasks(db: &DbPool, task: store::PoolTask, now: DateTime<Local>) {
    let rows = match store::list_pool_schedules(db, task) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("tentanas scheduler: {} schedules unreadable: {e}", task.kind());
            return;
        }
    };
    for row in rows {
        if !row.enabled {
            continue;
        }
        let next = next_run_utc(&row.schedule, now);
        if !is_due(row.next_run_at.as_deref(), now) {
            if row.next_run_at.is_none() {
                // Arms the row as it is NOW, never writes this copy back: an
                // admin's change since the read wins (`arm_schedule_row`).
                arm_logged(
                    store::arm_pool_schedule(db, task, &row.pool, |s| next_run_utc(s, now)),
                    task.kind(),
                );
            }
            continue;
        }
        let started = match task {
            store::PoolTask::Scrub => super::pools::spawn_scheduled_scrub(db, &row.pool),
            store::PoolTask::Trim => super::pools::spawn_scheduled_trim(db, &row.pool),
        };
        let result = ScheduleOutcome::of_spawn(&started).stored();
        if let Err(e) = store::record_pool_schedule_run(db, task, &row.pool, &result, next.as_deref()) {
            tracing::warn!(
                "tentanas scheduler: {} run not recorded: {e}",
                task.kind()
            );
        }
    }
}

/// The Elastic Array's three cadences (§5.3): the mover, the nightly sync and
/// the scrub. One table, one row shape, one loop - `run_due_pool_tasks` over
/// two tables, with the array in place of the pool.
///
/// A REFUSED SPAWN IS NORMAL AND DOES NOT FAIL THE TICK. `insert_job` refuses
/// a second running operation on one array, so an array busy with a manual
/// sync simply records "failed to start: …" and is tried again next cadence.
/// That refusal IS the serialisation this needs; a second lock here would only
/// be able to disagree with it.
async fn run_due_elastic_tasks(
    db: &DbPool,
    arrays: &[super::elastic::ElasticArrayRow],
    now: DateTime<Local>,
) {
    for task in store::ElasticTask::ALL {
        let rows = match store::list_elastic_schedules(db, task) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(
                    "tentanas scheduler: elastic {} schedules unreadable: {e}",
                    task.kind()
                );
                continue;
            }
        };
        for row in rows {
            if !row.enabled {
                continue;
            }
            // A schedule whose array is gone from this instance fires nothing.
            let Some(array) = arrays
                .iter()
                .find(|a| a.array_id() == Some(row.array_id.as_str()))
            else {
                continue;
            };
            let next = next_run_utc(&row.schedule, now);
            if !is_due(row.next_run_at.as_deref(), now) {
                if row.next_run_at.is_none() {
                    // Arms the row as it is NOW, never writes this copy back:
                    // an admin who disabled the new default scrub since the
                    // read keeps it disabled (`arm_schedule_row`).
                    arm_logged(
                        store::arm_elastic_schedule(db, &row.array_id, task, |s| next_run_utc(s, now)),
                        task.kind(),
                    );
                }
                continue;
            }
            // AN ARRAY THAT WAS NEVER CREATED HAS NOTHING TO RUN ON. The
            // default scrub is written in the transaction that writes the
            // array row (`insert_default_scrub_schedule`), before the create
            // job has done anything. A create that FAILED closes the array
            // `needs_attention`, which the parity admission accepts (it is how
            // a failed parity run is settled) - so the scrub would run over a
            // half-made array; one still running is refused and read as a
            // failed schedule. Neither is a slot of a real array: it is
            // skipped with its reason (`CREATION_UNFINISHED`) and moves on, so
            // a Restore that finishes the array later does not fire a stale
            // slot the minute it succeeds.
            if array.state == "creating" || array.creation_unfinished {
                let reason = ScheduleOutcome::skipped("array_not_created").stored();
                if let Err(e) =
                    store::record_elastic_schedule_run(db, &row.array_id, task, &reason, next.as_deref())
                {
                    tracing::warn!("tentanas scheduler: elastic {} skip of {} not recorded: {e}", task.kind(), array.name);
                }
                continue;
            }
            // AN UNATTENDED SYNC DOES NOT RUN OVER A SCRUB'S REPORTED ERRORS.
            //
            // A Sync is admitted on an array that needs attention - that is
            // what gives a failed or interrupted parity run a way out - but the
            // cadence must not take it while a scrub's errors are still
            // unrepaired. MEASURED on rig11 (snapraid 13.0-1, M3 f1-f4, raw
            // logs in the design repository's
            // reviews/artifacts/elastic-measurements-2026-09-24): a Sync leaves
            // a marked block repairable, and an UNCHANGED file the scrub could
            // not read (EIO) stays in the content file and `fix -f` restores it
            // after the Sync. What the Sync does finalise is the state of every
            // file deleted or changed since the previous Sync, a damaged one
            // included: its earlier version can no longer be restored from
            // parity. Unmeasured cases remain (an unreadable file that also
            // changed; a disk degrading during the Sync). An admin who is told
            // can weigh that; a cadence cannot, so it skips, says why in the
            // schedule row, and raises an alert that repairing clears.
            //
            // Only the Sync. A full Scrub writes no parity and is how the array
            // is re-measured, and the mover has its own gate (an unresolved
            // parity run keeps it off the array entirely).
            let parity_fault = if task == store::ElasticTask::Sync {
                super::elastic::scheduled_sync_blocker(&array.snapraid_history)
            } else {
                None
            };
            // The alert belongs to the SYNC slot alone. Raising or clearing it
            // from the scrub's or the mover's pass over the same array would
            // undo whatever the sync's pass decided, which is how the first
            // version of this guard cleared its own alert and skipped silently.
            if task == store::ElasticTask::Sync {
            let repair_key = super::elastic::repair_alert_key(&array.name);
            let alerted = match parity_fault {
                Some(code) => store::raise_coded_alert(
                    db,
                    &repair_key,
                    "warning",
                    "elastic-array",
                    &array.name,
                    &store::AlertText::new(
                        "elastic_sync_held",
                        // The node's English, the tooltip of the worded
                        // alert (critic wave 6, MINOR 5: it was Polish).
                        "Scheduled Sync held: parity reports errors",
                        "The scrub of this array reported errors nothing has repaired yet. Files deleted or \
                         changed since the previous Sync may be among the damaged ones, and a Sync would record \
                         them as the new state: their earlier versions could no longer be restored from parity. \
                         The node does not run the scheduled Sync; run the repair from parity, then a scrub. A \
                         manual Sync stays available.",
                    )
                    .param("array", &array.name)
                    // Which fault holds it: counted scrub errors, or a fault
                    // the helper records without counts (a broken scrub log,
                    // a failed repair). The screen words each.
                    .param(
                        "cause",
                        if code == "elastic_scrub_errors_unrepaired" { "scrub_errors" } else { "parity_fault" },
                    ),
                )
                .map(|_| ()),
                None => store::resolve_alert(db, &repair_key),
            };
            if let Err(e) = alerted {
                tracing::warn!("tentanas scheduler: repair alert of {} not recorded: {e}", array.name);
            }
            }
            if let Some(code) = parity_fault {
                // The advanced `next_run_at` goes in with the reason, so the
                // slot is skipped once and not re-tried every tick.
                let reason = ScheduleOutcome::skipped(code).stored();
                if let Err(e) =
                    store::record_elastic_schedule_run(db, &row.array_id, task, &reason, next.as_deref())
                {
                    tracing::warn!("tentanas scheduler: elastic sync skip of {} not recorded: {e}", array.name);
                }
                continue;
            }
            let started = match task {
                store::ElasticTask::Mover => {
                    super::elastic::spawn_mover(db, array, STARTED_BY, None)
                }
                // NEVER acknowledged (I3): the acknowledgement of a Sync over
                // a recorded fault is an admin's decision, and a cadence has
                // none to give. Over such a fault the helper refuses the run,
                // which closes `failed` with the array untouched.
                store::ElasticTask::Sync => super::elastic::spawn_snapraid(
                    db,
                    array,
                    STARTED_BY,
                    None,
                    tentanas_helper::elastic::ElasticSnapraidKind::Sync,
                    None,
                ),
                store::ElasticTask::Scrub => super::elastic::spawn_snapraid(
                    db,
                    array,
                    STARTED_BY,
                    None,
                    tentanas_helper::elastic::ElasticSnapraidKind::Scrub,
                    None,
                ),
            };
            // A scheduled mover marks the retrigger clock too. Without it the
            // automatic pass later in this SAME tick finds an unmarked array,
            // measures a cache the run it just started has not drained yet,
            // and asks for a second run `insert_job` can only refuse - a
            // recurring warning, and the 20-minute cooldown burned on a run
            // that did happen.
            if task == store::ElasticTask::Mover && started.is_ok() {
                super::elastic::MoverClock::global().started(&array.name);
            }
            let result = ScheduleOutcome::of_spawn(&started).stored();
            // The advanced `next_run_at` goes in with the result whether the
            // spawn worked or not. Leaving it where it was would make a busy
            // array re-fire every single tick instead of next cadence.
            if let Err(e) =
                store::record_elastic_schedule_run(db, &row.array_id, task, &result, next.as_deref())
            {
                tracing::warn!(
                    "tentanas scheduler: elastic {} run not recorded: {e}",
                    task.kind()
                );
            }
        }
    }
}

/// The two privileged reads the automatic mover acts on. A trait so the pass
/// below can be exercised against a real database with canned measurements:
/// a unit test has no helper to ask.
trait CacheObserver {
    /// The branch free space `mover_trigger` checks for cache pressure.
    async fn cache(&self, array: &ElasticArrayRow) -> anyhow::Result<ArrayObservation>;
    /// What a run would move right now (`ElasticCacheAge`).
    async fn age(&self, array: &ElasticArrayRow) -> anyhow::Result<ElasticCacheAge>;
}

struct HelperCacheObserver<'a> {
    db: &'a DbPool,
}

impl CacheObserver for HelperCacheObserver<'_> {
    async fn cache(&self, array: &ElasticArrayRow) -> anyhow::Result<ArrayObservation> {
        super::elastic::observe_cache(self.db, array).await
    }

    async fn age(&self, array: &ElasticArrayRow) -> anyhow::Result<ElasticCacheAge> {
        super::elastic::observe_cache_age(self.db, array).await
    }
}

/// The automatic mover (§5.3; owner decision 2026-09-17: moving files off the
/// cache is automatic, like any cache, and nobody has to configure it).
///
/// Two triggers start a run, both through `mover_trigger`:
/// * cache pressure - the cache fell below its minimum free space. Measured
///   every tick for an array that is cooled down, exactly as before, and it
///   overrides a restricting schedule;
/// * aged files - the helper's age probe found files a run would move. The
///   probe walks the cache as root, so it runs at most once per cooldown per
///   array, only when pressure did not already fire, and never while an
///   operation of the array runs (the helper would hold its lock). A schedule
///   that is switched on restricts this trigger
///   to its own slots (`run_due_elastic_tasks` fires those).
///
/// Every probe also decides the stuck-cache alert (`cache_stuck_verdict`).
///
/// A REFUSED SPAWN IS NORMAL. `insert_job` refuses a mover on an array that is
/// not active, has an unresolved operation, or already runs one; that refusal
/// is the serialisation, and the clock mark before the spawn keeps it from
/// being re-asked every minute.
async fn run_automatic_movers(
    db: &DbPool,
    arrays: &[ElasticArrayRow],
    clock: &MoverClock,
    observer: &impl CacheObserver,
) {
    for array in arrays {
        // An array whose create has not completed has no union to move into
        // (see `run_due_elastic_tasks`): not probed, not moved.
        if !array.enabled
            || array.state == "creating"
            || array.creation_unfinished
            || array.cache().next().is_none()
            || !clock.cooled_down(&array.name)
        {
            continue;
        }
        let Some(array_id) = array.array_id() else {
            continue;
        };
        match store::elastic_operation_running(db, array_id) {
            Ok(false) => {}
            Ok(true) => continue,
            Err(e) => {
                tracing::warn!("tentanas scheduler: operations of {} unreadable: {e}", array.name);
                continue;
            }
        }
        // The automatic settling stopped after its attempts: an admin is told,
        // once, and the alert goes when a run succeeds.
        let settle_key = super::elastic::settle_alert_key(&array.name);
        let settle_recorded = if array.mover_settles_unresolved && array.mover_failed_runs >= super::elastic::SETTLE_ATTEMPTS {
            store::raise_coded_alert(
                db,
                &settle_key,
                "warning",
                "elastic-array",
                &array.name,
                &store::AlertText::new(
                    "elastic_mover_settle_stopped",
                    "Automatic settling of the mover stopped",
                    format!(
                        "{} mover runs in a row failed, so the node does not start the next ones on its \
                         own. Check the cause in the mover history and start the mover by hand.",
                        array.mover_failed_runs
                    ),
                )
                .param("array", &array.name)
                .param("runs", array.mover_failed_runs),
            )
            .map(|_| ())
        } else {
            store::resolve_alert(db, &settle_key)
        };
        if let Err(e) = settle_recorded {
            tracing::warn!("tentanas scheduler: settle alert of {} not recorded: {e}", array.name);
        }
        // Settling what an earlier run left needs no measurement, and it must
        // not wait for one: the helper refuses nothing a settling run needs.
        //
        // ONCE THE SETTLING HAS STOPPED the cache is measured again. Skipping
        // it for ever would silence the very alerts that say the cache is
        // filling and that a file was left in two versions, for exactly the
        // array whose runs are failing - and the measurement is what the
        // stuck-cache and conflict alerts are made of.
        let settling = array.mover_settles_unresolved
            && array.mover_failed_runs < super::elastic::SETTLE_ATTEMPTS;
        let mut observed = if settling {
            ArrayObservation::default()
        } else {
            match observer.cache(array).await {
                Ok(o) => {
                    if let Err(e) = super::elastic::record_conflict_alert(db, &array.name, &o.conflicts) {
                        tracing::warn!("tentanas scheduler: conflict alert of {} not recorded: {e}", array.name);
                    }
                    o
                }
                Err(e) => {
                    // Unknown free space is not low free space: nothing fires.
                    tracing::warn!("tentanas scheduler: cache of {} not measured: {e}", array.name);
                    continue;
                }
            }
        };
        if mover_trigger(array, &observed, clock) == MoverTrigger::None && clock.probe_due(&array.name) {
            // Marked before the probe: a probe that fails is not retried a
            // minute later either.
            clock.probed(&array.name);
            match observer.age(array).await {
                Ok(age) => observed.cache_age = Some(age),
                Err(e) => tracing::warn!(
                    "tentanas scheduler: files waiting on the cache of {} not measured: {e}",
                    array.name
                ),
            }
        }
        let trigger = mover_trigger(array, &observed, clock);
        let mut run_started = false;
        if trigger != MoverTrigger::None {
            // Marked before the spawn, not after. A refusal here means the
            // array cannot take a run now, and asking again a minute later
            // would re-ask the helper for the same answer.
            clock.started(&array.name);
            let why = match trigger {
                MoverTrigger::CacheLow => "cache low",
                MoverTrigger::Settle => "an earlier run left something unresolved",
                _ => "aged files waiting",
            };
            match super::elastic::spawn_mover(db, array, STARTED_BY, None) {
                Ok(job) => {
                    run_started = true;
                    tracing::info!(
                        "tentanas scheduler: {why} on {}, started mover job {}",
                        array.name,
                        job.job_id
                    );
                }
                Err(e) => tracing::warn!("tentanas scheduler: {why} on {}, mover not started: {e}", array.name),
            }
        }
        if let Some(age) = observed.cache_age.as_ref() {
            let key = super::elastic::protection_alert_key(&array.name);
            let recorded = match super::elastic::cache_stuck_verdict(array, age, run_started) {
                CacheStuckVerdict::Raise(text) => {
                    store::raise_coded_alert(db, &key, "warning", "elastic-array", &array.name, &text).map(|_| ())
                }
                CacheStuckVerdict::Clear => store::resolve_alert(db, &key),
                CacheStuckVerdict::Keep => Ok(()),
            };
            if let Err(e) = recorded {
                tracing::warn!("tentanas scheduler: cache alert of {} not recorded: {e}", array.name);
            }
        }
    }
}

async fn run_due_snapshots(db: &DbPool, now: DateTime<Local>) {
    let schedules = match store::list_snapshot_schedules(db) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("tentanas scheduler: snapshot schedules unreadable: {e}");
            return;
        }
    };
    for schedule in schedules {
        if !schedule.enabled {
            continue;
        }
        let next = next_run_utc(&schedule.schedule, now);
        if !is_due(schedule.next_run_at.as_deref(), now) {
            if schedule.next_run_at.is_none() {
                // Not the upsert: writing this copy back re-enabled a schedule
                // switched off since the read, and re-inserted a deleted one
                // (`arm_schedule_row`).
                arm_logged(
                    store::arm_snapshot_schedule(db, &schedule.schedule_id, |s| next_run_utc(s, now)),
                    "snapshot",
                );
            }
            continue;
        }
        let previous = schedule
            .last_run_at
            .as_deref()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Local));
        let tiers: Vec<String> = tiers_to_take(&schedule, previous, now)
            .into_iter()
            .map(str::to_string)
            .collect();
        let started = super::snapshots::spawn_auto(db, &schedule, tiers, now);
        let result = ScheduleOutcome::of_spawn(&started).stored();
        if let Err(e) = store::record_snapshot_run(db, &schedule.schedule_id, &result, next.as_deref())
        {
            tracing::warn!("tentanas scheduler: snapshot run not recorded: {e}");
        }
    }
}

/// §5.10: the two SMART self-test cadences, long pass then short pass.
///
/// `disks` is one `(disk_id, device path)` pair per disk, INJECTED by the
/// caller. The inventory lives in a process-global snapshot a test cannot
/// seed, and without the injection neither the order of the two passes nor
/// what a pass does when every disk refuses could be tested at all.
///
/// A REFUSED SPAWN IS NORMAL AND DOES NOT FAIL THE TICK, exactly as on the
/// Elastic path: `insert_job` refuses a self-test on a disk that is already
/// running one, because the second test would ABORT the first (ATA, SPC and
/// NVMe all behave this way) and a long test spans many ticks of a daily short
/// schedule. That refusal IS the serialisation this needs - for the scheduled
/// and the manual start alike - and a second lock here would only be able to
/// disagree with it.
/// `disks` is `(disk_id, kernel name)` of every disk that reports SMART.
async fn run_due_smart_tests(db: &DbPool, now: DateTime<Local>, disks: Vec<(String, String)>) {
    let mut smart = match store::smart_schedule(db) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("tentanas scheduler: SMART schedule unreadable: {e}");
            return;
        }
    };
    if !smart.enabled {
        return;
    }
    // What this tick read, so its write-back can tell an admin's save made
    // in between (`store::record_smart_tick`).
    let read = smart.clone();
    let mut changed = false;
    // Long pass FIRST. Starting a short test aborts a long one already on the
    // disk, so when both come due in the same tick the long pass - the one
    // that reads the whole surface - takes the disks, and the short pass is
    // refused on every disk the long pass has just occupied. Reversing these
    // two would make a daily short test cut every long test short.
    for long in [true, false] {
        let schedule = if long { smart.long.clone() } else { smart.short.clone() };
        let stored_next = if long {
            smart.next_long_at.clone()
        } else {
            smart.next_short_at.clone()
        };
        let next = next_run_utc(&schedule, now);
        if !is_due(stored_next.as_deref(), now) {
            if stored_next.is_none() {
                if long {
                    smart.next_long_at = next;
                } else {
                    smart.next_short_at = next;
                }
                changed = true;
            }
            continue;
        }
        let kind = if long {
            tentanas_helper::SelfTestKind::Long
        } else {
            tentanas_helper::SelfTestKind::Short
        };
        // The cadence re-arms FORWARD even when every disk refuses: a pass
        // left due would retry - and log - on every tick for the hours a long
        // test takes, and the next short test is wanted at the next deadline,
        // not the minute the long one ends.
        if long {
            smart.next_long_at = next;
        } else {
            smart.next_short_at = next;
        }
        changed = true;
        // ONE job for the whole pass (owner decision 2026-09-26, wave 9b):
        // n15's "SMART short - wszystkie · 18/18 OK" row, a line per disk. A
        // disk a self-test already runs on is its own refused line
        // (`store::insert_job_full`); a pass where EVERY disk is busy starts
        // no job at all, rather than a job whose every line is refused.
        let free = disks.iter().any(|(disk_id, _)| !store::self_test_busy(db, disk_id).unwrap_or(true));
        let mut started_any = false;
        if free {
            let subject = store::smart_batch_subject(long, None);
            match super::jobs::spawn_smart_batch(db, &subject, STARTED_BY, &disks, move |h| {
                super::jobs::smart_self_test_batch(h, kind, None)
            }) {
                Ok(_) => started_any = true,
                Err(e) => tracing::warn!("tentanas scheduler: SMART job not started: {e}"),
            }
        } else {
            // Logged at info, not warn: on a node whose long test is still
            // running this is the expected answer for every disk.
            tracing::info!("tentanas scheduler: SMART pass found every disk already testing");
        }
        // A pass that started NOTHING did not run, so it does not stamp
        // `last_*_at`. The Tasks tab renders that field as the schedule's
        // `last_run_at` with no result column beside it (§5.10), so a stamp
        // here would tell the operator a test ran on every disk while the
        // long pass held them all and the short pass did nothing.
        if started_any {
            if long {
                smart.last_long_at = Some(store::now());
            } else {
                smart.last_short_at = Some(store::now());
            }
        } else {
            tracing::info!(
                "tentanas scheduler: SMART {} pass started nothing, the schedule records no run",
                if long { "long" } else { "short" }
            );
        }
    }
    if changed {
        if let Err(e) = store::record_smart_tick(db, &read, &smart) {
            tracing::warn!("tentanas scheduler: SMART schedule not saved: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .expect("unambiguous local time")
    }

    fn schedule(every: &str, hour: u8, minute: u8) -> NasSchedule {
        NasSchedule {
            every: every.to_string(),
            hour,
            minute,
            weekday: 0,
            day: 1,
        }
    }

    #[test]
    fn daily_weekly_and_monthly_pick_the_next_calendar_slot() {
        let daily = next_run_after(&schedule("daily", 2, 0), at(2026, 9, 1, 14, 7)).expect("next");
        assert_eq!(daily, at(2026, 9, 2, 2, 0));
        let daily_before =
            next_run_after(&schedule("daily", 23, 30), at(2026, 9, 1, 14, 7)).expect("next");
        assert_eq!(daily_before, at(2026, 9, 1, 23, 30));

        // 2026-09-01 is a Tuesday; weekday 0 is Sunday.
        let mut weekly = schedule("weekly", 2, 0);
        weekly.weekday = 0;
        assert_eq!(
            next_run_after(&weekly, at(2026, 9, 1, 14, 7)).expect("next"),
            at(2026, 9, 6, 2, 0)
        );
        weekly.weekday = 2;
        assert_eq!(
            next_run_after(&weekly, at(2026, 9, 1, 14, 7)).expect("next"),
            at(2026, 9, 8, 2, 0)
        );

        let mut monthly = schedule("monthly", 1, 30);
        monthly.day = 1;
        assert_eq!(
            next_run_after(&monthly, at(2026, 9, 1, 14, 7)).expect("next"),
            at(2026, 10, 1, 1, 30)
        );
        monthly.day = 15;
        assert_eq!(
            next_run_after(&monthly, at(2026, 12, 20, 0, 0)).expect("next"),
            at(2027, 1, 15, 1, 30)
        );
        // A day past 28 is clamped so every month really has it.
        monthly.day = 31;
        assert_eq!(
            next_run_after(&monthly, at(2026, 1, 29, 0, 0)).expect("next"),
            at(2026, 2, 28, 1, 30)
        );
    }

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("memory db");
        store::migrate(&conn).expect("migrate");
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    fn hourly() -> NasSchedule {
        NasSchedule {
            every: "1h".to_string(),
            hour: 0,
            minute: 0,
            weekday: 0,
            day: 1,
        }
    }

    /// Settles an array in this instance so the scheduler can find it: the
    /// create job, its operation closed successfully, and the job finished.
    fn settled_array(p: &DbPool, name: &str) -> tentanas_helper::elastic::ElasticCreateSpec {
        settle(p, crate::tentanas::elastic::tests::create_spec(name))
    }

    fn settle(
        p: &DbPool,
        spec: tentanas_helper::elastic::ElasticCreateSpec,
    ) -> tentanas_helper::elastic::ElasticCreateSpec {
        let job = tentaflow_protocol::tentanas::NasJob {
            job_id: uuid::Uuid::now_v7().to_string(),
            kind: "elastic_create".to_string(),
            subject: spec.name.clone(),
            status: "running".to_string(),
            started_by: "test".to_string(),
            started_at: store::now(),
            ..Default::default()
        };
        store::insert_job(
            p,
            &job,
            Some(&crate::tentanas::jobs::ElasticJobIntent::Create(spec.clone())),
        )
        .expect("create job");
        store::finish_elastic_operation(
            p,
            &spec.owner,
            &spec.operation_id,
            Ok(&crate::tentanas::elastic::tests::ready_result(&spec)),
        )
        .expect("settle operation");
        store::finish_job(p, &job.job_id, "succeeded", None).expect("finish job");
        spec
    }

    /// A SCHEDULED SYNC DOES NOT RUN over a scrub's reported errors, it says
    /// why in the schedule row, it raises an alert an admin can act on, and the
    /// scheduled SCRUB beside it still runs.
    ///
    /// The admission rule that unblocked the repair (`parity_admission`) admits
    /// a Sync on an array that needs attention - deliberately, because a failed
    /// or interrupted parity run must have a way out. The cadence must not take
    /// that way out by itself. MEASURED on rig11 (snapraid 13.0-1, M3 f1-f4,
    /// design repository reviews/artifacts/elastic-measurements-2026-09-24):
    /// a Sync drops no UNCHANGED file from the content file - unchanged files
    /// stay repairable, marked blocks and unreadable (EIO) files alike. It
    /// does drop the files deleted since the previous Sync, as every Sync
    /// does, and what it costs is the earlier version of every file deleted
    /// or changed since then, a damaged one included; some cases stay
    /// unmeasured.
    /// An admin who is told can weigh that; a cadence cannot.
    #[tokio::test]
    async fn a_scheduled_sync_skips_an_array_whose_scrub_reported_errors() {
        use tentanas_helper::elastic::{ElasticSnapraidKind as Kind, ElasticSnapraidOutcome as Outcome};
        let p = db();
        let spec = settled_array(&p, "media");
        // A full scrub that counted errors: the array needs attention and
        // nothing has repaired it.
        let (job, intent) = snapraid_job(&spec, Kind::Scrub);
        let crate::tentanas::jobs::ElasticJobIntent::Snapraid { operation_id, .. } = &intent else {
            panic!("a scrub intent")
        };
        let scrub_id = operation_id.clone();
        store::insert_job(&p, &job, Some(&intent)).expect("scrub job");
        store::record_snapraid_result(
            &p,
            &spec.owner,
            &scrub_id,
            &crate::tentanas::elastic::tests::snapraid_result(&spec, &scrub_id, Kind::Scrub, Outcome::Failed),
        )
        .expect("result");
        store::finish_job(&p, &job.job_id, "failed", Some("parity errors")).expect("finish");

        for task in [store::ElasticTask::Sync, store::ElasticTask::Scrub] {
            store::set_elastic_schedule(&p, &spec.array_id, task, true, &hourly(), None).expect("arm");
        }
        let arrays = store::elastic_arrays_all(&p).expect("arrays");
        // The array still admits a MANUAL parity run: this test is about who
        // starts it, not about whether it may be started.
        assert!(arrays[0].parity_run_available);
        let now = at(2026, 9, 1, 14, 45);
        run_due_elastic_tasks(&p, &arrays, now).await;
        let due = DateTime::parse_from_rfc3339(
            store::elastic_schedule(&p, &spec.array_id, store::ElasticTask::Sync)
                .expect("read")
                .expect("row")
                .next_run_at
                .as_deref()
                .expect("next"),
        )
        .expect("parse")
        .with_timezone(&Local)
            + chrono::Duration::minutes(1);
        run_due_elastic_tasks(&p, &arrays, due).await;

        // The Sync slot is SKIPPED, with the reason in the row and the cadence
        // re-armed forward so it is not retried every tick.
        let sync_row = store::elastic_schedule(&p, &spec.array_id, store::ElasticTask::Sync)
            .expect("read")
            .expect("row");
        assert_eq!(
            ScheduleOutcome::parse(&sync_row.last_result),
            Some(ScheduleOutcome::skipped("elastic_scrub_errors_unrepaired"))
        );
        let rearmed = DateTime::parse_from_rfc3339(sync_row.next_run_at.as_deref().expect("next"))
            .expect("parse")
            .with_timezone(&Local);
        assert!(rearmed > due, "the skipped slot is re-armed forward");
        assert_eq!(
            store::list_jobs(&p, 100)
                .expect("jobs")
                .into_iter()
                .filter(|job| job.kind == "elastic_sync")
                .count(),
            0,
            "no unattended sync was started"
        );
        // And an admin is told, in a way repairing clears.
        let alert = store::list_alerts(&p, true)
            .expect("alerts")
            .into_iter()
            .find(|alert| alert.subject_id == "media" && alert.code == "elastic_sync_held")
            .expect("the skip raises an alert");
        assert_eq!(alert.severity, "warning");
        assert_eq!(alert.subject_kind, "elastic-array");
        // The node's English, the tooltip: the fault-specific reason and the
        // remedy (critic wave 6, MINOR 5 - it used to be Polish).
        assert!(alert.title.contains("Sync held"), "{}", alert.title);
        assert!(alert.detail.contains("may be among the damaged ones") && alert.detail.contains("repair"), "{}", alert.detail);
        assert_eq!(alert.code, "elastic_sync_held", "worded by the screen, not by this text");
        assert_eq!(alert.params.get("array").map(String::as_str), Some("media"));
        assert_eq!(alert.params.get("cause").map(String::as_str), Some("scrub_errors"));

        // THE SCRUB SLOT STILL RUNS: a full scrub writes no parity, and it is
        // how the array gets re-measured after a repair.
        let scrub_row = store::elastic_schedule(&p, &spec.array_id, store::ElasticTask::Scrub)
            .expect("read")
            .expect("row");
        assert!(scrub_row.last_run_at.is_some(), "the scrub cadence is untouched");
        assert!(!scrub_row.last_result.contains("pominięto"), "{}", scrub_row.last_result);

        // The scheduled scrub above is still running, and one array runs one
        // operation at a time - close it the way a lost helper answer does.
        for job in store::list_jobs(&p, 100)
            .expect("jobs")
            .into_iter()
            .filter(|job| job.status == "running")
        {
            store::finish_job(&p, &job.job_id, "failed", Some("test: helper unavailable"))
                .expect("close");
        }
        // A SUCCEEDED REPAIR clears the fault, and the next slot runs: the skip
        // is a state an admin action leaves, not a dead end.
        let (fix_job, fix_intent) = snapraid_job(&spec, Kind::Fix { disk: "d1".into() });
        let crate::tentanas::jobs::ElasticJobIntent::Snapraid { operation_id, .. } = &fix_intent else {
            panic!("a fix intent")
        };
        let fix_id = operation_id.clone();
        store::insert_job(&p, &fix_job, Some(&fix_intent)).expect("fix job");
        let mut repaired = crate::tentanas::elastic::tests::snapraid_result(
            &spec,
            &fix_id,
            Kind::Fix { disk: "d1".into() },
            Outcome::Succeeded,
        );
        repaired.run.errors_data = Some(7);
        repaired.run.checked_blocks = None;
        repaired.state.last_run = Some(repaired.run.clone());
        store::record_snapraid_result(&p, &spec.owner, &fix_id, &repaired).expect("repair result");
        store::finish_job(&p, &fix_job.job_id, "succeeded", None).expect("finish");
        let healed = store::elastic_arrays_all(&p).expect("arrays");
        run_due_elastic_tasks(&p, &healed, rearmed + chrono::Duration::minutes(1)).await;
        assert_eq!(
            store::list_jobs(&p, 100)
                .expect("jobs")
                .into_iter()
                .filter(|job| job.kind == "elastic_sync")
                .count(),
            1,
            "with the fault repaired the cadence syncs again"
        );
        // AND THE CADENCE NEVER ACKNOWLEDGES A FAULT (I3): the command it
        // stored for the helper carries no `acknowledge_parity_fault`.
        let stored: String = p
            .read()
            .unwrap()
            .query_row(
                "SELECT request_json FROM nas_elastic_operations WHERE kind='sync'",
                [],
                |r| r.get(0),
            )
            .expect("the scheduled sync's intent");
        let command: tentanas_helper::HelperCommand = serde_json::from_str(&stored).expect("command");
        assert!(
            matches!(command, tentanas_helper::HelperCommand::ElasticSync { acknowledge_parity_fault: None, .. }),
            "{stored}"
        );
        assert!(
            store::list_alerts(&p, true)
                .expect("alerts")
                .into_iter()
                .all(|alert| alert.code != "elastic_sync_held"),
            "and the alert is resolved"
        );
    }

    // ----- the automatic mover ------------------------------------------------

    /// One SnapRAID job of `kind`, with its intent.
    fn snapraid_job(
        spec: &tentanas_helper::elastic::ElasticCreateSpec,
        kind: tentanas_helper::elastic::ElasticSnapraidKind,
    ) -> (tentaflow_protocol::tentanas::NasJob, crate::tentanas::jobs::ElasticJobIntent) {
        let job = tentaflow_protocol::tentanas::NasJob {
            job_id: uuid::Uuid::now_v7().to_string(),
            kind: format!("elastic_{}", crate::tentanas::elastic::snapraid_kind(&kind)),
            subject: spec.name.clone(),
            status: "running".to_string(),
            started_at: store::now(),
            ..Default::default()
        };
        let intent = crate::tentanas::jobs::ElasticJobIntent::Snapraid {
            owner: spec.owner.clone(),
            array_id: spec.array_id.clone(),
            operation_id: uuid::Uuid::now_v7().to_string(),
            kind,
            acknowledge_parity_fault: None,
        };
        (job, intent)
    }

    // ----- SMART self-tests ---------------------------------------------------

    // ----- folder usage (n11 "Użycie") ----------------------------------------

}
