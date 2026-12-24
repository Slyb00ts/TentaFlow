// =============================================================================
// File: api/flow_jobs.rs - work for a flow as a job: sent now, collected later
//
// `POST /v1/flows/{name}/jobs` takes the same document as the service itself and
// answers at once with the number of a job. Its state is at `.../jobs/{id}`, its
// result at `.../jobs/{id}/result`; DELETE stops a job or deletes what it left.
// Whoever sent a job is the only one who sees it. The applications with a form
// (`dispatch/flow_apps.rs`) work on what people type the same way.
//
// A job stays on the node that took it. The jobs are in a file of their own and
// the results beside it, for a week. What was asked is only in memory: a job the
// node had not ended when it stopped is ended as `interrupted` and has to be sent
// again, because a flow that did half of its work must not start over by itself.
// =============================================================================

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use hyper::header::{HeaderValue, LOCATION, RETRY_AFTER};
use hyper::{Response, StatusCode};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::bus_rest::{error_response, json_response};
use super::flow_service::{made, Made, PATH};
use super::openai::server::{core_error_told, OpenAIBody, Told};
use crate::auth::acl::{Principal, UserContext};
use crate::flow_engine::dispatcher::FlowActor;
use crate::routing::Router;

const DIR: &str = "flow-jobs";
const FILE: &str = "jobs.db";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS jobs (
    id          TEXT PRIMARY KEY,
    -- The service or the application (`Work::place`).
    place       TEXT NOT NULL,
    -- Whose key or account it was sent with.
    owner       TEXT NOT NULL,
    state       TEXT NOT NULL,
    created_ms  INTEGER NOT NULL,
    started_ms  INTEGER,
    ended_ms    INTEGER,
    error_code  TEXT,
    error       TEXT,
    -- The type of the result, none for one without content, and the name of a file.
    mime        TEXT,
    name        TEXT
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS jobs_ended ON jobs(ended_ms);
CREATE INDEX IF NOT EXISTS jobs_owner ON jobs(place, owner, created_ms);
";

const AT_ONCE: usize = 4;
/// Jobs that are not ended, and the bytes they were sent with.
const LIVE_MAX: usize = 500;
const HELD_MAX: usize = 256 * 1024 * 1024;
const KEPT_MS: i64 = 7 * 24 * 3600 * 1000;
const CLEANS: Duration = Duration::from_secs(3600);
/// A busy server is asked again for this long.
const TRIES_FOR: Duration = Duration::from_secs(3600);
/// When whoever waits for a result should ask again.
const ASK_AGAIN_SECS: u64 = 5;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl State {
    const ALL: [Self; 5] = [
        Self::Waiting,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn is_live(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    place: String,
    pub state: State,
    pub created_ms: i64,
    started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    /// The code and the message.
    pub error: Option<(String, String)>,
    pub mime: Option<String>,
    pub name: Option<String>,
}

fn read_job(row: &Row<'_>) -> rusqlite::Result<Job> {
    let state: String = row.get("state")?;
    let code: Option<String> = row.get("error_code")?;
    let error: Option<String> = row.get("error")?;
    Ok(Job {
        id: row.get("id")?,
        place: row.get("place")?,
        state: State::ALL
            .into_iter()
            .find(|known| known.as_str() == state)
            .unwrap_or(State::Failed),
        created_ms: row.get("created_ms")?,
        started_ms: row.get("started_ms")?,
        ended_ms: row.get("ended_ms")?,
        error: code.zip(error),
        mime: row.get("mime")?,
        name: row.get("name")?,
    })
}

impl Job {
    fn path(&self) -> String {
        let service = urlencoding::encode(&self.place);
        format!("{PATH}{service}/jobs/{}", self.id)
    }

    /// What the caller reads about it.
    fn described(&self) -> Value {
        let time = |ms: Option<i64>| {
            ms.and_then(chrono::DateTime::from_timestamp_millis)
                .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        };
        json!({
            "id": self.id,
            "state": self.state.as_str(),
            "created_at": time(Some(self.created_ms)),
            "started_at": time(self.started_ms),
            "ended_at": time(self.ended_ms),
            "error": self.error.as_ref().map(|(code, message)| {
                json!({ "code": code, "message": message })
            }),
            "status_url": self.path(),
            "result_url": format!("{}/result", self.path()),
        })
    }
}

/// How a job ended.
enum End {
    Made(Made),
    Failed(String, String),
}

/// What is asked of a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    State,
    Result,
    Stop,
}

/// Who may see the job: the key or the account it was sent with.
pub fn owner_of(principal: &Principal) -> String {
    match principal {
        Principal::User { user_id, .. } => of_user(user_id),
        Principal::Group { group_id } => format!("group:{group_id}"),
        Principal::ApiKey { uid } => format!("api_key:{uid}"),
    }
}

pub fn of_user(user_id: &str) -> String {
    format!("user:{user_id}")
}

/// What works on a document.
pub enum Work {
    /// The service published under this name.
    Service {
        name: String,
        user: Option<UserContext>,
        actor: FlowActor,
    },
    /// The application this flow is, for a person of the console.
    App {
        flow_id: String,
        user_id: String,
        org_id: String,
    },
}

/// Where the jobs of an application are.
pub fn app_place(flow_id: &str) -> String {
    format!("app:{flow_id}")
}

impl Work {
    fn place(&self) -> String {
        match self {
            Self::Service { name, .. } => name.clone(),
            Self::App { flow_id, .. } => app_place(flow_id),
        }
    }

    async fn run(&self, router: &Router, input: Value) -> Result<Made> {
        let result = match self {
            Self::Service { name, user, actor } => {
                let (user, actor) = (user.clone(), actor.clone());
                router.route_flow_service(name, input, user, actor).await?
            }
            Self::App {
                flow_id,
                user_id,
                org_id,
            } => router.run_flow_for(flow_id, input, user_id, org_id).await?,
        };
        made(router, result).await
    }
}

/// A document to be worked on, and whose the result is.
pub struct Order {
    pub work: Work,
    pub owner: String,
    pub input: Value,
}

struct Live {
    cancel: CancellationToken,
    held: usize,
}

pub struct Jobs {
    dir: PathBuf,
    db: Mutex<Connection>,
    slots: Semaphore,
    live: Mutex<HashMap<String, Live>>,
}

static JOBS: OnceLock<Arc<Jobs>> = OnceLock::new();

/// The jobs of this node, once [`start`] has run.
pub fn jobs() -> Option<&'static Arc<Jobs>> {
    JOBS.get()
}

pub fn start(mut shutdown: tokio::sync::watch::Receiver<bool>) {
    let jobs = match Jobs::open(crate::paths::data_dir().join(DIR), AT_ONCE) {
        Ok(jobs) => JOBS.get_or_init(|| Arc::new(jobs)),
        Err(e) => return tracing::error!("flow services take no jobs: {e:#}"),
    };
    tokio::spawn(async move {
        loop {
            if let Err(e) = jobs.clean(now_ms() - KEPT_MS) {
                tracing::warn!("old jobs of flow services were not deleted: {e:#}");
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                () = tokio::time::sleep(CLEANS) => {}
            }
        }
    });
}

impl Jobs {
    fn open(dir: PathBuf, at_once: usize) -> Result<Self> {
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let conn = Connection::open(dir.join(FILE))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        conn.execute(
            "UPDATE jobs SET state = 'failed', ended_ms = ?1, error_code = 'interrupted', \
                 error = 'the server stopped before the job ended; send it again' \
             WHERE state IN ('waiting', 'running')",
            [now_ms()],
        )?;
        Ok(Self {
            dir,
            db: Mutex::new(conn),
            slots: Semaphore::new(at_once),
            live: Mutex::default(),
        })
    }

    fn result_path(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// Deletes the jobs that ended before `before_ms`, with their results.
    fn clean(&self, before_ms: i64) -> Result<()> {
        let old: Vec<String> = {
            let db = self.db.lock();
            let mut stmt = db.prepare("SELECT id FROM jobs WHERE ended_ms < ?1")?;
            let ids = stmt.query_map([before_ms], |row| row.get(0))?;
            ids.collect::<rusqlite::Result<_>>()?
        };
        old.iter().try_for_each(|id| self.delete(id))
    }

    /// The file first: a job without one is found and deleted again next time.
    fn delete(&self, id: &str) -> Result<()> {
        remove_if_there(&self.result_path(id))?;
        self.db
            .lock()
            .execute("DELETE FROM jobs WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn find(&self, place: &str, owner: &str, id: &str) -> Result<Option<Job>> {
        let sql = "SELECT * FROM jobs WHERE id = ?1 AND place = ?2 AND owner = ?3";
        let db = self.db.lock();
        Ok(db.query_row(sql, [id, place, owner], read_job).optional()?)
    }

    /// The last jobs of `owner`, the newest first.
    pub fn last(&self, place: &str, owner: &str, count: u32) -> Result<Vec<Job>> {
        let db = self.db.lock();
        let mut stmt = db.prepare_cached(
            "SELECT * FROM jobs WHERE place = ?1 AND owner = ?2 ORDER BY created_ms DESC LIMIT ?3",
        )?;
        let jobs = stmt.query_map(params![place, owner, count], read_job)?;
        Ok(jobs.collect::<rusqlite::Result<_>>()?)
    }

    /// A part of a result, and how long all of it is.
    pub fn part(&self, job: &Job, offset: u64, length: u64) -> Result<(u64, Vec<u8>)> {
        use std::io::{Read, Seek, SeekFrom};

        if job.mime.is_none() {
            return Ok((0, Vec::new()));
        }
        let mut file = std::fs::File::open(self.result_path(&job.id))?;
        let total = file.metadata()?.len();
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(length).read_to_end(&mut bytes)?;
        Ok((total, bytes))
    }

    /// Takes the order; `None`: too much waits already.
    pub fn take(self: &Arc<Self>, router: &Arc<Router>, order: Order) -> Result<Option<Job>> {
        let held = order.input.to_string().len();
        let id = uuid::Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        {
            let mut live = self.live.lock();
            let holds: usize = live.values().map(|one| one.held).sum();
            if live.len() >= LIVE_MAX || holds + held > HELD_MAX {
                return Ok(None);
            }
            let cancel = cancel.clone();
            live.insert(id.clone(), Live { cancel, held });
        }
        let job = Job {
            id: id.clone(),
            place: order.work.place(),
            state: State::Waiting,
            created_ms: now_ms(),
            started_ms: None,
            ended_ms: None,
            error: None,
            mime: None,
            name: None,
        };
        let written = self.db.lock().execute(
            "INSERT INTO jobs(id, place, owner, state, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                job.id,
                job.place,
                order.owner,
                job.state.as_str(),
                job.created_ms
            ],
        );
        if let Err(e) = written {
            self.live.lock().remove(&id);
            return Err(e.into());
        }
        let (jobs, router) = (self.clone(), router.clone());
        tokio::spawn(async move {
            // Whoever stopped the job has written so.
            let ended = tokio::select! {
                () = cancel.cancelled() => None,
                end = jobs.work(&router, &id, order) => Some(end),
            };
            if let Some(end) = ended {
                if let Err(e) = jobs.end(&id, end).await {
                    tracing::error!(job = %id, "the end of a job was not written: {e:#}");
                }
            }
            jobs.live.lock().remove(&id);
        });
        Ok(Some(job))
    }

    async fn work(&self, router: &Router, id: &str, order: Order) -> End {
        let _slot = self.slots.acquire().await.expect("never closed");
        let sql = "UPDATE jobs SET state = 'running', started_ms = ?2 \
                   WHERE id = ?1 AND state = 'waiting'";
        if let Err(e) = self.db.lock().execute(sql, params![id, now_ms()]) {
            tracing::warn!(job = %id, "the start of a job was not written: {e:#}");
        }
        let began = std::time::Instant::now();
        loop {
            let error = match order.work.run(router, order.input.clone()).await {
                Ok(made) => return End::Made(made),
                Err(error) => error,
            };
            let Told {
                status,
                code,
                message,
                retry_after_secs,
            } = core_error_told(&error);
            let is_busy = matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            );
            if !is_busy || began.elapsed() > TRIES_FOR {
                return End::Failed(code.into(), message);
            }
            let again = retry_after_secs.unwrap_or(10).clamp(1, 60);
            tokio::time::sleep(Duration::from_secs(again)).await;
        }
    }

    async fn end(&self, id: &str, end: End) -> Result<()> {
        let mut state = State::Done;
        let (mut mime, mut name, mut error) = (None, None, None);
        match end {
            End::Made(made) => {
                let written = match made.mime {
                    Some(_) => tokio::fs::write(self.result_path(id), made.bytes).await,
                    None => Ok(()),
                };
                match written {
                    Ok(()) => (mime, name) = (made.mime, made.name),
                    Err(e) => {
                        tracing::error!(job = %id, "the result of a job was not written: {e}");
                        state = State::Failed;
                        let message = "the server could not write the result";
                        error = Some(("internal_error".to_string(), message.to_string()));
                    }
                }
            }
            End::Failed(code, message) => {
                state = State::Failed;
                error = Some((code, message));
            }
        }
        let (code, message) = error.unzip();
        // One that was stopped a moment ago stays stopped.
        let kept = self.db.lock().execute(
            "UPDATE jobs SET state = ?2, ended_ms = ?3, error_code = ?4, error = ?5, mime = ?6, \
                 name = ?7 WHERE id = ?1 AND state IN ('waiting', 'running')",
            params![id, state.as_str(), now_ms(), code, message, mime, name],
        )?;
        if kept == 0 {
            remove_if_there(&self.result_path(id))?;
        }
        Ok(())
    }

    /// Stops a job that has not ended, deletes one that has.
    pub fn stop(&self, job: &Job) -> Result<()> {
        let sql = "UPDATE jobs SET state = 'cancelled', ended_ms = ?2 \
                   WHERE id = ?1 AND state IN ('waiting', 'running')";
        let stopped = self.db.lock().execute(sql, params![job.id, now_ms()])?;
        if stopped == 0 {
            return self.delete(&job.id);
        }
        if let Some(live) = self.live.lock().get(&job.id) {
            live.cancel.cancel();
        }
        Ok(())
    }
}

fn remove_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("delete {}", path.display()))
        }
        _ => Ok(()),
    }
}

