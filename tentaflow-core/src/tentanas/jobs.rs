// =============================================================================
// File: tentanas/jobs.rs - long-running work of one node (tab "Zadania").
//       A job is a row in tentanas.db plus a tokio task; the row is the
//       contract (status, progress, log) and survives the task, the task
//       may be cancelled through the registry below. Every job that needs
//       root receives a one-shot token or goes through the node's channel -
//       the password never outlives the task that used it.
// =============================================================================

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde_json::Value;
use tentaflow_protocol::tentanas::{NasHealthReason, NasJob, NasSmartSelfTest};
use tentanas_helper::{HelperCommand, PackageManager, SelfTestKind};
use tokio_util::sync::CancellationToken;

use super::db as store;
use crate::db::DbPool;
use crate::profiling::collectors::elevation::ElevationToken;
use tentanas_helper::elastic::{ElasticCreateSpec, ElasticOwner, ElasticSnapraidKind};
use futures::FutureExt;

pub enum ElasticJobIntent {
    Create(ElasticCreateSpec),
    Restore { owner: ElasticOwner, array_id: String, operation_id: String },
    /// `acknowledge_parity_fault` is carried into the helper's Sync command:
    /// the admin's confirm of a Sync over a recorded Scrub or Repair fault,
    /// naming the operation that recorded THAT fault. Only a manual Sync
    /// request ever sets it; the scheduler never does.
    Snapraid { owner: ElasticOwner, array_id: String, operation_id: String, kind: ElasticSnapraidKind,
        acknowledge_parity_fault: Option<String> },
    /// One mover run. `resume_operation_id` is reserved up front: the helper
    /// records it with the run and refuses a command whose resume repeats its
    /// operation, and it is the UUID the Resume of a Hold an older helper's run
    /// left must carry. Movers no longer hold the union themselves.
    /// `rules` and `coupled_sync` travel WITH the intent because they are
    /// derived from the array row (its mover settings and its folders' cache
    /// policies) and cannot be rebuilt from the persisted `ElasticCreateSpec`
    /// alone, which is all the store has. The row therefore records the exact
    /// command the body will run.
    Mover { owner: ElasticOwner, array_id: String, operation_id: String, resume_operation_id: String,
        rules: tentanas_helper::elastic::MoverRules, coupled_sync: bool },
    /// One more data disk on a live array. `disk` travels WITH the intent
    /// because nothing else records it: the array's persisted spec is still
    /// the array WITHOUT the disk until the operation closes, so the request
    /// row is the only place the slot's identity - including the filesystem
    /// UUID its mkfs is given - is written down before anything is formatted.
    AddDisk {
        owner: ElasticOwner,
        array_id: String,
        operation_id: String,
        disk: tentanas_helper::elastic::ElasticDiskSpec,
    },
    /// DORMANT: disk replacement is withdrawn (round 4). `db::insert_job`
    /// refuses this intent outright, so no `replace_disk` operation can be
    /// opened by any caller; the variant and its command builder stay for the
    /// task that finishes the feature.
    ///
    /// The disk of ONE data slot replaced by a new one, and the array rebuilt
    /// onto it. `branch` names the slot (`d1`, `d2`, …) and `disk` the
    /// replacement: as with an add, nothing else records the new identity -
    /// including the filesystem UUID its mkfs will stamp - until the operation
    /// closes, so the request row is where it is written down first.
    /// `rebuild_operation_id` and `sync_operation_id` reserve the two SnapRAID
    /// runs the flow records; `accept_stale_parity` is the admin's explicit
    /// word that a rebuild from parity which is not current leaves some blocks
    /// unrecoverable.
    ReplaceDisk { owner: ElasticOwner, array_id: String, operation_id: String,
        rebuild_operation_id: String, sync_operation_id: String, branch: String,
        disk: tentanas_helper::elastic::ElasticDiskSpec, accept_stale_parity: bool },
    /// Undoes the unfinished add of `disk`, the pinned add's own identity
    /// (the filesystem UUID included: the undo erases only that filesystem).
    AddDiskAbort { owner: ElasticOwner, array_id: String, operation_id: String,
        disk: tentanas_helper::elastic::ElasticDiskSpec },
    /// Stops serving the array and deletes its rows. Formats nothing.
    Dissolve { owner: ElasticOwner, array_id: String, operation_id: String },
}

pub(crate) struct RunningJob {
    cancel: CancellationToken,
    cancellable: bool,
}

pub(crate) fn running() -> &'static Mutex<HashMap<String, RunningJob>> {
    static REG: OnceLock<Mutex<HashMap<String, RunningJob>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Handle a job body uses to report. Log lines are persisted immediately so
/// a dashboard polling `JobGetRequest` sees them as they happen.
#[derive(Clone)]
pub struct JobHandle {
    db: DbPool,
    pub job_id: String,
    cancel: CancellationToken,
    /// Ids this job knows the name of that the node's tables may not hold
    /// any more (a dissolved array's id, released by a wipe): see `name_id`.
    extra_names: Arc<Mutex<Vec<(String, String)>>>,
    /// Pools this job's lines name before any record knows them (a new
    /// pool in its own create job).
    extra_pools: Arc<Mutex<Vec<String>>>,
}

impl JobHandle {
    /// A handle over an in-memory database, for tests that need to drive a job
    /// BODY rather than the job machinery around it.
    ///
    /// It exists because `config_io::apply` - the import - could not be
    /// reached by any test at all, so the collision report it ends with was
    /// written, reviewed and shipped without once being executed. The row it
    /// needs in `jobs` is inserted here so `log` has somewhere to write.
    #[cfg(test)]
    pub fn for_test(db: &DbPool, job_id: &str) -> Self {
        let _ = store::insert_job(
            db,
            &NasJob {
                job_id: job_id.to_string(),
                kind: "config_import".to_string(),
                subject: "test".to_string(),
                status: "running".to_string(),
                progress_pct: None,
                started_by: "test".to_string(),
                started_at: store::now(),
                finished_at: None,
                error: None,
                log: Vec::new(),
                subject_last_known: false,
                disks: Vec::new(),
            },
            None,
        );
        Self {
            db: db.clone(),
            job_id: job_id.to_string(),
            cancel: CancellationToken::new(),
            extra_names: Arc::default(),
            extra_pools: Arc::default(),
        }
    }

    /// Every line is written with its ids named or hidden
    /// (`log_ids::LogNames`, owner decision 2026-09-26): the log is an
    /// audit trail an admin reads, and an id is the one thing in it nobody
    /// can recognise.
    pub fn log(&self, line: impl AsRef<str>) {
        let text = line.as_ref();
        if text.trim().is_empty() {
            return;
        }
        let names = self.names();
        for l in text.lines() {
            let l = l.trim_end();
            if l.is_empty() {
                continue;
            }
            let l = names.scrub(l);
            if let Err(e) = store::append_job_log(&self.db, &self.job_id, &l) {
                tracing::warn!("tentanas job {}: log write failed: {e}", self.job_id);
            }
        }
    }

    /// `id` reads as `name` in every later line of this job: for an id whose
    /// row is gone before the line is written (the array a wipe released).
    pub fn name_id(&self, id: &str, name: &str) {
        self.extra_names
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((id.to_string(), name.to_string()));
    }

    /// `pool` is a pool's name in every later line of this job, and the
    /// head of its dataset paths: for a pool no record knows yet.
    pub fn name_pool(&self, pool: &str) {
        self.extra_pools.lock().unwrap_or_else(|p| p.into_inner()).push(pool.to_string());
    }

    fn names(&self) -> super::log_ids::LogNames {
        let mut names = super::log_ids::LogNames::load(&self.db);
        for (id, name) in self.extra_names.lock().unwrap_or_else(|p| p.into_inner()).iter() {
            names.insert(id, name);
        }
        for pool in self.extra_pools.lock().unwrap_or_else(|p| p.into_inner()).iter() {
            names.keep_pool(pool);
        }
        names
    }

