// ===== File: services/takeout/service.rs - starts, pauses and shows the takeout of this server =====
//
// There is one takeout at a time, in a thread of its own. What it did is in
// `takeout.db`, so it goes on after a pause, a full disk and a restart.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{anyhow, Context, Result};
use serde_json::json;

use super::folder::Folder;
use super::place::{self, Place, Problem};
use super::run::{Halt, Live, Now, Run};
use super::sources::{self, Found};
use super::state::{Job, Phase, Share, State, Total, FILE_NAME};
use super::tables::Group;
use crate::db::{repository, DbPool};
use crate::paths;
use crate::services::storage_admin;

/// What the takeout needs of the running server.
#[derive(Clone)]
pub struct Server {
    pub db: DbPool,
    pub node: String,
}

impl Server {
    /// The main database lies where the server was told to keep it.
    fn found(&self, user: &str) -> Result<Found> {
        let main = {
            let conn = self.db.read()?;
            let path = conn.path().context("the main database is not a file")?;
            PathBuf::from(path)
        };
        sources::find(&main, &self.node, user)
    }
}

/// Why something asked for was not done.
#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error(transparent)]
    Place(#[from] Problem),
    #[error("a takeout is being written")]
    Busy,
    #[error("a folder of the program is being moved")]
    Moving,
    #[error("there is no takeout to go on with")]
    Nothing,
    /// The folder with what was written so far.
    #[error("the folder of the takeout is not there")]
    Gone,
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// What a takeout started now would hold.
#[derive(Debug, Clone, Default)]
pub struct Survey {
    pub parts: BTreeMap<Group, Share>,
    /// Accounts with private data, which stays.
    pub people: usize,
    /// Folders and tables without a rule.
    pub unknown: usize,
}

/// How the takeout is getting on.
pub struct Status {
    pub job: Job,
    /// The steps are not known yet: the program is still looking through itself.
    pub looking: bool,
    pub now: Now,
    pub totals: Vec<Total>,
    /// Bytes the final check has read.
    pub checked: u64,
    pub seconds_left: Option<u64>,
    pub missed: u64,
}

struct Shared {
    working: Option<Arc<Live>>,
    survey: Looked,
}

enum Looked {
    No,
    Looking,
    Yes(Survey),
    Failed,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared {
    working: None,
    survey: Looked::No,
});

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

fn state() -> Result<State> {
    State::open(&paths::data_dir().join(FILE_NAME))
}

/// Whether files are being read now: they must not be moved meanwhile.
pub fn busy() -> bool {
    shared().working.is_some()
}

/// Looks through the data in the background. `None` = not ready yet, ask again.
pub fn survey(server: &Server, again: bool) -> Result<Option<Survey>> {
    let mut shared = shared();
    match &shared.survey {
        Looked::Looking => return Ok(None),
        Looked::Yes(survey) if !again => return Ok(Some(survey.clone())),
        Looked::Failed if !again => anyhow::bail!("the data could not be looked through"),
        _ => {}
    }
    shared.survey = Looked::Looking;
    let server = server.clone();
    let runtime = tokio::runtime::Handle::current();
    let spawned = std::thread::Builder::new()
        .name("takeout-survey".into())
        .spawn(move || {
            let looked = server
                .found("")
                .and_then(|found| Ok(measured(&found, &runtime, || Ok(()))?));
            self::shared().survey = match looked {
                Ok(survey) => Looked::Yes(survey),
                Err(e) => {
                    tracing::error!("takeout: looking through the data failed: {e:#}");
                    Looked::Failed
                }
            };
        });
    if let Err(e) = spawned {
        shared.survey = Looked::No;
        return Err(e.into());
    }
    Ok(None)
}

/// `go_on` is asked before each piece: a store with millions of files takes its
/// time.
fn measured(
    found: &Found,
    runtime: &tokio::runtime::Handle,
    go_on: impl Fn() -> Result<(), Halt>,
) -> Result<Survey, Halt> {
    let mut survey = Survey {
        unknown: found.unknown.len(),
        ..Survey::default()
    };
    let mut people = BTreeSet::new();
    for (step, work) in found.work.iter().enumerate() {
        go_on()?;
        match work.measure(runtime) {
            Ok(size) => {
                for (part, bytes) in size.by_group {
                    let share = survey.parts.entry(part).or_default();
                    share.bytes += bytes;
                    share.last_step = step;
                }
                people.extend(size.people);
                survey.unknown += size.unknown;
            }
            // It will be on the list of what could not be taken.
            Err(e) => tracing::warn!("takeout: a part without a size: {e:#}"),
        }
    }
    survey.people = people.len();
    Ok(survey)
}

fn free_to_work(shared: &Shared) -> Result<(), Refusal> {
    if shared.working.is_some() {
        Err(Refusal::Busy)
    } else if storage_admin::migrating() {
        Err(Refusal::Moving)
    } else {
        Ok(())
    }
}

/// A new folder for a takeout, inside the one chosen by the person or, until
/// they choose, next to the folder of the program.
pub fn place(server: &Server, inside: Option<&str>) -> Result<Place, Problem> {
    let around = match inside {
        Some(folder) => Path::new(folder),
        None => paths::tentaflow_home().parent().ok_or(Problem::Missing)?,
    };
    place::check(&server.db, &place::new_folder(around))
}

/// Starts a takeout into `folder` in the name of the account `user`.
pub fn start(server: &Server, user: &str, language: &str, folder: &str) -> Result<(), Refusal> {
    let mut shared = shared();
    free_to_work(&shared)?;
    let place = place::check(&server.db, Path::new(folder))?;
    let job = Job {
        id: uuid::Uuid::new_v4().to_string(),
        folder: place.root,
        language: language.to_string(),
        started_by: user.to_string(),
        started_at: super::now(),
        ended_at: None,
        phase: Phase::Working,
        problem: None,
        server: crate::mesh::node_info_collector::local_hostname(),
        left: None,
    };
    let folder = Folder::make(&job.folder, &job.id).map_err(|e| {
        tracing::warn!(folder = %job.folder.display(), "takeout: {e}");
        Problem::NoWriting
    })?;
    let mut state = state()?;
    state.begin(&job)?;
    audit(server, &job, "takeout.start", None);
    work(server, state, job, folder, &mut shared)?;
    Ok(())
}

/// Stops after the piece being written. What is whole stays.
pub fn pause(server: &Server, user: &str) -> Result<(), Refusal> {
    let Some(live) = shared().working.clone() else {
        return Err(Refusal::Nothing);
    };
    live.stop();
    if let Some(mut job) = state()?.job()? {
        job.started_by = user.to_string();
        audit(server, &job, "takeout.pause", None);
    }
    Ok(())
}

/// Goes on with a takeout that was paused or stopped by a problem.
pub fn resume(server: &Server, user: &str) -> Result<(), Refusal> {
    let mut shared = shared();
    free_to_work(&shared)?;
    let state = state()?;
    let job = state.job()?.filter(|job| job.phase != Phase::Done);
    let mut job = job.ok_or(Refusal::Nothing)?;
    let folder = Folder::open(&job.folder, &job.id).context("open the folder of the takeout")?;
    let folder = folder.ok_or(Refusal::Gone)?;
    state.enter(Phase::Working, None)?;
    job.started_by = user.to_string();
    audit(server, &job, "takeout.resume", None);
    work(server, state, job, folder, &mut shared)?;
    Ok(())
}

/// After the start of the server: goes on with what its end interrupted.
pub fn wake(server: &Server) -> Result<()> {
    if !paths::data_dir().join(FILE_NAME).is_file() {
        return Ok(());
    }
    let state = state()?;
    let Some(job) = state.job()?.filter(|job| job.phase == Phase::Working) else {
        return Ok(());
    };
    match Folder::open(&job.folder, &job.id) {
        Ok(Some(folder)) => work(server, state, job, folder, &mut shared()),
        // A disk that is not plugged in, after a restart.
        _ => state.enter(Phase::Stopped, Some(Halt::Gone.code())),
    }
}

fn work(
    server: &Server,
    state: State,
    job: Job,
    folder: Folder,
    shared: &mut Shared,
) -> Result<()> {
    let live = Arc::new(Live::new());
    let run = Run {
        state,
        folder,
        live: live.clone(),
        room: place::room,
        db: server.db.clone(),
        indexes: crate::services::vector_namespace_manager(&server.db).clone(),
        runtime: tokio::runtime::Handle::current(),
    };
    let server = server.clone();
    std::thread::Builder::new()
        .name("takeout".into())
        .spawn(move || {
            let all = || planned(run, &server, &job).and_then(Run::all);
            let ended = catch_unwind(AssertUnwindSafe(all))
                .unwrap_or_else(|_| Err(anyhow!("the work ended with a panic")));
            if let Err(e) = settle(&server, &job, ended) {
                tracing::error!("takeout: its end could not be written down: {e:#}");
            }
            self::shared().working = None;
        })?;
    shared.working = Some(live);
    Ok(())
}

/// Finds out what there is to take, unless an earlier run did.
fn planned(mut run: Run, server: &Server, job: &Job) -> Result<Run> {
    if job.left.is_none() {
        let found = server.found(&job.started_by)?;
        let parts = measured(&found, &run.runtime, || run.live.go_on())?.parts;
        let parts: Vec<_> = parts
            .iter()
            .map(|(part, share)| (part.folder(), *share))
            .collect();
        run.state.plan(&found.work, &parts, &found.left())?;
    }
    Ok(run)
}

fn settle(server: &Server, job: &Job, ended: Result<()>) -> Result<()> {
    let state = state()?;
    let Err(e) = ended else {
        state.enter(Phase::Done, None)?;
        audit(server, job, "takeout.end", None);
        return Ok(());
    };
    match e.downcast_ref::<Halt>() {
        // The person who paused it is in the log already.
        Some(Halt::Paused) => state.enter(Phase::Paused, None),
        halt => {
            tracing::error!("takeout stopped: {e:#}");
            let problem = halt.map_or("internal", |halt| halt.code());
            state.enter(Phase::Stopped, Some(problem))?;
            audit(server, job, "takeout.stop", Some(problem));
            Ok(())
        }
    }
}

/// The last takeout, also one that ended; `None` = there was none.
pub fn status() -> Result<Option<Status>> {
    if !paths::data_dir().join(FILE_NAME).is_file() {
        return Ok(None);
    }
    let working = shared().working.clone();
    let state = state()?;
    let Some(job) = state.job()? else {
        return Ok(None);
    };
    let totals = state.totals()?;
    let checked = match &working {
        Some(live) => live.checked().max(state.checked()?.1),
        None => state.checked()?.1,
    };
    let mut missed = 0;
    state.each_missed(|_, _| {
        missed += 1;
        Ok(())
    })?;
    let now = working.as_ref().map(|live| live.now()).unwrap_or_default();
    // Every byte is written once and read back once.
    let expected: u64 = totals
        .iter()
        .map(|part| part.expected.max(part.bytes))
        .sum();
    let written: u64 = totals.iter().map(|part| part.bytes).sum();
    let left = (2 * expected).saturating_sub(written + now.bytes + checked);
    let seconds_left = working
        .as_ref()
        .and_then(|live| live.speed())
        .map(|speed| (left as f64 / speed) as u64);
    Ok(Some(Status {
        looking: job.left.is_none() && working.is_some(),
        job,
        now,
        totals,
        checked,
        seconds_left,
        missed,
    }))
}

/// What could not be taken, with the reasons, at most `most` of it.
pub fn missed(most: usize) -> Result<Vec<(String, String)>> {
    let mut missed = Vec::new();
    state()?.each_missed(|what, why| {
        if missed.len() < most {
            missed.push((what.to_string(), why.to_string()));
        }
        Ok(())
    })?;
    Ok(missed)
}

/// The log says who took everything out and where to. The files are not
/// encrypted, and it says that too.
fn audit(server: &Server, job: &Job, action: &str, problem: Option<&str>) {
    let mut details = json!({ "folder": job.folder, "encrypted": false });
    if let Some(problem) = problem {
        details["problem"] = problem.into();
    }
    let written = repository::log_audit(
        &server.db,
        Some(&job.started_by),
        None,
        action,
        Some("takeout"),
        Some(&details.to_string()),
        None,
        Some(&server.node),
    );
    if let Err(e) = written {
        tracing::error!(action, "takeout: no entry in the audit log: {e:#}");
    }
}