fn internal(error: anyhow::Error) -> Response<OpenAIBody> {
    tracing::error!("the jobs of flow services: {error:#}");
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Internal server error",
    )
}

fn ask_again(mut response: Response<OpenAIBody>) -> Response<OpenAIBody> {
    let after = HeaderValue::from(ASK_AGAIN_SECS);
    response.headers_mut().insert(RETRY_AFTER, after);
    response
}

/// Answers `POST .../jobs`, once the caller's right and the document were checked.
pub fn send(jobs: &Arc<Jobs>, router: &Arc<Router>, order: Order) -> Response<OpenAIBody> {
    match jobs.take(router, order) {
        Ok(Some(job)) => {
            let body = job.described().to_string().into_bytes();
            let mut response = json_response(StatusCode::ACCEPTED, body);
            if let Ok(path) = HeaderValue::from_str(&job.path()) {
                response.headers_mut().insert(LOCATION, path);
            }
            response
        }
        Ok(None) => ask_again(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "too_many_jobs",
            "too many jobs wait already; repeat after the time in Retry-After",
        )),
        Err(error) => internal(error),
    }
}

/// Answers what `owner` asks about a job of `service`.
pub async fn asked(
    jobs: &Jobs,
    service: &str,
    owner: &str,
    id: &str,
    ask: &Ask,
) -> Response<OpenAIBody> {
    let job = match jobs.find(service, owner, id) {
        Ok(Some(job)) => job,
        // The same for a job of somebody else.
        Ok(None) => {
            return error_response(
                StatusCode::NOT_FOUND,
                "job_not_found",
                "there is no such job, or it was sent with another API key",
            )
        }
        Err(error) => return internal(error),
    };
    match ask {
        Ask::State => {
            let response = json_response(StatusCode::OK, job.described().to_string().into_bytes());
            if job.state.is_live() {
                ask_again(response)
            } else {
                response
            }
        }
        Ask::Stop => match jobs.stop(&job) {
            Ok(()) => Made::nothing().respond(),
            Err(error) => internal(error),
        },
        Ask::Result => result(jobs, job).await,
    }
}