    pub fn progress(&self, pct: u8) {
        let _ = store::set_job_progress(&self.db, &self.job_id, "running", Some(pct));
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub fn db(&self) -> &DbPool {
        &self.db
    }

    /// The token `spawn` races the body against. A job that must undo
    /// something on cancellation (a scrub has to be told to stop) holds it in
    /// a guard, because the body future is dropped, not resumed.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

/// Runs one catalog command inside a job and logs the exact argv it executed.
/// The argv is what the helper resolved, so the log shows the real command -
/// and never a secret: passwords travel through the elevation token and
/// encryption keys through stdin, neither of which is an argv word.
pub async fn run_step(
    h: &JobHandle,
    command: &HelperCommand,
    explicit: Option<&ElevationToken>,
    timeout: Duration,
) -> Result<super::broker::CommandOutput> {
    if let Ok(plan) = command.plan() {
        h.log(format!("$ {}", plan.display()));
    }
    let (out, channel) = super::broker::run_privileged(h.db(), command, explicit, timeout).await?;
    h.log(format!("channel: {}", channel.as_str()));
    h.log(&out.stdout);
    h.log(helper_log_text(&out.stderr));
    if !out.success() {
        return Err(step_failure(command, &out));
    }
    Ok(out)
}

/// The same, with raw key material on stdin - `zfs create -o encryption=…`,
/// `zpool create -O encryption=…` and `zfs load-key`.
pub async fn run_step_with_key(
    h: &JobHandle,
    command: &HelperCommand,
    key: &[u8],
    explicit: Option<&ElevationToken>,
    timeout: Duration,
) -> Result<super::broker::CommandOutput> {
    if let Ok(plan) = command.plan() {
        h.log(format!("$ {} (payload on stdin)", plan.display()));
    }
    let (out, channel) =
        super::broker::run_privileged_with_key(h.db(), command, key, explicit, timeout).await?;
    h.log(format!("channel: {}", channel.as_str()));
    h.log(&out.stdout);
    h.log(helper_log_text(&out.stderr));
    if !out.success() {
        return Err(step_failure(command, &out));
    }
    Ok(out)
}

/// The helper's refusal on its first stderr line, when it wrote one
/// (helper 0.17.4): `tentanas-helper: <label>: refusal:<code>…`. The wire is
/// the job's whole error, so the screen words its code (`format.js`
/// `errMessage`); anything else - an older helper's sentence, a tool's own
/// stderr - keeps the historic `<tool> exited with <code>: <line>` form.
pub(crate) fn helper_refusal(stderr: &str) -> Option<&str> {
    let line = stderr.trim().lines().next()?.trim();
    let text = line
        .strip_prefix("tentanas-helper: ")
        .and_then(|rest| rest.split_once(": "))
        .map_or(line, |(_, text)| text);
    tentanas_helper::refusal::is_wire(text).then_some(text)
}

/// The line a privileged command that failed outside a job answers with
/// (a toast, a dialog): the helper's refusal wire alone when its first stderr
/// line carries one, so the screen words the code; otherwise that first line
/// as it came, or `fallback` when there is none.
pub fn helper_error_line(stderr: &str, fallback: &str) -> String {
    match helper_refusal(stderr) {
        Some(wire) => wire.to_string(),
        None => stderr.trim().lines().next().unwrap_or(fallback).to_string(),
    }
}

fn step_failure(command: &HelperCommand, out: &super::broker::CommandOutput) -> anyhow::Error {
    if let Some(refusal) = helper_refusal(&out.stderr) {
        return anyhow!("{refusal}");
    }
    anyhow!(
        "{} exited with {}: {}",
        command_label(command),
        out.code,
        out.stderr.trim().lines().next().unwrap_or("no output")
    )
}

/// An error as a job log line reads it: a helper refusal (the wire a failed
/// step returns) as its English sentence, since a log line is not worded.
pub fn log_text(error: &anyhow::Error) -> String {
    let text = error.to_string();
    if tentanas_helper::refusal::is_wire(&text) {
        tentanas_helper::refusal::sentence(&text).to_string()
    } else {
        text
    }
}

/// The helper's stderr as the job log keeps it: a refusal line reads as its
/// English sentence (the code is the job's error line, not a log line).
fn helper_log_text(stderr: &str) -> String {
    stderr
        .lines()
        .map(|line| match helper_refusal(line) {
            Some(wire) => line.replacen(wire, tentanas_helper::refusal::sentence(wire), 1),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn command_label(command: &HelperCommand) -> &'static str {
    match command {
        HelperCommand::ZpoolCreate { .. }
        | HelperCommand::ZpoolDestroy { .. }
        | HelperCommand::ZpoolScrub { .. }
        | HelperCommand::ZpoolExport { .. }
        | HelperCommand::ZpoolImportScan {}
        | HelperCommand::ZpoolImport { .. }
        | HelperCommand::ZpoolAdd { .. }
        | HelperCommand::ZpoolAttach { .. }
        | HelperCommand::ZpoolRemove { .. }
        | HelperCommand::ZpoolReplace { .. }
        | HelperCommand::ZpoolDetach { .. }
        | HelperCommand::ZpoolOffline { .. }
        | HelperCommand::ZpoolOnline { .. }
        | HelperCommand::ZpoolClear { .. }
        | HelperCommand::ZpoolTrim { .. }
        | HelperCommand::ZpoolSet { .. } => "zpool",
        HelperCommand::ZfsCreate { .. }
        | HelperCommand::ZfsDestroy { .. }
        | HelperCommand::ZfsSet { .. }
        | HelperCommand::ZfsInherit { .. }
        | HelperCommand::ZfsSnapshot { .. }
        | HelperCommand::ZfsHold { .. }
        | HelperCommand::ZfsRelease { .. }
        | HelperCommand::ZfsRollback { .. }
        | HelperCommand::ZfsClone { .. }
        | HelperCommand::ZfsMount { .. }
        | HelperCommand::ZfsUnmount { .. }
        | HelperCommand::ZfsLoadKey { .. }
        | HelperCommand::ZfsUnloadKey { .. } => "zfs",
        HelperCommand::SmartctlInfo { .. } | HelperCommand::SmartctlSelfTest { .. } => "smartctl",
        HelperCommand::NvmeSmartLog { .. } => "nvme",
        HelperCommand::Locate { .. } => "ledctl",
        HelperCommand::PackageInstall { .. } => "the package manager",
        HelperCommand::SmbIncludeEnsure {}
        | HelperCommand::SmbIncludeRemove {}
        | HelperCommand::SmbConfigWrite {}
        | HelperCommand::SmbUserSet { .. }
        | HelperCommand::SmbUserDelete { .. }
        | HelperCommand::SmbStatus {} => "samba",
        HelperCommand::SmbAuditRead { .. } => "the access audit",
        HelperCommand::AuditRulesWrite {} | HelperCommand::AuditRulesClear {} => "auditd",
        HelperCommand::BwrapProfileWrite {} | HelperCommand::BwrapProfileLoad {} => "AppArmor",
        HelperCommand::KsmbdConfigWrite {}
        | HelperCommand::KsmbdConfigClear {}
        | HelperCommand::KsmbdUserSet { .. }
        | HelperCommand::KsmbdUserDelete { .. } => "ksmbd",
        HelperCommand::NfsExportsWrite {} => "exportfs",
        HelperCommand::NfsRdmaSet { .. } | HelperCommand::NfsRdmaClear {} => "the NFS transport",
        HelperCommand::ShareChown { .. } => "the share root",
        HelperCommand::FleetMount { .. } | HelperCommand::FleetUmount { .. } => "mount",
        HelperCommand::ArcLimitSet { .. } | HelperCommand::ArcLimitClear {} => "the ARC limit",
        HelperCommand::BlockModulesLoad { .. } => "the kernel target modules",
        HelperCommand::IscsiTargetApply {}
        | HelperCommand::IscsiTargetRemove { .. }
        | HelperCommand::IscsiSessionReset { .. } => {
            "the iSCSI target"
        }
        HelperCommand::NvmetSubsystemApply {} | HelperCommand::NvmetSubsystemRemove { .. } => {
            "the NVMe-oF subsystem"
        }
        HelperCommand::NvmetSessionsRead {} => "the NVMe-oF controller list",
        HelperCommand::ElasticCreate { .. } | HelperCommand::ElasticRestore { .. }
        | HelperCommand::ElasticInspect { .. } | HelperCommand::ElasticCacheAge { .. }
        | HelperCommand::ElasticFolderUsage { .. }
        | HelperCommand::ElasticClaims { .. }
        | HelperCommand::ElasticJournals {} | HelperCommand::ElasticAdopt { .. }
        | HelperCommand::ElasticSync { .. } | HelperCommand::ElasticScrub { .. }
        | HelperCommand::ElasticEnterService { .. } | HelperCommand::ElasticResume { .. }
        | HelperCommand::ElasticMover { .. }
        | HelperCommand::ElasticFix { .. } | HelperCommand::ElasticAddDisk { .. }
        | HelperCommand::ElasticAddDiskAbort { .. }
        | HelperCommand::ElasticReplaceDisk { .. }
        | HelperCommand::ElasticDestroy { .. } => "Elastic Array",
        HelperCommand::DiskWipe { .. } => "wipefs",
    }
}

/// Creates the row and spawns `body`. The returned job is the row as
/// queued; callers answer with it and the UI polls.
///
/// The row's owner follows `store::insert_job`: an Elastic job belongs to
/// its array's organisation, everything else is node-wide. A job that must
/// belong to one organisation from birth uses `spawn_owned`.
pub fn spawn<F, Fut>(db: &DbPool, kind: &str, subject: &str, started_by: &str,
    intent: Option<ElasticJobIntent>, completion: Option<tokio::sync::oneshot::Sender<Result<()>>>,
    body: F) -> Result<NasJob>
where
    F: FnOnce(JobHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    spawn_owned(db, kind, subject, started_by, None, intent, completion, body)
}

/// `spawn` with an explicit OWNER written by the very INSERT that creates the
/// row (`store::insert_job_owned`): a non-Elastic job that will name one
/// organisation's array - a disk wipe releasing that array's journal logs it
/// by name - is never node-wide, not even between two writes. A variant
/// rather than a new parameter on `spawn` because every other caller (the
/// scheduler, the pools, the snapshots, the Elastic paths) has no owner to
/// give, and none of them should have to spell `None`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_owned<F, Fut>(db: &DbPool, kind: &str, subject: &str, started_by: &str,
    owner: Option<&str>,
    intent: Option<ElasticJobIntent>, completion: Option<tokio::sync::oneshot::Sender<Result<()>>>,
    body: F) -> Result<NasJob>
where
    F: FnOnce(JobHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    spawn_inner(db, kind, subject, started_by, owner, intent, completion, &[], body)
}

/// One SMART self-test job over several disks (`store::SMART_BATCH_KIND`).
/// `disks` is `(disk_id, kernel name)` in run order; the lines are written by
/// the same transaction as the job row (`store::insert_job_full`), which is
/// where a disk that is already testing is marked refused.
pub fn spawn_smart_batch<F, Fut>(db: &DbPool, subject: &str, started_by: &str,
    disks: &[(String, String)], body: F) -> Result<NasJob>
where
    F: FnOnce(JobHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    spawn_inner(db, store::SMART_BATCH_KIND, subject, started_by, None, None, None, disks, body)
}

/// One job of the sharing stop or resume (`sharing::STOP_KIND` /
/// `RESUME_KIND`, wave 10): its step lines are written by the same
/// transaction as the row, all pending, and the body moves them on.
/// `owner` is the organisation that asked for the stop (its names the lines
/// may say), `None` for a node-wide job.
pub fn spawn_steps<F, Fut>(db: &DbPool, kind: &str, subject: &str, started_by: &str, owner: Option<&str>, body: F) -> Result<NasJob>
where
    F: FnOnce(JobHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    anyhow::ensure!(super::sharing::is_step_kind(kind), "not a step job: {kind}");
    let lines = super::sharing::step_lines(kind);
    spawn_inner(db, kind, subject, started_by, owner, None, None, &lines, body)
}

#[allow(clippy::too_many_arguments)]
fn spawn_inner<F, Fut>(db: &DbPool, kind: &str, subject: &str, started_by: &str,
    owner: Option<&str>,
    intent: Option<ElasticJobIntent>, completion: Option<tokio::sync::oneshot::Sender<Result<()>>>,
    disks: &[(String, String)],
    body: F) -> Result<NasJob>
where
    F: FnOnce(JobHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let job = NasJob {
        job_id: uuid::Uuid::now_v7().to_string(),
        kind: kind.to_string(),
        subject: subject.to_string(),
        status: "running".to_string(),
        progress_pct: None,
        started_by: started_by.to_string(),
        started_at: store::now(),
        finished_at: None,
        error: None,
        log: Vec::new(),
        subject_last_known: false,
        disks: Vec::new(),
    };
    // `intent.is_none()` alone made the one IRREVERSIBLE job of this family the
    // only cancellable one: a disk wipe carries no elastic intent, so it got a
    // Cancel button. Cancelling drops the future, never the helper process -
    // which by then has released the array journal and is inside
    // `wipefs --all`. The row would be written `cancelled` with no error while
    // the disk was being erased, which is the worst possible thing for a job
    // log to say. A job is cancellable only if cancelling it can still stop
    // the work.
    let cancellable = intent.is_none() && kind != "disk_wipe";
    // These close their own operation row - maintenance and the mover inside
    // `finish_job`, from the result the body recorded; the add inside its own
    // body, because the member row and the operation have to land together.
    // The blanket `fail_elastic_job` below would put the ARRAY into
    // needs_attention for a run that merely reported a failure it already
    // persisted, so they are excluded from it.
    let self_closing = matches!(
        intent,
        Some(
            ElasticJobIntent::Snapraid { .. }
                | ElasticJobIntent::Mover { .. }
                | ElasticJobIntent::AddDisk { .. }
                | ElasticJobIntent::AddDiskAbort { .. }
                | ElasticJobIntent::ReplaceDisk { .. }
        )
    );
    let mut registry = running().lock().unwrap_or_else(|p| p.into_inner());
    store::insert_job_full(db, &job, intent.as_ref(), owner, disks)?;
    let cancel = CancellationToken::new();
    registry.insert(job.job_id.clone(), RunningJob { cancel: cancel.clone(), cancellable });
    drop(registry);
    let handle = JobHandle {
        db: db.clone(),
        job_id: job.job_id.clone(),
        cancel: cancel.clone(),
        extra_names: Arc::default(),
        extra_pools: Arc::default(),
    };
    let error_names = handle.clone();
    let db = db.clone();
    let job_id = job.job_id.clone();
    tokio::spawn(async move {
        let mut outcome = std::panic::AssertUnwindSafe(async {
          if cancellable {
            tokio::select! {
                r = body(handle) => r,
                _ = cancel.cancelled() => Err(anyhow!("cancelled")),
            }
        } else {
            body(handle).await
          }
        }).catch_unwind().await.unwrap_or_else(|_| Err(anyhow!("The job executor was aborted; the I/O state is not confirmed")));
        if !cancellable && !self_closing {
            if let Err(error) = &outcome {
                if let Err(persist) = store::fail_elastic_job(&db,&job_id,&error.to_string()) {
                    tracing::error!("tentanas job {job_id}: needs_attention was not persisted: {persist}");
                    outcome = Err(anyhow!("{error}; needs_attention was not persisted: {persist}"));
                }
            }
        }
        // The error is the log's last word and follows its rule: no ids.
        let (status, error) = match &outcome {
            Ok(()) => ("succeeded", None),
            Err(e) if e.to_string() == "cancelled" => ("cancelled", None),
            Err(e) => ("failed", Some(error_names.names().scrub(&e.to_string()))),
        };
        if let Err(e) = store::finish_job(&db, &job_id, status, error.as_deref()) {
            tracing::warn!("tentanas job {job_id}: finish write failed: {e}");
            outcome = Err(anyhow!("The job's end was not persisted: {e}"));
        }
        running()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&job_id);
        if let Some(completion) = completion {
            let _ = completion.send(outcome);
        }
    });
    Ok(job)
}

/// The job kinds an admin may cancel: those where cancelling really stops the
/// work. Every other kind runs its command through the root helper (TRIM,
/// pool create/replace, dataset destroy, share/target apply, imports…) or
/// keeps going on the drive itself (a SMART self-test): dropping the job's
/// future would only stop TRACKING it and still write "cancelled". The same
/// allowlist as the screen's `jobCanCancel` (www/js/modules/tentanas/
/// format.js), enforced here so a request that skips the screen cannot make
/// a job read "cancelled" while its work runs on.
/// - `pool_scrub`: a guard issues `zpool scrub -s` on drop
///   (`pools::StopScrubOnCancel`), so the scrub really stops.
///
/// `snapshot_destroy` stays out by the owner's decision (wave 5): its loop
/// could stop between snapshots, but a cancelled job would then read
/// "cancelled" with some snapshots already destroyed.
///
/// `cancel_all` (the uninstall teardown) is not limited by this: there the
/// point is to stop issuing new commands, not to tell an admin a job stopped.
pub const USER_CANCELLABLE_KINDS: &[&str] = &["pool_scrub"];

/// Whether an admin's cancel request may stop a job of this kind.
pub fn user_cancellable(kind: &str) -> bool {
    USER_CANCELLABLE_KINDS.contains(&kind)
}

/// Cancels every job running on this node and returns how many there were.
/// The uninstall teardown does this first: a scrub or an import still issuing
/// commands while the channel is being taken down would leave work half-done.
pub fn cancel_all() -> usize {
    let registry = running().lock().unwrap_or_else(|p| p.into_inner());
    let mut count = 0;
    for job in registry.values().filter(|j| j.cancellable) {
        job.cancel.cancel();
        count += 1;
    }
    count
}

/// Cancels a running job; false when it is not running on this node (already
/// finished, or a job of another process lifetime).
pub fn cancel(job_id: &str) -> bool {
    match running()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(job_id)
    {
        Some(job) if job.cancellable => {
            job.cancel.cancel();
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        store::migrate(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    async fn finished(db: &DbPool, id: &str) -> NasJob {
        tokio::time::timeout(Duration::from_secs(2),async {
            loop {
                let job=store::job(db,id).unwrap().unwrap();
                if job.finished_at.is_some() { return job; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap()
    }

    #[tokio::test]
    async fn panic_in_elastic_body_keeps_reservations_and_marks_attention() {
        let db=database();
        let spec=super::super::elastic::tests::create_spec("panic");
        fn crash() -> Result<()> { panic!("kontrolowana awaria wykonawcy") }
        let job=spawn(&db,"elastic_create",&spec.name,"test",Some(ElasticJobIntent::Create(spec.clone())),None,|_| async { crash() }).unwrap();
        assert_eq!(finished(&db,&job.job_id).await.status,"failed");
        let row=store::elastic_array(&db,&spec.owner,&spec.name).unwrap().unwrap();
        assert_eq!(row.state,"needs_attention");
        assert_eq!(row.persisted_spec().unwrap(),&spec);
    }

    // ----- SMART self-test polling -------------------------------------------

    /// The poll loop MUST terminate. The stall bound alone does not make it:
    /// a disk left holding a stale "in progress" entry (an interrupted test, a
    /// power loss) answers `Running` to every poll, which pushed the stall
    /// bound back every time, and the job then polled a dead test forever.
    #[test]
    fn the_poll_loop_terminates_even_when_every_poll_reports_progress() {
        let window = Duration::from_secs(3600);
        // `since_sign` is zero on every call: this is exactly the stale
        // in-progress entry, resetting the rolling bound at every poll.
        let forever = Duration::ZERO;
        assert_eq!(self_test_timeout(window, Duration::from_secs(3600), forever), None);
        assert_eq!(self_test_timeout(window, Duration::from_secs(7199), forever), None);
        // One window short of the cap is still inside it; the cap itself is not.
        let (timeout, bound) = self_test_timeout(window, Duration::from_secs(7200), forever)
            .expect("a run that keeps reporting progress must still be capped");
        assert_eq!(timeout, SelfTestTimeout::Cap);
        assert_eq!(bound, Duration::from_secs(7200), "the cap is twice the window");
    }

    // ----- what counts as "the log moved" ------------------------------------

    // ----- one test per clause of `self_test_log_advanced` -------------------
    //
    // A mutation run showed every clause of the previous version could be
    // deleted with the whole suite still green: the clauses were mutually
    // redundant, so the helper that decides "is this result ours?" was in
    // practice unpinned. Each test below is the sole killer of exactly one
    // clause - deleting that clause alone must turn that test red.
}

// ----- job bodies ----------------------------------------------------------------

/// Mode A provisioning: stage the sudoers line, run the plan's commands with
/// the one-shot password, verify the chain end-to-end, record the mode.
pub async fn provision_helper(
    h: JobHandle,
    token: Arc<ElevationToken>,
    staging_dir: std::path::PathBuf,
    admin: String,
) -> Result<()> {
    let plan = super::elevation::plan(&staging_dir).await;
    if !plan.helper_source_present {
        return Err(anyhow!(
            "helper binary not found at {} - the core package must ship tentanas-helper next to the core binary",
            plan.helper_source
        ));
    }
    std::fs::create_dir_all(&staging_dir)?;
    let staged = staging_dir.join("tentanas-sudoers.staged");
    std::fs::write(&staged, super::elevation::sudoers_line(&plan.core_user))?;
    h.log(format!("staged sudoers line for {}", plan.core_user));
    let total = plan.commands.len();
    for (i, argv) in plan.commands.iter().enumerate() {
        if h.cancelled() {
            return Err(anyhow!("cancelled"));
        }
        h.log(format!("$ {}", argv.join(" ")));
        match super::elevation::run_plan_step(&token, argv).await {
            Ok(out) => h.log(out),
            Err(e) => {
                // A sudoers file that visudo rejects must not stay in place.
                if argv.first().map(String::as_str) == Some("visudo") {
                    let _ = super::elevation::run_plan_step(
                        &token,
                        &["rm".into(), "-f".into(), plan.sudoers_path.clone()],
                    )
                    .await;
                    h.log("removed the rejected sudoers file");
                }
                let _ = std::fs::remove_file(&staged);
                return Err(e);
            }
        }
        h.progress(((i + 1) * 80 / total) as u8);
    }
    let _ = std::fs::remove_file(&staged);
    drop(token);
    // The binary on disk has just changed, so the cached version probe is
    // stale: drop it before the verification reads it again, and so that the
    // next Elastic operation is admitted without waiting out the TTL.
    super::broker::forget_helper_version();
    let status = super::elevation::helper_status().await;
    h.log(format!("helper state after provisioning: {}", status.state));
    if status.state != "ok" {
        return Err(anyhow!("helper verification failed: {}", status.state));
    }
    super::elevation::set_mode(h.db(), super::elevation::Mode::Helper)?;
    // Only now: a provisioning that did not verify has nobody to attribute.
    super::elevation::record_provisioning(h.db(), &admin)?;
    if admin.is_empty() {
        h.log("provisioned");
    } else {
        h.log(format!("provisioned by {admin}"));
    }
    super::disks::request_smart_refresh();
    h.progress(100);
    Ok(())
}

pub async fn remove_helper(h: JobHandle, token: Arc<ElevationToken>) -> Result<()> {
    for argv in super::elevation::removal_commands() {
        h.log(format!("$ {}", argv.join(" ")));
        h.log(super::elevation::run_plan_step(&token, &argv).await?);
    }
    drop(token);
    // The binary is gone: the cached probe would otherwise still vouch for it
    // for up to its TTL.
    super::broker::forget_helper_version();
    if super::elevation::mode(h.db()) == super::elevation::Mode::Helper {
        super::elevation::set_mode(h.db(), super::elevation::Mode::Unset)?;
    }
    super::elevation::clear_provisioning(h.db())?;
    Ok(())
}

/// Installs one feature's packages, then re-probes the environment so the
/// feature table reflects the result without a manual refresh.
pub async fn install_packages(
    h: JobHandle,
    manager: PackageManager,
    packages: Vec<String>,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<()> {
    h.log(format!(
        "installing via {}: {}",
        manager.as_str(),
        packages.join(" ")
    ));
    let command = HelperCommand::PackageInstall { manager, packages };
    let (out, channel) = super::broker::run_privileged(
        h.db(),
        &command,
        explicit.as_deref(),
        Duration::from_secs(30 * 60),
    )
    .await?;
    drop(explicit);
    h.log(format!("channel: {}", channel.as_str()));
    h.log(&out.stdout);
    h.log(&out.stderr);
    if !out.success() {
        return Err(anyhow!("package manager exited with {}", out.code));
    }
    h.progress(90);
    super::environment::refresh(h.db()).await?;
    super::disks::request_smart_refresh();
    Ok(())
}

/// What one poll of the SMART document says about a self-test this job started.
#[derive(Debug, PartialEq)]
enum SelfTestPoll {
    /// The disk itself says the run is going. `Some` is its own progress
    /// percentage, which only ATA reports.
    Running(Option<u8>),
    /// Nothing in the document belongs to this run yet: the self-test log still
    /// looks exactly as it did before the test was started.
    Stalled,
    /// The newest log entry is this run's result. `None` when the disk keeps no
    /// readable log and the run can only be reported as finished without one.
    Finished(Option<NasSmartSelfTest>),
}

/// Whether the self-test log has taken on an entry since `before`.
///
/// A SCSI log carries nothing that identifies a run - no serial, no start time,
/// just numbered keys, newest first - so the only honest way to tell this job's
/// result from one an earlier test left behind is that the log MOVED.
///
/// Three independent reasons to say it did not, each of which stands alone:
fn self_test_log_advanced(now: &[NasSmartSelfTest], before: &[NasSmartSelfTest]) -> bool {
    // 1. No baseline: the pre-start read failed, so there is nothing to compare
    //    against and NOTHING can be attributed to this run. Reading the newest
    //    entry anyway (the old fallback) let a failure left by a previous test
    //    fail a fresh run on its first poll - and, just as bad, let a stale
    //    pass report a green job for a test that had barely started. Both
    //    directions are refused; the run stalls to the window instead, and the
    //    disk's real verdict still reaches the detail view through the periodic
    //    `refresh_smart`.
    if before.is_empty() {
        return false;
    }
    // 2. The log reads SHORTER than the baseline. Log entries do not disappear,
    //    so this is a truncated or partial read, not movement.
    if now.len() < before.len() {
        return false;
    }
    // 3. The log is byte-for-byte what it was. An append pushes everything one
    //    place down, so a real new entry always changes this comparison - the
    //    log either grew or, when it is full at 20, dropped its oldest entry.
    //    Comparing only the top two entries (the old check) called a log whose
    //    two newest entries were ALREADY identical "moved" on every poll, which
    //    finished a 24-hour test on its first poll all over again.
    //
    //    A FULL log of 20 identical entries is the one case with no observable
    //    difference at all: it reads as "not advanced", so the run stalls to
    //    the window and errors rather than inventing a result never shown.
    now != before
}

/// How long the poll loop waits while the disk shows no sign of the run at all.
/// The disk's own advertised duration is the only honest basis, doubled because
/// a self-test runs at background priority, and floored so a disk that
/// advertises nothing still gets a sane window.
///
/// This is the STALL bound only, and it is rolling: a `Running` poll pushes it
/// back. It used to be described as an absolute deadline measured from the
/// start, which was true only for a disk that reports no progress whatsoever
/// (a SAS disk that never writes an in-progress entry). For every disk that
/// does report progress the claim was false, and a stale in-progress entry
/// therefore reset it on every poll and the loop never terminated at all. The
/// absolute bound now lives in `self_test_timeout`, which is what actually
/// guarantees termination; the doubling still matters here because it has to
/// cover a whole run in one go for a disk that stays silent throughout.
///
/// FAILED PRE-READ - when the SMART read before the start fails, this is
/// handed a `Value::Null` and there is no advertised duration in it, so the
/// result is the FLOOR (6 h for a long test), not the disk's real duration.
/// The comment here used to imply the disk's own figure still applied. It does
/// not: the duration is read from the very document that failed to load.
/// `rederived_self_test_window` recovers it from a later successful poll where
/// doing so can still help.
///
/// LIMITATION - NVMe advertises NO self-test duration in smartctl's JSON at
/// all, so an NVMe test falls to the floor. This is not a matter of reading a
/// different key: smartctl parses the NVMe Identify Controller EDSTT field
/// (Extended Device Self-test Time, minutes) into `nvme_id_ctrl::edstt` in
/// `nvmecmds.h` and then never prints it - `edstt` appears nowhere in
/// `nvmeprint.cpp`, in no version through current master, and the string
/// `edstt` is absent from the smartctl 7.5 (r5714) binary's own string table,
/// which is the complete inventory of keys it can emit. The only
/// `*_extended_self_test_seconds` key smartctl has is the SCSI one, read
/// above. So no key is guessed at here. What made the floor harmful - an NVMe
/// test being errored as STALLED while it ran - is fixed instead by reading
/// the progress NVMe does report (`summarize_smart`, the self-test log header),
/// which keeps the stall bound pushed back for as long as the test really runs.
fn self_test_window(doc: &Value, kind: SelfTestKind) -> Duration {
    let advertised = match kind {
        SelfTestKind::Long => doc
            .get("scsi_extended_self_test_seconds")
            .and_then(Value::as_u64)
            .or_else(|| {
                doc.pointer("/ata_smart_data/self_test/polling_minutes/extended")
                    .and_then(Value::as_u64)
                    .map(|m| m * 60)
            }),
        SelfTestKind::Short => doc
            .pointer("/ata_smart_data/self_test/polling_minutes/short")
            .and_then(Value::as_u64)
            .map(|m| m * 60),
    };
    let floor = match kind {
        SelfTestKind::Short => 15 * 60,
        SelfTestKind::Long => 6 * 60 * 60,
    };
    Duration::from_secs(advertised.unwrap_or(0).saturating_mul(2).max(floor))
}

/// Recovers the window from a POLLED document when the pre-start read did not
/// carry the disk's advertised duration.
///
/// The advertised duration is static device metadata (ATA IDENTIFY, the SCSI
/// mode page), not run state, so a poll is exactly as trustworthy a source for
/// it as the pre-read - and when the pre-read failed it is the ONLY source.
/// Without this, a failed pre-read silently bounded a long test by the 6 h
/// floor while the disk went on testing for 18 h and the job had already
/// errored. Returns `None` when there is nothing to gain; the caller takes the
/// value at most once, so the window can only ever hold one of two values and
/// the hard cap derived from it stays finite.
fn rederived_self_test_window(
    window: Duration,
    doc: &Value,
    kind: SelfTestKind,
    baseline: &[NasSmartSelfTest],
) -> Option<Duration> {
    // Without a baseline only ATA can still report this run's end: its status
    // block is authoritative on its own, while every other transport needs the
    // log to have MOVED against a baseline this run does not have. Stretching
    // the window of a run whose result can never be attributed does not save
    // it - it only makes the same unavoidable error arrive hours later, with
    // the job row sitting on "running" the whole time.
    if baseline.is_empty() && doc.pointer("/ata_smart_data/self_test/status").is_none() {
        return None;
    }
    let fresh = self_test_window(doc, kind);
    // Only ever grows: a poll that happens to carry less than the pre-read did
    // must not shorten a window already in force.
    (fresh > window).then_some(fresh)
}

/// Which of the poll loop's two bounds ran out.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum SelfTestTimeout {
    /// No poll ever showed a sign of this run, for one whole window.
    Stall,
    /// The disk kept claiming the run was going, past the absolute cap.
    Cap,
}

impl SelfTestTimeout {
    /// The two are deliberately different sentences: a stall means the disk
    /// never showed the run at all (a start that silently did nothing, a log
    /// that never moves), while the cap means the disk kept saying it was
    /// working and was no longer believed. An operator chasing one must not be
    /// handed the words for the other.
    fn error(self, bound: Duration) -> anyhow::Error {
        let min = bound.as_secs() / 60;
        match self {
            Self::Stall => anyhow!("the disk recorded no self-test result within {min} min"),
            Self::Cap => anyhow!(
                "the disk still reported the test as running after {min} min, twice the window it was given: its progress reports are no longer believed"
            ),
        }
    }
}

/// The poll loop is bounded TWICE, and both bounds are needed.
///
/// `since_sign` is the time since the last poll that showed any sign of the
/// run, and the rolling stall bound is what catches a start that did nothing.
/// It cannot be the only bound, because a disk with a stale "in progress"
/// entry - an interrupted test, a power loss - reports `Running` on every
/// single poll, resets it every time, and the loop then never terminates at
/// all. So `elapsed` since the start is bounded absolutely, independent of any
/// reset.
///
/// The cap is twice the window, i.e. four times the duration the disk itself
/// advertised. The window is already a doubling, sized to cover one whole run
/// at background priority; a run that has been going for two of them is not
/// merely slow. Doubling is also the smallest multiple that leaves the stall
/// bound strictly INSIDE the cap, so adding the cap cannot cut short any run
/// that the stall bound would have let finish within its first window - the
/// cap only fires for runs that previously never terminated.
fn self_test_timeout(
    window: Duration,
    elapsed: Duration,
    since_sign: Duration,
) -> Option<(SelfTestTimeout, Duration)> {
    if since_sign >= window {
        return Some((SelfTestTimeout::Stall, window));
    }
    let cap = window.saturating_mul(2);
    if elapsed >= cap {
        return Some((SelfTestTimeout::Cap, cap));
    }
    None
}

/// One poll, including the case where the document could not be read at all.
///
/// A failed read is NO SIGN of the run, so it is classified as a stall rather
/// than waved through. The loop used to `continue` past a failed read, which
/// skipped the bounds entirely: a device that had gone away, or a credential
/// that stopped working, failed every read and the job then polled forever -
/// the same unbounded loop as a stale in-progress entry, by a different route.
fn classify_self_test_read(doc: Option<&Value>, baseline: &[NasSmartSelfTest]) -> SelfTestPoll {
    match doc {
        Some(doc) => classify_self_test_poll(doc, baseline),
        None => SelfTestPoll::Stalled,
    }
}

/// What the poll loop does with one polled document.
#[derive(Debug, PartialEq)]
enum SelfTestStep {
    /// Keep polling, and report this progress percentage if the disk gave one.
    Progress(Option<u8>),
    /// Keep polling; the poll said nothing about this run.
    Wait,
    /// The run produced this result.
    Done(Option<NasSmartSelfTest>),
    /// One of the two bounds ran out; the job ends with this error.
    Expired(SelfTestTimeout, Duration),
}

/// The whole decision the loop makes, kept out of the loop so it can be tested
/// without a disk, a broker or a clock.
///
/// `elapsed` is measured from the start of the run and `since_sign` from the
/// last poll that showed a sign of it. The bound is consulted for EVERY poll
/// including a `Running` one: that is the fix. A `Running` poll used to be the
/// one case that only ever pushed the deadline back and never tested it, so a
/// disk holding a stale in-progress entry kept the loop alive indefinitely.
fn self_test_step(
    poll: SelfTestPoll,
    window: Duration,
    elapsed: Duration,
    since_sign: Duration,
) -> SelfTestStep {
    // A `Running` poll IS the sign, so it resets the rolling half here rather
    // than leaving the caller to remember to.
    let since_sign = match poll {
        SelfTestPoll::Running(_) => Duration::ZERO,
        _ => since_sign,
    };
    // A result that did arrive is always reported as a result, never as a
    // timeout, however late it is.
    if let SelfTestPoll::Finished(latest) = poll {
        return SelfTestStep::Done(latest);
    }
    if let Some((timeout, bound)) = self_test_timeout(window, elapsed, since_sign) {
        return SelfTestStep::Expired(timeout, bound);
    }
    match poll {
        SelfTestPoll::Running(pct) => SelfTestStep::Progress(pct),
        _ => SelfTestStep::Wait,
    }
}

/// Turns the log entry this run produced into the job's outcome: `Ok` carries
/// the line to log, `Err` ends the job.
///
/// A self-test answers TWO questions, and they must not be merged into one
/// status string: *is the disk faulty?* and *did this run complete?* The job
/// row answers only the second - did this run finish, and pass. Treating
/// "not failed" as "succeeded" gave the admin a green "succeeded" job for a
/// 24.5-hour test that was aborted at hour 20 (SPC 1, the user's own command,
/// or SPC 2, a device reset), for SPC 3, whose own smartctl text reads
/// "unknown error, incomplete", and for the reserved 8–14 that mean nothing at
/// all. Only a passed entry ends the job green; everything else carries the
/// disk's own words, worded so "the disk failed the test" and "the test never
/// finished" cannot be mistaken for one another.
///
/// This deliberately does NOT mirror `score_health`, which calls a disk
/// critical only on SPC 4–7. That asymmetry is the point: a run that did not
/// complete is a failed *job* but is no evidence at all of a faulty *disk*.
fn self_test_outcome(latest: Option<&NasSmartSelfTest>) -> Result<String> {
    let Some(t) = latest else {
        return Err(anyhow!(
            "self-test gave no usable result: the disk recorded no self-test entry at all"
        ));
    };
    match t.status.as_str() {
        "passed" => Ok(format!("result: {}", t.detail)),
        // SPC 4–7: the disk took the test and failed it. The only status here
        // that is a verdict on the hardware.
        "failed" => Err(anyhow!("self-test failed: {}", t.detail)),
        // SPC 1/2: the run was stopped. Which of the two it was is in the
        // detail string, and that is the only place it survives.
        "aborted" => Err(anyhow!("self-test did not complete: {}", t.detail)),
        // An in-progress entry read as a verdict: the disk itself still calls
        // the run unfinished.
        "running" => Err(anyhow!(
            "self-test did not complete: the disk still reports it as running ({})",
            t.detail
        )),
        // SPC 3, the reserved 8–14, and an entry with no result code at all.
        // Nothing here supports either answer, so the raw string the disk gave
        // is the whole report - never a green tick.
        _ => Err(anyhow!(
            "self-test gave no usable result: the disk reported {}, which is neither a pass nor a disk failure",
            if t.detail.is_empty() {
                "no result code at all".to_string()
            } else {
                format!("\"{}\"", t.detail)
            }
        )),
    }
}

/// Reads one polled document as a verdict on the test this job started.
/// `baseline` is the self-test log as it stood BEFORE the start.
fn classify_self_test_poll(doc: &Value, baseline: &[NasSmartSelfTest]) -> SelfTestPoll {
    // ATA is the only family that reports its own progress, and its status
    // block is authoritative in BOTH directions: a remaining percentage means
    // the run is going, and the block without one means it is over. That
    // reading is unchanged - everything below exists for the families that
    // have no such signal.
    if let Some(pct) = super::disks::summarize_smart(doc).self_test_running_pct {
        return SelfTestPoll::Running(Some(pct));
    }
    let entries = super::disks::smart_self_tests(doc);
    if doc.pointer("/ata_smart_data/self_test/status").is_some() {
        return SelfTestPoll::Finished(entries.into_iter().next());
    }
    match entries.first() {
        // SCSI has no progress field at all: it reports a running test as an
        // in-progress entry in the log itself (SPC result code 15).
        Some(t) if t.status == "running" => SelfTestPoll::Running(None),
        Some(t) if self_test_log_advanced(&entries, baseline) => {
            SelfTestPoll::Finished(Some(t.clone()))
        }
        // The newest entry is the one that was already there before the start,
        // so it belongs to an earlier test and says nothing about this run.
        _ => SelfTestPoll::Stalled,
    }
}

/// A self-test the disk accepted: what the poll loop needs to follow it.
struct StartedSelfTest {
    /// The self-test log as it stood BEFORE the start.
    baseline: Vec<NasSmartSelfTest>,
    window: Duration,
    channel: &'static str,
}

/// Why a self-test did not start. `Privilege` is the one shape that stops a
/// multi-disk job at once: the credential or the channel is what failed, so
/// it fails identically for every disk still to come, and replaying a
/// rejected password once per disk can lock the account (`pam_faillock`).
enum StartError {
    Privilege(anyhow::Error),
    Other(anyhow::Error),
}

impl StartError {
    fn into_error(self) -> anyhow::Error {
        match self {
            Self::Privilege(e) | Self::Other(e) => e,
        }
    }
}

/// A broker refusal that is about the credential or the privilege channel,
/// not about the disk: a rejected or expired password, an unarmed channel, a
/// helper of another build than this core.
fn privilege_error(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<super::broker::BrokerError>(),
        Some(super::broker::BrokerError::Unarmed(_) | super::broker::BrokerError::HelperVersion(_))
    )
}

/// Reads the self-test log and starts the test.
///
/// The self-test log carries nothing that identifies a run, so what it held
/// BEFORE the start is the only way to tell this run's entry from one an
/// earlier test left behind. It is read with the same credential the start
/// uses, and it happens before the start, so a failure here cannot stop the
/// test. An unreadable baseline no longer degrades to "the newest entry is
/// this run's": with nothing to compare against, no entry is attributed to
/// this run at all, and the job ends at the window rather than repeating a
/// previous test's verdict as if it were this one's. The one exception is a
/// PRIVILEGE failure of that read: the start would meet the same credential,
/// so it is not attempted.
async fn start_self_test(
    db: &DbPool,
    device: &str,
    kind: SelfTestKind,
    explicit: Option<&ElevationToken>,
    log: &(dyn Fn(String) + Sync),
) -> std::result::Result<StartedSelfTest, StartError> {
    let before = match super::disks::read_smart_document(db, device, explicit).await {
        Ok(doc) => doc,
        Err(e) if privilege_error(&e) => return Err(StartError::Privilege(e)),
        Err(e) => {
            log(format!("could not read the self-test log before the start: {e}"));
            Value::Null
        }
    };
    let baseline = super::disks::smart_self_tests(&before);
    let window = self_test_window(&before, kind);
    let start = HelperCommand::SmartctlSelfTest {
        device: device.to_string(),
        kind,
    };
    let (out, channel) = match super::broker::run_privileged(db, &start, explicit, Duration::from_secs(60)).await {
        Ok(ran) => ran,
        Err(e) => {
            let e = anyhow::Error::from(e);
            return Err(if privilege_error(&e) { StartError::Privilege(e) } else { StartError::Other(e) });
        }
    };
    // Bit 2 stays in the mask here, unlike the document read: this run issues a
    // command instead of printing a report, so "a SMART command failed" means
    // the test did not start. The helper starts the test with `--json=c`, so
    // stderr is empty by design and the reason has to come out of the document.
    if out.code & 0b111 != 0 {
        return Err(StartError::Other(anyhow!(
            "smartctl could not start the test ({}): {}",
            out.code,
            super::disks::smartctl_failure_detail(&out)
        )));
    }
    Ok(StartedSelfTest { baseline, window, channel: channel.as_str() })
}

/// How following a started self-test ended.
enum Followed {
    /// The run produced this entry (or none that could be attributed).
    Done(Option<NasSmartSelfTest>),
    /// One of the two bounds ran out.
    Expired(SelfTestTimeout, Duration),
    Cancelled,
}

/// Follows a started self-test through `smartctl` polls until the disk
/// reports completion or a bound runs out. Progress is what the disk reports.
///
/// Polling uses the node's channel: the one-shot password was consumed by the
/// start. An interactive node whose TTL expires mid-test leaves the job
/// "running" until the next arm - the disk keeps testing.
async fn follow_self_test(
    h: &JobHandle,
    device: &str,
    kind: SelfTestKind,
    started: StartedSelfTest,
    log: &(dyn Fn(String) + Sync),
    progress: &(dyn Fn(u8) + Sync),
) -> Followed {
    let StartedSelfTest { baseline, mut window, .. } = started;
    let poll = Duration::from_secs(if kind == SelfTestKind::Short { 20 } else { 120 });
    // `started` is fixed for the whole run and nothing below may touch it: it
    // is what bounds the loop absolutely. `last_sign` is the rolling half, and
    // a `Running` poll pushes only that one back.
    let started = tokio::time::Instant::now();
    let mut last_sign = started;
    // The window may still grow once, from the first poll that carries the
    // advertised duration the pre-read did not (see `rederived_self_test_window`).
    let mut window_rederived = false;
    loop {
        tokio::time::sleep(poll).await;
        if h.cancelled() {
            return Followed::Cancelled;
        }
        // A read that failed is kept as `None` rather than `continue`d past:
        // every path out of this loop has to reach the bound check below.
        let doc = match super::disks::read_smart_document(h.db(), device, None).await {
            Ok(d) => Some(d),
            Err(e) => {
                log(format!("poll failed: {e}"));
                None
            }
        };
        if let Some(doc) = doc.as_ref() {
            if !window_rederived {
                if let Some(w) = rederived_self_test_window(window, doc, kind, &baseline) {
                    log(format!(
                        "the disk advertises a longer duration than the pre-start read gave: window {} min -> {} min",
                        window.as_secs() / 60,
                        w.as_secs() / 60
                    ));
                    window = w;
                    window_rederived = true;
                }
            }
        }
        let polled = classify_self_test_read(doc.as_ref(), &baseline);
        match self_test_step(polled, window, started.elapsed(), last_sign.elapsed()) {
            SelfTestStep::Progress(pct) => {
                if let Some(pct) = pct {
                    progress(pct);
                }
                last_sign = tokio::time::Instant::now();
            }
            SelfTestStep::Wait => {}
            SelfTestStep::Done(latest) => return Followed::Done(latest),
            SelfTestStep::Expired(timeout, bound) => return Followed::Expired(timeout, bound),
        }
    }
}

/// Starts a SMART self-test and follows it through `smartctl` polls until
/// the disk reports completion. Progress is what the disk reports.
pub async fn smart_self_test(
    h: JobHandle,
    device: String,
    kind: SelfTestKind,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<()> {
    let log = |line: String| h.log(line);
    let started = start_self_test(h.db(), &device, kind, explicit.as_deref(), &log)
        .await
        .map_err(StartError::into_error)?;
    h.log(format!("self-test started via {}", started.channel));
    // The one-shot password is consumed by the start; polling uses the
    // node's channel.
    drop(explicit);
    let progress = |pct: u8| h.progress(pct);
    match follow_self_test(&h, &device, kind, started, &log, &progress).await {
        Followed::Done(latest) => {
            super::disks::request_smart_refresh();
            h.log(self_test_outcome(latest.as_ref())?);
            Ok(())
        }
        Followed::Expired(timeout, bound) => {
            super::disks::request_smart_refresh();
            Err(timeout.error(bound))
        }
        Followed::Cancelled => Err(anyhow!("cancelled")),
    }
}

/// A finished line of a multi-disk job: its state and the code that says
/// why, from the entry the run produced. The same two questions as
/// `self_test_outcome` - did the disk fail the test, did the run complete -
/// kept apart: 'failed' is the disk's verdict, 'incomplete' is a run that
/// says nothing about the disk.
fn line_verdict(latest: Option<&NasSmartSelfTest>) -> (&'static str, Vec<NasHealthReason>) {
    let reason = |code: &str, detail: &str| {
        vec![super::disks::coded_reason(code, &[("detail", detail.to_string())])]
    };
    match latest {
        None => ("incomplete", reason("test_no_entry", "")),
        Some(t) => match t.status.as_str() {
            "passed" => ("passed", Vec::new()),
            "failed" => ("failed", reason("test_failed", &t.detail)),
            "aborted" => ("incomplete", reason("test_aborted", &t.detail)),
            "running" => ("incomplete", reason("test_still_running", &t.detail)),
            _ => ("incomplete", reason("test_no_result", &t.detail)),
        },
    }
}

/// The line of a run one of the two bounds ended.
fn expired_reason(timeout: SelfTestTimeout, bound: Duration) -> NasHealthReason {
    let min = (bound.as_secs() / 60).to_string();
    match timeout {
        SelfTestTimeout::Stall => super::disks::coded_reason("test_stalled", &[("min", min)]),
        SelfTestTimeout::Cap => super::disks::coded_reason("test_overran", &[("min", min)]),
    }
}

/// One SMART self-test job over several disks (`store::SMART_BATCH_KIND`).
///
/// The disks are STARTED one after another with the one credential the
/// request carried, and the first privilege/credential error stops the
/// starting there: that disk's line says why, every disk after it is
/// 'skipped', and the job fails with that one error - the password is never
/// replayed against sudo once per disk. Any other refusal (a disk that left,
/// a disk that rejects the command) is recorded on its own line and the job
/// goes on. The started tests then run side by side - each drive tests in its
/// own firmware - and are followed together; the job succeeds only when
/// every line passed.
pub async fn smart_self_test_batch(
    h: JobHandle,
    kind: SelfTestKind,
    explicit: Option<Arc<ElevationToken>>,
) -> Result<()> {
    let lines = store::job_disks(h.db(), &h.job_id)?;
    let set = |line: &store::JobDiskRow, state: &str, pct: Option<u8>, reasons: &[NasHealthReason]| {
        if let Err(e) = store::set_job_disk(h.db(), &h.job_id, line.position, state, pct, reasons) {
            tracing::warn!("tentanas job {}: disk line write failed: {e}", h.job_id);
        }
    };
    h.log(format!(
        "{} self-test on {} disks: {}",
        match kind {
            SelfTestKind::Short => "short",
            SelfTestKind::Long => "long",
        },
        lines.len(),
        lines.iter().map(|l| l.name.as_str()).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ")
    ));
    for line in lines.iter().filter(|l| l.state == "refused") {
        if line.name.is_empty() {
            h.log("a disk this node does not know was asked for: not tested");
        } else {
            h.log(format!("{}: a self-test already runs on this disk", line.name));
        }
    }
    let mut halted: Option<anyhow::Error> = None;
    let mut started = Vec::new();
    for line in lines.iter().filter(|l| l.state == "pending") {
        if halted.is_some() || h.cancelled() {
            set(line, "skipped", None, &[]);
            continue;
        }
        let Some(device) = super::disks::device_path(&line.disk_id) else {
            h.log(format!("{}: the disk is no longer in this node's inventory", line.name));
            set(line, "refused", None, &[super::disks::coded_reason("disk_gone", &[])]);
            continue;
        };
        let name = line.name.clone();
        let log = |text: String| h.log(format!("{name}: {text}"));
        match start_self_test(h.db(), &device, kind, explicit.as_deref(), &log).await {
            Ok(run) => {
                h.log(format!("{}: self-test started via {}", line.name, run.channel));
                set(line, "running", None, &[]);
                started.push((line.clone(), device, run));
            }
            Err(StartError::Privilege(e)) => {
                h.log(format!(
                    "{}: {e} - the remaining disks are not started",
                    line.name
                ));
                set(
                    line,
                    "refused",
                    None,
                    &[super::disks::coded_reason("privilege", &[])],
                );
                halted = Some(e);
            }
            Err(StartError::Other(e)) => {
                h.log(format!("{}: {e}", line.name));
                set(line, "refused", None, &[super::disks::coded_reason("start_failed", &[])]);
            }
        }
    }
    // The one-shot password was for the starts; polling uses the channel.
    drop(explicit);

    let total = started.len().max(1) as u32;
    let percents: Arc<Mutex<HashMap<i64, u8>>> = Arc::default();
    let report = |position: i64, pct: u8| {
        let mut map = percents.lock().unwrap_or_else(|p| p.into_inner());
        map.insert(position, pct);
        let sum: u32 = map.values().map(|p| u32::from(*p)).sum();
        h.progress((sum / total).min(100) as u8);
    };
    let outcomes = futures::future::join_all(started.into_iter().map(|(line, device, run)| {
        let h = &h;
        let set = &set;
        let report = &report;
        async move {
            let name = line.name.clone();
            let log = |text: String| h.log(format!("{name}: {text}"));
            let progress = |pct: u8| {
                set(&line, "running", Some(pct), &[]);
                report(line.position, pct);
            };
            let (state, reasons) = match follow_self_test(h, &device, kind, run, &log, &progress).await {
                Followed::Done(latest) => {
                    if let Ok(text) = self_test_outcome(latest.as_ref()) {
                        log(text);
                    }
                    line_verdict(latest.as_ref())
                }
                Followed::Expired(timeout, bound) => {
                    log(timeout.error(bound).to_string());
                    ("incomplete", vec![expired_reason(timeout, bound)])
                }
                Followed::Cancelled => ("cancelled", Vec::new()),
            };
            set(&line, state, None, &reasons);
            report(line.position, 100);
            state
        }
    }))
    .await;
    super::disks::request_smart_refresh();

    if let Some(e) = halted {
        return Err(e);
    }
    if outcomes.iter().any(|s| *s == "cancelled") {
        return Err(anyhow!("cancelled"));
    }
    let lines = store::job_disks(h.db(), &h.job_id)?;
    let not_passed = lines.iter().filter(|l| l.state != "passed").count();
    if not_passed > 0 {
        return Err(anyhow!(
            "the self-test did not pass on {not_passed} of {} disks",
            lines.len()
        ));
    }
    Ok(())
}