async fn result(jobs: &Jobs, job: Job) -> Response<OpenAIBody> {
    let conflict = |code: &str, message: &str| error_response(StatusCode::CONFLICT, code, message);
    match job.state {
        State::Waiting | State::Running => ask_again(conflict(
            "not_ready",
            "the job has not ended yet; repeat after the time in Retry-After",
        )),
        State::Cancelled => conflict("cancelled", "the job was stopped"),
        State::Failed => {
            let (code, message) = job.error.unwrap_or_default();
            conflict(&code, &message)
        }
        State::Done => {
            let bytes = match &job.mime {
                Some(_) => tokio::fs::read(jobs.result_path(&job.id)).await,
                None => Ok(Vec::new()),
            };
            match bytes {
                Ok(bytes) => Made {
                    mime: job.mime,
                    name: job.name,
                    bytes,
                }
                .respond(),
                Err(e) => internal(anyhow::Error::new(e).context("read the result of a job")),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Jobs for the handlers, which ask for the ones of the node.
    pub fn start_for_tests() {
        JOBS.get_or_init(|| jobs_in(&tempfile::tempdir().unwrap().keep(), AT_ONCE));
    }

    pub fn jobs_in(dir: &Path, at_once: usize) -> Arc<Jobs> {
        Arc::new(Jobs::open(dir.join(DIR), at_once).unwrap())
    }

    fn put(jobs: &Jobs, id: &str, state: State, ended_ms: Option<i64>) {
        let sql = "INSERT INTO jobs(id, place, owner, state, created_ms, ended_ms, mime) \
                   VALUES (?1, 's', 'o', ?2, 1, ?3, 'application/json')";
        let state = state.as_str();
        let db = jobs.db.lock();
        db.execute(sql, params![id, state, ended_ms]).unwrap();
        std::fs::write(jobs.result_path(id), "1").unwrap();
    }

    fn state(jobs: &Jobs, id: &str) -> Option<State> {
        let job = jobs.find("s", "o", id).unwrap();
        job.map(|job| job.state)
    }

    #[test]
    fn a_job_the_server_did_not_end_says_so_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let before = jobs_in(dir.path(), 1);
        put(&before, "a", State::Waiting, None);
        put(&before, "b", State::Running, None);
        put(&before, "c", State::Done, Some(5));
        drop(before);
        let jobs = jobs_in(dir.path(), 1);
        for id in ["a", "b"] {
            let job = jobs.find("s", "o", id).unwrap().unwrap();
            assert_eq!(job.state, State::Failed);
            assert_eq!(job.described()["error"]["code"], "interrupted");
        }
        assert_eq!(state(&jobs, "c"), Some(State::Done));
        // Nobody else sees it.
        assert!(jobs.find("s", "other", "c").unwrap().is_none());
    }

    #[test]
    fn an_old_job_goes_with_its_result() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = jobs_in(dir.path(), 1);
        put(&jobs, "old", State::Done, Some(5));
        put(&jobs, "new", State::Done, Some(50));
        put(&jobs, "live", State::Running, None);
        jobs.clean(20).unwrap();
        assert_eq!(state(&jobs, "old"), None);
        assert!(!jobs.result_path("old").exists());
        assert_eq!(state(&jobs, "new"), Some(State::Done));
        assert_eq!(state(&jobs, "live"), Some(State::Running));
        assert!(jobs.result_path("new").exists());
    }
}
