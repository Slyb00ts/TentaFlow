// ===== File: ml_studio/train_llm.rs - async LLM fine-tuning background task =====
//
// Trening LLM trwa minuty, więc nie może blokować RPC: handler tworzy run w stanie
// `running`, wywołuje `spawn_ft_training` i wraca natychmiast, a resztę (start jobu
// w serwisie ml-training, polling, zapis metryk i modelu) robi zadanie w tle. UI
// odpytuje postęp przez `MlStudioFtTrainStatusRequest`.
//
// What a run is held to: `Origin` names the exact bytes of the dataset and one commit for each
// model. The same `Spec` carries it on every route - this node's own service, a service on another
// node, this node's share of a training spread over two. The service loads only those commits or
// stops with a reason, and names what it really loaded. A model is accepted only when that is the
// origin the run was approved with. An answer that never came is never read as a success or a
// failure.
//
// Who watches a run: this node, from the order to the end, in one background task per run, whoever
// trains it and whether or not anybody looks (`supervise`, `conclude`). That task asks each time
// whether the data may still be used, and only it registers a model. A screen reads what it wrote.
//
// Zadanie w tle nie ma `HandlerContext`, więc usługę znajduje przez `global_pool()`.
// `ureq` jest klientem blokującym - każde żądanie idzie przez `spawn_blocking`.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::anyhow;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::Instant;

use crate::bus::replication::router::mesh_manager;
use crate::compliance::governance::{digest, training, Error};
use crate::db::DbPool;
use crate::mesh::iroh_manager::IrohMeshManager;
use crate::ml_studio::{
    live_view, repository,
    train_recognition::{
        clear_recog_sync, mesh_dataset_cache, push_blob_and_train, valid_dataset_hash,
    },
    trainer::{Failure, Service},
};
use crate::services_repo::services::ServiceRow;
use tentaflow_protocol::mesh::{MeshCommandResponsePayload, MeshCommandType};
use tentaflow_protocol::MlStudioFtHyperparams;

pub(crate) const ENGINE: &str = "ml-training";

/// What `server.py` promises from this number on: it trains and merges only commits it was named,
/// repeats the digest of the request and names the commits it loaded.
pub(crate) const CONTRACT: u32 = 2;

/// Odstęp między kolejnymi odpytaniami `GET /status/{job_id}` serwisu.
const POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Twardy limit treningu na usłudze tego węzła. Po przekroczeniu job jest zatrzymywany w serwisie,
/// a run kończy jako `failed`.
const JOB_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// A busy or restarting service may leave a few questions unanswered while the job goes on. So may
/// the check whether its data may still be used.
const MISSED_POLLS: u32 = 5;

/// How long a node out of reach is waited for. Its training goes on meanwhile, and giving up early
/// would throw away hours of it for a short break in the network.
const AWAY_LIMIT: Duration = Duration::from_secs(60 * 60);

/// The longest pause between questions to a node out of reach.
const AWAY_INTERVAL: Duration = Duration::from_secs(30);

/// How many times the service is asked whether a job it was told to stop has ended.
const END_POLLS: u32 = 10;

const ASTRAY: &str = "the trainer answered for other data or another model version than ordered";
const NODE_SILENT: &str = "node treningowy nieosiągalny - trening przerwany";
const NOT_STOPPED: &str = "the trainer did not confirm that it stopped";
const UNCHECKED: &str = "nobody could check whether the training data may still be used";
const WORKER_FAILED: &str = "multi-rig: lokalny worker (rank>0) padł";
const INTERRUPTED: &str = "trening przerwany przez restart TentaFlow - uruchom go ponownie";

/// Where a fine-tuned model comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Origin {
    pub dataset_sha256: String,
    pub base_model: String,
    pub base_revision: String,
    pub teacher_model: Option<String>,
    pub teacher_revision: Option<String>,
}

/// One fine-tuning, the same for every node that works on it.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Spec {
    #[serde(flatten)]
    pub origin: Origin,
    pub dataset_kind: String,
    pub method: String,
    pub objective: String,
    pub hyperparams: serde_json::Value,
    pub merge_adapter: bool,
    /// `None` uses every card of the node.
    pub num_gpus: Option<u32>,
    pub dist: Option<serde_json::Value>,
    pub output_dir: String,
}

/// The names the service knows the parameters by.
pub(crate) fn hyperparams(hp: &MlStudioFtHyperparams) -> serde_json::Value {
    json!({
        "epochs": hp.epochs,
        "lr": hp.learning_rate,
        "batch_size": hp.batch_size,
        "grad_accum": hp.grad_accum_steps,
        "lora_r": hp.lora_r,
        "lora_alpha": hp.lora_alpha,
        "lora_dropout": hp.lora_dropout,
        "max_seq_len": hp.max_seq_len,
    })
}

impl Spec {
    /// The order for another node. `kind` is what its command router goes by.
    pub(crate) fn order(&self) -> anyhow::Result<String> {
        let mut order = serde_json::to_value(self)?;
        order["kind"] = json!("llm");
        Ok(order.to_string())
    }

    fn body(&self, run_id: &str, raw: &[u8]) -> anyhow::Result<String> {
        anyhow::ensure!(
            digest(raw) == self.origin.dataset_sha256,
            "training data changed"
        );
        let records = parse_records(raw, &self.dataset_kind)?;
        if records.is_empty() {
            anyhow::bail!("dataset produced no usable records");
        }
        let (train_data, eval_data) = split_eval(records);
        let origin = &self.origin;
        Ok(json!({
            "job_id": run_id,
            "base_model": origin.base_model,
            "base_revision": origin.base_revision,
            "teacher_model": origin.teacher_model,
            "teacher_revision": origin.teacher_revision,
            "train_data": train_data,
            "eval_data": eval_data,
            "method": self.method,
            "objective": self.objective,
            "hyperparams": self.hyperparams,
            "output_dir": self.output_dir,
            "merge_adapter": self.merge_adapter,
            "num_gpus": self.num_gpus,
            "dist": self.dist,
        })
        .to_string())
    }
}

/// Odpowiedź `POST /train`.
#[derive(Deserialize)]
struct Accepted {
    request_sha256: String,
}

/// Odpowiedź `GET /status/{job_id}`, w tej samej postaci przekazywana przez mesh.
#[derive(Clone, Serialize, Deserialize)]
struct Status {
    status: String,
    #[serde(default)]
    step: i64,
    #[serde(default)]
    total_steps: i64,
    #[serde(default)]
    train_loss: Option<f64>,
    #[serde(default)]
    eval_loss: Option<f64>,
    /// The same measure of the base model, before the first step.
    #[serde(default)]
    base_eval_loss: Option<f64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    artifact_path: Option<String>,
    #[serde(default)]
    request_sha256: String,
    /// Not known to the service, which gets records. Set by the node that built the request from
    /// the dataset, once the service has shown that it works on that very request.
    #[serde(default)]
    dataset_sha256: Option<String>,
    /// Named once the service has loaded the model.
    #[serde(default)]
    base_revision: Option<String>,
    #[serde(default)]
    teacher_revision: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Step {
    Running,
    Succeeded,
    Cancelled,
    Failed(String),
    /// It works, or worked, on something else than ordered. Nothing of it may be kept.
    Astray,
}

impl Status {
    /// What this answer proves for a run held to `origin`.
    fn step(&self, origin: &Origin) -> Step {
        let done = match self.status.as_str() {
            "running" => false,
            "succeeded" => true,
            "cancelled" => return Step::Cancelled,
            "failed" => {
                return Step::Failed(
                    self.error
                        .clone()
                        .filter(|error| !error.is_empty())
                        .unwrap_or_else(|| "ml-training reported failure without detail".into()),
                )
            }
            _ => return Step::Astray,
        };
        let loaded = |named: &Option<String>, ordered: Option<&String>| match (named, ordered) {
            (Some(named), Some(ordered)) => named == ordered,
            (None, Some(_)) => !done,
            (Some(_), None) => false,
            (None, None) => true,
        };
        if self.dataset_sha256.as_ref() != Some(&origin.dataset_sha256)
            || !loaded(&self.base_revision, Some(&origin.base_revision))
            || !loaded(&self.teacher_revision, origin.teacher_revision.as_ref())
        {
            return Step::Astray;
        }
        if done {
            Step::Succeeded
        } else {
            Step::Running
        }
    }
}

/// A job handed to the service, tied to the request it was given for.
#[derive(Clone)]
struct Job {
    service: Service,
    /// The run here and the task of the evidence: the service keeps the job under the same id.
    id: String,
    request_sha256: String,
    origin: Origin,
}

impl Job {
    fn start(service: Service, run_id: &str, spec: &Spec, raw: &[u8]) -> Result<Self, Failure> {
        let body = spec.body(run_id, raw).map_err(Failure::Failed)?;
        let job = Self {
            service,
            id: run_id.to_owned(),
            request_sha256: digest(body.as_bytes()),
            origin: spec.origin.clone(),
        };
        match job.service.post::<Accepted>("/train", body.as_bytes()) {
            Ok(accepted) if accepted.request_sha256 == job.request_sha256 => Ok(job),
            Ok(_) if job.cancel() => Err(Failure::Failed(anyhow!(ASTRAY))),
            Ok(_) => Err(Failure::Lost(anyhow!(ASTRAY))),
            // It may train all the same. Its status tells, and it can still be stopped.
            Err(Failure::Lost(error)) => {
                tracing::warn!(run_id, %error, "the trainer did not confirm the order");
                Ok(job)
            }
            Err(failure) => Err(failure),
        }
    }

    fn status(&self) -> Result<Status, Failure> {
        let mut status: Status = self.service.get(&format!("/status/{}", self.id))?;
        status.dataset_sha256 = (status.request_sha256 == self.request_sha256)
            .then(|| self.origin.dataset_sha256.clone());
        Ok(status)
    }

    /// True when the service took the order to stop.
    fn cancel(&self) -> bool {
        self.service
            .post::<serde_json::Value>(&format!("/cancel/{}", self.id), b"{}")
            .is_ok()
    }

    async fn poll(&self) -> Result<Status, Failure> {
        let job = self.clone();
        blocking(move || job.status()).await
    }
}

/// Why a question about a training brought no status.
enum Silence {
    /// Its service no longer knows it.
    Gone(anyhow::Error),
    /// Whoever was asked could not tell this time.
    Untold(anyhow::Error),
    /// The node is out of reach. What it was given goes on there.
    Away(anyhow::Error),
}

impl Silence {
    fn into_error(self) -> anyhow::Error {
        match self {
            Silence::Gone(error) | Silence::Untold(error) | Silence::Away(error) => error,
        }
    }
}

/// Who trains a run this node answers for.
#[derive(Clone)]
enum Trainer {
    /// The service of this node.
    Service(Job),
    /// Another node, which holds its own service to the order.
    Node {
        node: String,
        run_id: String,
        origin: Origin,
    },
}

impl Trainer {
    fn run_id(&self) -> &str {
        match self {
            Trainer::Service(job) => &job.id,
            Trainer::Node { run_id, .. } => run_id,
        }
    }

    fn origin(&self) -> &Origin {
        match self {
            Trainer::Service(job) => &job.origin,
            Trainer::Node { origin, .. } => origin,
        }
    }

    async fn poll(&self) -> Result<Status, Silence> {
        match self {
            Trainer::Service(job) => job.poll().await.map_err(|failure| match failure {
                Failure::Lost(error) => Silence::Untold(error),
                // A restarted service no longer knows the job, whose worker may have outlived it.
                failure => Silence::Gone(failure.into_error()),
            }),
            Trainer::Node { node, run_id, .. } => {
                let run_id = run_id.clone();
                match command(node, MeshCommandType::MlTrainStatus { run_id }).await? {
                    MeshCommandResponsePayload::MlTrainStatusResult { status_json } => {
                        serde_json::from_str(&status_json)
                            .map_err(|error| Silence::Untold(error.into()))
                    }
                    _ => Err(Silence::Untold(anyhow!("unexpected answer of the node"))),
                }
            }
        }
    }

    /// Orders the training to stop. Taking the order is not yet the end of the training.
    async fn stop(&self) -> Result<(), Silence> {
        match self {
            Trainer::Service(job) => {
                let job = job.clone();
                match tokio::task::spawn_blocking(move || job.cancel()).await {
                    Ok(true) => Ok(()),
                    _ => Err(Silence::Untold(anyhow!(NOT_STOPPED))),
                }
            }
            Trainer::Node { node, run_id, .. } => {
                let run_id = run_id.clone();
                command(node, MeshCommandType::MlTrainCancel { run_id }).await?;
                Ok(())
            }
        }
    }

    /// Stops the training. True only once whoever runs it says that it no longer does.
    async fn end(&self) -> bool {
        for _ in 0..END_POLLS {
            let _ = self.stop().await;
            if self
                .poll()
                .await
                .is_ok_and(|status| status.status != "running")
            {
                return true;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        false
    }

    async fn abandon(&self, reason: anyhow::Error) -> Failure {
        if self.end().await {
            Failure::Failed(reason)
        } else {
            Failure::Lost(reason)
        }
    }

    /// The run has ended here, but a node that was out of reach would train on, perhaps on data
    /// nobody may use any more. It is told as soon as it is back.
    async fn stop_when_back(&self) {
        let until = Instant::now() + AWAY_LIMIT;
        while matches!(self.stop().await, Err(Silence::Away(_))) && Instant::now() < until {
            tokio::time::sleep(AWAY_INTERVAL).await;
        }
    }

    /// Follows the training to its end. `None` when it was cancelled.
    ///
    /// `check` says whether the run may go on: an error ends it, and false means that nobody could
    /// tell. It is asked every time, also while the trainer is silent, and no answer is used before
    /// it has agreed, so a training nobody could check never ends with a model. `seen` is given
    /// every answer and says whether a finished training may end the run already.
    async fn supervise(
        &self,
        cancelled: impl Fn() -> bool,
        check: impl Fn() -> anyhow::Result<bool>,
        seen: impl Fn(&Status) -> bool,
    ) -> Result<Option<Status>, Failure> {
        let deadline = Instant::now() + JOB_TIMEOUT;
        let (mut missed, mut unchecked, mut pause) = (0, 0, POLL_INTERVAL);
        let mut reached = Instant::now();
        loop {
            if cancelled() {
                return if self.end().await {
                    Ok(None)
                } else {
                    Err(Failure::Lost(anyhow!(NOT_STOPPED)))
                };
            }
            if matches!(self, Trainer::Service(_)) && Instant::now() >= deadline {
                let limit = JOB_TIMEOUT.as_secs();
                let reason = anyhow!("LLM training timed out after {limit}s");
                return Err(self.abandon(reason).await);
            }
            tokio::time::sleep(pause).await;
            let answer = self.poll().await;
            if !matches!(answer, Err(Silence::Away(_))) {
                (reached, pause) = (Instant::now(), POLL_INTERVAL);
            }
            match check() {
                Ok(true) => unchecked = 0,
                Ok(false) if unchecked < MISSED_POLLS => {
                    unchecked += 1;
                    continue;
                }
                Ok(false) => return Err(self.abandon(anyhow!(UNCHECKED)).await),
                Err(reason) => return Err(self.abandon(reason).await),
            }
            let status = match answer {
                Ok(status) => status,
                Err(Silence::Untold(error)) if missed < MISSED_POLLS => {
                    missed += 1;
                    tracing::warn!(%error, missed, "the trainer did not answer");
                    continue;
                }
                Err(Silence::Away(error)) if reached.elapsed() < AWAY_LIMIT => {
                    tracing::warn!(%error, "the training node is out of reach");
                    pause = (pause * 2).min(AWAY_INTERVAL);
                    continue;
                }
                Err(silence) => {
                    let reason = silence.into_error();
                    return Err(Failure::Lost(match self {
                        Trainer::Service(_) => {
                            // It may train on, and from here nobody follows it any more.
                            let _ = self.stop().await;
                            reason
                        }
                        Trainer::Node { .. } => reason.context(NODE_SILENT),
                    }));
                }
            };
            missed = 0;
            let settled = seen(&status);
            match status.step(self.origin()) {
                Step::Succeeded if settled => return Ok(Some(status)),
                Step::Running | Step::Succeeded => {}
                Step::Cancelled => return Ok(None),
                Step::Failed(reason) => return Err(failed(&reason)),
                Step::Astray => return Err(self.abandon(anyhow!(ASTRAY)).await),
            }
        }
    }
}

fn failed(reason: &str) -> Failure {
    Failure::Failed(anyhow!("LLM training failed: {reason}"))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(Failure::Lost(error.into())))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the service of this node who it is. Nothing is handed over yet.
pub(crate) async fn connect(row: ServiceRow) -> Result<Service, Failure> {
    blocking(move || Service::connect(&row, ENGINE, CONTRACT)).await
}

/// Reads the data again as it was approved and hands it to the service.
async fn begin(
    run_id: &str,
    owner_user_id: String,
    dataset_id: String,
    service: Service,
    spec: Spec,
) -> Result<Job, Failure> {
    let run = run_id.to_owned();
    blocking(move || {
        let raw = training::checked_bytes(&owner_user_id, &dataset_id, &run)
            .map_err(|error| Failure::Failed(error.into()))?;
        Job::start(service, &run, &spec, &raw)
    })
    .await
}

/// Whether the run may go on, and its model be kept, on the data it was approved with. What was found
/// in them since then is an error. False when nobody could tell this time, which allows nothing.
fn allowed(db: &DbPool, run_id: &str) -> anyhow::Result<bool> {
    match training::still_cleared(db, run_id) {
        Ok(()) => Ok(true),
        Err(error @ Error::Review(_)) => Err(error.into()),
        Err(error) => {
            tracing::warn!(run_id, %error, "the data of a training were not checked this time");
            Ok(false)
        }
    }
}

/// The step, the number of steps and both losses of one answer.
type Progress = (i64, i64, Option<f64>, Option<f64>);

/// Stores how far a run is when the trainer says something new. `stored` is what it said last.
fn record_progress(run_id: &str, status: &Status, stored: &Cell<Option<Progress>>) {
    let (step, total) = (status.step, status.total_steps);
    let (train_loss, eval_loss) = (status.train_loss, status.eval_loss);
    let before = stored.get();
    let now = Some((step, total, train_loss, eval_loss));
    if before == now {
        return;
    }
    // A service says 0 until it has loaded the model and counted the steps. One row is enough for
    // the total, but a step without a loss has no other row to be known by.
    let news = before.map(|before| before.1) != Some(total);
    let total = (total > 0 && (news || train_loss.or(eval_loss).is_none())).then_some(total as f64);
    let mut complete = true;
    for (key, value) in [
        ("train_loss", train_loss),
        ("eval_loss", eval_loss),
        ("total_steps", total),
    ] {
        let Some(value) = value else { continue };
        if let Err(error) = repository::record_training_metric(run_id, step, key, value) {
            tracing::warn!(run_id, %error, "a training metric was not stored");
            complete = false;
        }
    }
    if complete {
        stored.set(now);
    }
}

/// Closes a run that ended without a model, with its reason.
fn close(run_id: &str, failure: Failure) {
    if matches!(failure, Failure::Lost(_)) {
        training::lost(run_id);
    }
    let reason = format!("{:#}", failure.into_error());
    tracing::warn!(run_id, %reason, "LLM fine-tuning ended without a model");
    let stored = repository::set_training_run_error(run_id, &reason)
        .and_then(|()| repository::update_training_run_status(run_id, "failed"));
    if let Err(error) = stored {
        tracing::error!(run_id, %error, "failed to close a training run");
    }
}

/// Registers the model of a confirmed run, together with what it was made from. False when the run
/// was cancelled after its trainer had answered.
fn accept(
    db: &DbPool,
    run_id: &str,
    project_id: &str,
    node: Option<&str>,
    method: &str,
    origin: &Origin,
    status: &Status,
) -> anyhow::Result<bool> {
    let mut metrics = serde_json::to_value(origin)?;
    for (key, value) in [
        ("train_loss", json!(status.train_loss)),
        ("eval_loss", json!(status.eval_loss)),
        ("base_eval_loss", json!(status.base_eval_loss)),
        ("step", json!(status.step)),
        ("total_steps", json!(status.total_steps)),
        ("artifact_path", json!(status.artifact_path)),
        ("node_id", json!(node)),
    ] {
        metrics[key] = value;
    }
    repository::complete_training_run(
        db,
        run_id,
        project_id,
        &format!("{}-{}", origin.base_model, method),
        "huggingface",
        &origin.base_model,
        &metrics.to_string(),
    )
}

fn running(run_id: &str) {
    if let Err(error) = repository::update_training_run_status(run_id, "running") {
        tracing::error!(run_id, %error, "failed to note that a training runs");
    }
}

fn cancelled(run_id: &str) {
    if let Err(error) = repository::update_training_run_status(run_id, "cancelled") {
        tracing::error!(run_id, %error, "failed to close a cancelled training run");
    }
}

/// Follows a run to its end and records it. Every run ends here once a trainer has the order: this
/// node keeps one such task per run, so nothing else may close it or register its model. `shared` is
/// a run in which this node counts along (`spawn_ft_local_worker`).
async fn conclude(db: &DbPool, trainer: Trainer, project_id: &str, method: &str, shared: bool) {
    let run_id = trainer.run_id();
    let stored = Cell::new(None);
    let ended = trainer
        .supervise(
            || live_view::is_cancel_requested(run_id),
            || {
                if live_view::is_cancel_requested(run_id) {
                    // The next round stops it. What the share of this node says by then is only
                    // that it was stopped as well.
                    return Ok(false);
                }
                if shared {
                    match shares().get(run_id) {
                        Some(Share::Failed(reason)) => {
                            return Err(anyhow!(reason.clone()).context(WORKER_FAILED))
                        }
                        Some(_) => {}
                        None => return Err(anyhow!(WORKER_FAILED)),
                    }
                }
                allowed(db, run_id)
            },
            move |status| {
                record_progress(run_id, status, &stored);
                !shared || matches!(shares().get(run_id), Some(Share::Done))
            },
        )
        .await;
    let node = match &trainer {
        Trainer::Service(_) => None,
        Trainer::Node { node, .. } => Some(node.as_str()),
    };
    let failure = match ended {
        Ok(Some(status)) => {
            let origin = trainer.origin();
            match accept(db, run_id, project_id, node, method, origin, &status) {
                Ok(true) => None,
                Ok(false) => {
                    cancelled(run_id);
                    None
                }
                Err(error) => Some(Failure::Failed(error)),
            }
        }
        Ok(None) => {
            cancelled(run_id);
            None
        }
        Err(failure) => Some(failure),
    };
    let unknown = matches!(failure, Some(Failure::Lost(_)));
    if let Some(failure) = failure {
        close(run_id, failure);
    }
    shares().remove(run_id);
    live_view::clear_cancel(run_id);
    if unknown && node.is_some() {
        trainer.stop_when_back().await;
    }
}

/// Startuje fine-tuning LLM w tle na usłudze tego węzła. Run o `run_id` musi już istnieć
/// w stanie `running` (tworzy go handler). Błędy lądują w stanie runu, nie u wywołującego.
pub(crate) fn spawn_ft_training(
    db: DbPool,
    run_id: String,
    project_id: String,
    owner_user_id: String,
    dataset_id: String,
    service: Service,
    spec: Spec,
) {
    // Before the task runs: a status asked for in between would take the run for an orphan.
    live_view::register_local_run(&run_id);
    tokio::spawn(async move {
        let method = spec.method.clone();
        match begin(&run_id, owner_user_id, dataset_id, service, spec).await {
            Ok(job) => conclude(&db, Trainer::Service(job), &project_id, &method, false).await,
            Err(failure) => close(&run_id, failure),
        }
        live_view::forget_local_run(&run_id);
    });
}

/// Hands a fine-tuning to `node` and follows it from here. A run in which this node counts along
/// needs its share registered first (`spawn_ft_local_worker`).
pub(crate) fn spawn_ft_remote(
    db: DbPool,
    (iroh, node): (Arc<IrohMeshManager>, String),
    run_id: String,
    project_id: String,
    zipped: Vec<u8>,
    spec: Spec,
    shared: bool,
) {
    tokio::spawn(async move {
        let order = match spec.order() {
            Ok(order) => order,
            Err(error) => return close(&run_id, Failure::Failed(error)),
        };
        let hash = &spec.origin.dataset_sha256;
        let ordered = push_blob_and_train(&iroh, &node, &run_id, zipped, hash, &order).await;
        // Held for hours, it would keep a mesh alive that this node has shut down.
        drop(iroh);
        let trainer = Trainer::Node {
            node,
            run_id: run_id.clone(),
            origin: spec.origin,
        };
        if !ordered {
            // The run is closed. The node may have taken the order although its answer never came.
            return trainer.stop_when_back().await;
        }
        running(&run_id);
        clear_recog_sync(&run_id);
        conclude(&db, trainer, &project_id, &spec.method, shared).await;
    });
}

/// What a run says of a fine-tuning ordered from another node.
#[derive(Deserialize)]
struct Ordered {
    node_id: String,
    method: String,
    multi_rig: bool,
    #[serde(default)]
    cancel_requested: bool,
    #[serde(flatten)]
    origin: Origin,
}

/// `None` for a run this node trained by itself, for any other kind of training, and for one from
/// before origins were recorded, which nothing can be held to.
fn ordered(run: &repository::TrainingRunRow, local: &str) -> Option<Ordered> {
    let order: Ordered = serde_json::from_str(&run.config_json).ok()?;
    (order.node_id != local).then_some(order)
}

/// Whether an open run goes on without this node. A run both of them count for does not: the share
/// of this one ended with the process that watched it.
pub(crate) fn outlives_restart(run: &repository::TrainingRunRow, local: &str) -> bool {
    ordered(run, local).is_some_and(|order| !order.multi_rig)
}

/// Settles the runs `left` open by the process before this one. A training another node goes on
/// with is followed again, and nothing is ordered anew. Every other one ends here without a model,
/// and so does one whose evidence has already ended: its unknown result is not rewritten. Called
/// before anybody can order a new run, so none is followed twice.
pub(crate) fn resume(
    db: &DbPool,
    local: &str,
    left: Vec<repository::TrainingRunRow>,
) -> anyhow::Result<()> {
    for run in left {
        let config: serde_json::Value = serde_json::from_str(&run.config_json).unwrap_or_default();
        // Every other kind of training names itself, and the oldest ones name no base model.
        if !config["kind"].is_null() || config["base_model"].is_null() {
            continue;
        }
        let followed = outlives_restart(&run, local) && training::is_open(db, &run.run_id)?;
        let order = ordered(&run, local);
        let (run_id, project_id) = (run.run_id, run.project_id);
        if !followed {
            close(&run_id, Failure::Lost(anyhow!(INTERRUPTED)));
        }
        let Some(order) = order else { continue };
        let (method, cancel_requested) = (order.method, order.cancel_requested);
        let trainer = Trainer::Node {
            node: order.node_id,
            run_id: run_id.clone(),
            origin: order.origin,
        };
        if !followed {
            tokio::spawn(async move { trainer.stop_when_back().await });
            continue;
        }
        if cancel_requested {
            live_view::request_cancel(&run_id);
        }
        // The restart may have cut off the transfer. Then the node says that it has no such job.
        running(&run_id);
        let db = db.clone();
        tokio::spawn(async move {
            conclude(&db, trainer, &project_id, &method, false).await;
        });
    }
    Ok(())
}

/// Reprezentacja jednego rekordu treningowego po sparsowaniu datasetu. Serwis
/// ml-training przyjmuje listę dictów; budujemy je jako `serde_json::Value`.
type Record = serde_json::Value;

/// Parsuje surowy dataset na listę rekordów dla serwisu. JSONL (linie JSON)
/// przekazujemy 1:1 jako dicty. CSV/XLSX mapujemy na `{prompt,response}` gdy są
/// takie kolumny, inaczej pierwsza kolumna jako `{text}` (minimalny, rozsądny
/// kontrakt zgodny z `_format_record` serwisu).
fn parse_records(raw: &[u8], kind: &str) -> anyhow::Result<Vec<Record>> {
    let kind = kind.to_ascii_lowercase();
    if kind == "jsonl" || kind == "json" {
        return parse_jsonl(raw);
    }
    // Jeśli kind nieznany, spróbuj wykryć JSONL po treści (pierwsza niepusta
    // linia parsuje się jako obiekt JSON) - inaczej traktuj jak CSV.
    if looks_like_jsonl(raw) {
        return parse_jsonl(raw);
    }
    let ext = if kind == "xlsx" { "xlsx" } else { "csv" };
    let filename = format!("dataset.{}", ext);
    let (headers, rows) = crate::ml_studio::profile::parse_table(raw, &filename)?;
    Ok(map_tabular(&headers, &rows))
}

/// Heurystyka: czy bajty wyglądają jak JSONL (pierwsza niepusta linia to obiekt).
fn looks_like_jsonl(raw: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(raw) else {
        return false;
    };
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| serde_json::from_str::<serde_json::Value>(l).is_ok() && l.starts_with('{'))
        .unwrap_or(false)
}

/// Parsuje JSONL: każda niepusta linia to jeden rekord-obiekt JSON.
fn parse_jsonl(raw: &[u8]) -> anyhow::Result<Vec<Record>> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| anyhow::anyhow!("dataset is not valid UTF-8 JSONL"))?;
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(line)
            .map_err(|e| anyhow::anyhow!("JSONL line {} is not valid JSON: {}", idx + 1, e))?;
        if !value.is_object() {
            anyhow::bail!("JSONL line {} is not a JSON object", idx + 1);
        }
        out.push(value);
    }
    Ok(out)
}

/// Mapuje tabelę (nagłówki + wiersze) na rekordy. Kolejność detekcji kolumn:
/// `prompt`+`chosen`+`rejected` → para preferencji DPO; `prompt`+`response` →
/// rekord SFT; inaczej pierwsza kolumna jako `{text}`. JSONL omija tę funkcję
/// (przekazywany 1:1), więc to jedyna ścieżka mapowania CSV/XLSX.
fn map_tabular(headers: &[String], rows: &[Vec<String>]) -> Vec<Record> {
    let find = |name: &str| headers.iter().position(|h| h.eq_ignore_ascii_case(name));
    let prompt_idx = find("prompt");
    let response_idx = find("response");
    let chosen_idx = find("chosen");
    let rejected_idx = find("rejected");

    let cell = |row: &[String], idx: usize| row.get(idx).cloned().unwrap_or_default();

    rows.iter()
        .filter_map(
            |row| match (prompt_idx, chosen_idx, rejected_idx, response_idx) {
                (Some(pi), Some(ci), Some(ri), _) => Some(json!({
                    "prompt": cell(row, pi),
                    "chosen": cell(row, ci),
                    "rejected": cell(row, ri),
                })),
                (Some(pi), _, _, Some(ri)) => Some(json!({
                    "prompt": cell(row, pi),
                    "response": cell(row, ri),
                })),
                _ => row.first().map(|text| json!({ "text": text })),
            },
        )
        .collect()
}

/// Dzieli rekordy na train/eval ~90/10. Eval jest `None` gdy za mało rekordów
/// (≤ 1), bo split nie ma wtedy sensu.
fn split_eval(mut records: Vec<Record>) -> (Vec<Record>, Option<Vec<Record>>) {
    if records.len() < 10 {
        return (records, None);
    }
    let eval_count = (records.len() / 10).max(1);
    let split_at = records.len() - eval_count;
    let eval = records.split_off(split_at);
    (records, Some(eval))
}

// =============================================================================
// This node works for another one (`MlTrainStart` with kind="llm"). Keyed by the run of the node
// that ordered it; without a job while the order is still being handed to the service.
// =============================================================================
static MESH_JOBS_LLM: OnceLock<Mutex<HashMap<String, Option<Job>>>> = OnceLock::new();

fn mesh_jobs_llm() -> MutexGuard<'static, HashMap<String, Option<Job>>> {
    locked(MESH_JOBS_LLM.get_or_init(Default::default))
}

/// Czy `run_id` to job FT LLM zlecony na tym węźle przez mesh (router statusu).
pub fn is_llm_mesh_job(run_id: &str) -> bool {
    mesh_jobs_llm().contains_key(run_id)
}

fn mesh_job(run_id: &str) -> anyhow::Result<Job> {
    mesh_jobs_llm()
        .get(run_id)
        .cloned()
        .flatten()
        .ok_or_else(|| anyhow!("nieznany job LLM mesh: {run_id}"))
}

/// B-side (odbiorca `MlTrainStart` z `kind="llm"`): czyta dataset przyniesiony przez mesh
/// (cache content-addr po hashu) i zleca trening LOKALNEMU serwisowi `ml-training`.
pub async fn mesh_train_start_llm(run_id: &str, spec_json: &str) -> anyhow::Result<()> {
    let spec: Spec =
        serde_json::from_str(spec_json).map_err(|e| anyhow!("spec_json invalid: {e}"))?;
    anyhow::ensure!(
        valid_dataset_hash(&spec.origin.dataset_sha256),
        "missing dataset fingerprint"
    );
    {
        // An order that arrives twice must not train twice.
        let mut jobs = mesh_jobs_llm();
        anyhow::ensure!(!jobs.contains_key(run_id), "the run was already ordered");
        jobs.insert(run_id.to_owned(), None);
    }
    let id = run_id.to_owned();
    let started = blocking(move || {
        let path = mesh_dataset_cache(&spec.origin.dataset_sha256).join("dataset.bin");
        let raw = std::fs::read(path).map_err(|error| {
            Failure::Failed(anyhow!(
                "dataset LLM nie zmaterializowany na tym nodzie: {error}"
            ))
        })?;
        Job::start(Service::open(ENGINE, CONTRACT)?, &id, &spec, &raw)
    })
    .await;
    let job = match started {
        Ok(job) => job,
        Err(failure) => {
            mesh_jobs_llm().remove(run_id);
            live_view::clear_cancel(run_id);
            return Err(anyhow!("{:#}", failure.into_error()));
        }
    };
    mesh_jobs_llm().insert(run_id.to_owned(), Some(job));
    if live_view::is_cancel_requested(run_id) {
        live_view::clear_cancel(run_id);
        mesh_train_cancel_llm(run_id).await?;
    }
    Ok(())
}

/// B-side (odbiorca `MlTrainCancel` dla joba LLM).
pub async fn mesh_train_cancel_llm(run_id: &str) -> anyhow::Result<()> {
    if matches!(mesh_jobs_llm().get(run_id), Some(None)) {
        // The service has not answered the order yet. The start sees this and stops the job.
        live_view::request_cancel(run_id);
    }
    let Ok(job) = mesh_job(run_id) else {
        anyhow::ensure!(is_llm_mesh_job(run_id), "nieznany job LLM mesh: {run_id}");
        return Ok(());
    };
    live_view::clear_cancel(run_id);
    anyhow::ensure!(
        tokio::task::spawn_blocking(move || job.cancel()).await?,
        "serwis ml-training odrzucił żądanie anulowania"
    );
    Ok(())
}

/// B-side (odbiorca `MlTrainStatus` dla joba LLM). Said together with the data this node gave the
/// service, which only this node knows.
pub async fn mesh_train_status_llm(run_id: &str) -> anyhow::Result<String> {
    let status = mesh_job(run_id)?
        .poll()
        .await
        .map_err(Failure::into_error)?;
    Ok(serde_json::to_string(&status)?)
}

// =============================================================================
// Another node works for this one, alone or together with this node's own service.
// =============================================================================

/// How far this node is with its share of a run led by another one.
enum Share {
    Working,
    /// The service here confirmed the share.
    Done,
    Failed(String),
}

/// The shares of the runs followed here. `conclude` reads them and is the only one to end the run.
static SHARES: OnceLock<Mutex<HashMap<String, Share>>> = OnceLock::new();

fn shares() -> MutexGuard<'static, HashMap<String, Share>> {
    locked(SHARES.get_or_init(Default::default))
}

async fn command(
    node: &str,
    command: MeshCommandType,
) -> Result<MeshCommandResponsePayload, Silence> {
    let mesh = mesh_manager()
        .ok_or_else(|| Silence::Away(anyhow!("the mesh is not running on this node")))?;
    let answer = mesh
        .send_command_and_wait(node, command, 30)
        .await
        .map_err(Silence::Away)?;
    if !answer.ok {
        return Err(Silence::Untold(anyhow!(answer.error.unwrap_or_default())));
    }
    Ok(answer.payload)
}

/// The run while it is open.
fn open_run(run_id: &str) -> anyhow::Result<Option<repository::TrainingRunRow>> {
    let run = repository::get_training_run(run_id)?;
    Ok(run.filter(|run| matches!(run.status.as_str(), "running" | "syncing")))
}

/// Multi-rig: this node takes part as rank 1 of a training whose rank 0 runs on another node. The
/// model is stored there; here only the gradients are counted, on the same data and the same commits.
pub(crate) fn spawn_ft_local_worker(
    db: DbPool,
    run_id: String,
    owner_user_id: String,
    dataset_id: String,
    service: Service,
    spec: Spec,
) {
    shares().insert(run_id.clone(), Share::Working);
    tokio::spawn(async move {
        // A run that could not be read this time is not a closed one.
        let closed = || matches!(open_run(&run_id), Ok(None));
        let worked = async {
            // Rank 0 hosts the meeting point, and its node may still refuse the order.
            while !matches!(open_run(&run_id), Ok(Some(run)) if run.status == "running") {
                if closed() {
                    return Ok(None);
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
            let job = begin(&run_id, owner_user_id, dataset_id, service, spec).await?;
            Trainer::Service(job)
                .supervise(
                    || live_view::is_cancel_requested(&run_id) || closed(),
                    || allowed(&db, &run_id),
                    |_| true,
                )
                .await
        };
        let share = match worked.await {
            Ok(Some(_)) => Share::Done,
            Ok(None) => {
                shares().remove(&run_id);
                return;
            }
            // Without this share the whole training is void.
            Err(failure) => {
                if matches!(failure, Failure::Lost(_)) {
                    training::lost(&run_id);
                }
                Share::Failed(format!("{:#}", failure.into_error()))
            }
        };
        // Only while somebody still waits for it.
        if let Some(waiting) = shares().get_mut(&run_id) {
            *waiting = share;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::state::AppState;
    use crate::ml_studio::trainer;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::mpsc;

    const DATA: &[u8] = br#"{"text":"a"}"#;
    const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn spec() -> Spec {
        Spec {
            origin: Origin {
                dataset_sha256: digest(DATA),
                base_model: "org/base".into(),
                base_revision: BASE.into(),
                teacher_model: None,
                teacher_revision: None,
            },
            dataset_kind: "jsonl".into(),
            method: "lora".into(),
            objective: "sft".into(),
            hyperparams: json!({}),
            merge_adapter: false,
            num_gpus: None,
            dist: None,
            output_dir: "out".into(),
        }
    }

    /// The training service of this node. It answers a status with what `status` holds, or like a
    /// restarted one when that is null, and reports the paths it was asked for. A mute one takes the
    /// order without a word.
    fn service(
        health: &'static str,
        status: serde_json::Value,
    ) -> (ServiceRow, mpsc::Receiver<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let state = AppState::for_test();
        state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT INTO services(engine_id,category,display_name,deploy_method,transport,status,
                   endpoint_url) VALUES('ml-training','training','LLM','docker','http_direct',
                   'running',?1)",
                [format!("http://{}", listener.local_addr().unwrap())],
            )
            .unwrap();
        let (seen, requests) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut request_sha256, mut stopped) = (String::new(), false);
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let (mut request, mut length) = (String::new(), 0);
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim().to_ascii_lowercase();
                    if let Some(value) = header.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    if header.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let path = request.split(' ').nth(1).unwrap().to_owned();
                let (code, answer) = match path.as_str() {
                    "/health" => (200, health.to_owned()),
                    "/train" => {
                        let ordered: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(ordered["base_revision"], BASE);
                        request_sha256 = digest(&body);
                        if status["mute"] == true {
                            continue;
                        }
                        (200, json!({"request_sha256":request_sha256}).to_string())
                    }
                    path if path.starts_with("/cancel/") => {
                        stopped = true;
                        (200, "{}".into())
                    }
                    _ if status.is_null() => (404, r#"{"detail":"unknown job"}"#.into()),
                    _ => {
                        let mut answer = status.clone();
                        if stopped {
                            answer["status"] = json!("cancelled");
                        }
                        if answer["request_sha256"].is_null() {
                            answer["request_sha256"] = json!(request_sha256);
                        }
                        (200, answer.to_string())
                    }
                };
                let _ = seen.send(path);
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {code} x\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
        });
        (trainer::find(&state.db, ENGINE).unwrap(), requests)
    }

    const CURRENT: &str = r#"{"engine":"ml-training","contract":2}"#;

    #[tokio::test]
    async fn a_service_that_cannot_confirm_versions_gets_no_data() {
        let (row, requests) = service(r#"{"status":"ok"}"#, json!(null));
        let refused = connect(row).await;
        assert!(matches!(refused, Err(Failure::Refused("service_outdated"))));
        assert_eq!(requests.try_iter().collect::<Vec<_>>(), ["/health"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_counts_only_with_the_data_and_the_commit_it_was_ordered_with() {
        let done = |commit: &str| json!({"status":"succeeded","base_revision":commit});
        for (status, outcome, cancels) in [
            (done(BASE), "succeeded", 0),
            (done(OTHER), ASTRAY, 1),
            (json!({"status":"running","base_revision":OTHER}), ASTRAY, 1),
            (json!({"status":"succeeded"}), ASTRAY, 1),
            (
                json!({"status":"succeeded","base_revision":BASE,"request_sha256":"0"}),
                ASTRAY,
                1,
            ),
            (
                json!({"status":"failed","error":"no such revision"}),
                "LLM training failed: no such revision",
                0,
            ),
            (json!(null), "lost", 1),
            (
                json!({"status":"succeeded","base_revision":BASE,"mute":true}),
                "succeeded",
                0,
            ),
        ] {
            let (row, requests) = service(CURRENT, status);
            let trainer = connect(row).await.ok().unwrap();
            let job = blocking(move || Job::start(trainer, "j", &spec(), DATA))
                .await
                .ok()
                .unwrap();
            let watched = Trainer::Service(job);
            let ended = match watched.supervise(|| false, || Ok(true), |_| true).await {
                Ok(Some(status)) => status.status,
                Ok(None) => "cancelled".into(),
                Err(Failure::Failed(reason)) => reason.to_string(),
                Err(Failure::Lost(_)) => "lost".into(),
                Err(Failure::Refused(rule)) => rule.into(),
            };
            assert_eq!(ended, outcome);
            let asked = requests.try_iter().filter(|path| path == "/cancel/j");
            assert_eq!(asked.count(), cancels, "{outcome}");
        }
    }

    /// What is found in the data ends the training, also where nobody can be told to stop it. A node
    /// out of reach is waited for, but not forever.
    #[tokio::test(start_paused = true)]
    async fn a_finding_ends_a_training_whether_or_not_its_trainer_answers() {
        let found =
            || -> anyhow::Result<bool> { Err(Error::Review("training_copy_confirmed").into()) };
        let (row, requests) = service(CURRENT, json!({"status":"succeeded","base_revision":BASE}));
        let trainer = connect(row).await.ok().unwrap();
        let job = blocking(move || Job::start(trainer, "j", &spec(), DATA))
            .await
            .ok()
            .unwrap();
        let here = Trainer::Service(job);
        let ended = here.supervise(|| false, found, |_| true);
        assert!(matches!(ended.await, Err(Failure::Failed(reason))
            if reason.to_string().contains("training_copy_confirmed")));
        assert!(requests.try_iter().any(|path| path == "/cancel/j"));

        // No mesh runs in a test.
        let away = Trainer::Node {
            node: "n".into(),
            run_id: "away".into(),
            origin: spec().origin,
        };
        let ended = away.supervise(|| false, found, |_| true);
        assert!(matches!(ended.await, Err(Failure::Lost(reason))
            if reason.to_string().contains("training_copy_confirmed")));
        let since = Instant::now();
        let ended = away.supervise(|| false, || Ok(true), |_| true);
        assert!(matches!(ended.await, Err(Failure::Lost(_))));
        assert!(since.elapsed() >= AWAY_LIMIT);
    }

    /// Nobody asks for a status here. The run ends all the same, with one model, or with none when
    /// it could not be checked whether its data may still be used.
    #[tokio::test(start_paused = true)]
    async fn a_run_nobody_looks_at_ends_with_one_checked_model_or_none() {
        let home = tempfile::tempdir().unwrap();
        // The pool is global: whichever test opens it first keeps its file for all the others.
        crate::ml_studio::db::init(&home.path().join("ml_studio.db")).unwrap();
        std::mem::forget(home);
        let unreadable = rusqlite::Connection::open_in_memory().unwrap();
        for (db, run, outcome, models) in [
            (
                AppState::for_test().db.clone(),
                "ft-checked",
                "succeeded",
                1,
            ),
            (
                Arc::new(crate::db::Db::from_connection(unreadable)),
                "ft-unchecked",
                "failed",
                0,
            ),
        ] {
            repository::create_training_run(run, run, "{}", "d").unwrap();
            let (row, _requests) = service(
                CURRENT,
                json!({"status":"succeeded","base_revision":BASE,"step":2,"total_steps":2}),
            );
            let trainer = connect(row).await.ok().unwrap();
            let job = blocking(move || Job::start(trainer, run, &spec(), DATA))
                .await
                .ok()
                .unwrap();
            conclude(&db, Trainer::Service(job), run, "lora", false).await;
            let ended = repository::get_training_run(run).unwrap().unwrap();
            assert_eq!(ended.status, outcome);
            assert_eq!(ended.config_json.contains(UNCHECKED), models == 0);
            // The steps outlive the job of the service, also when it named no loss.
            let told = repository::training_progress(run).unwrap();
            let steps = if models == 1 { (2, Some(2)) } else { (0, None) };
            assert_eq!((told.step, told.total_steps), steps);
            // An answer that comes again finds the run closed.
            assert!(repository::complete_training_run(&db, run, run, "", "", "", "{}").is_err());
            let pool = crate::ml_studio::db::pool().unwrap();
            let kept: i64 = pool
                .read()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM models WHERE project_id=?1",
                    [run],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(kept, models);
        }
    }

    #[test]
    fn data_other_than_approved_is_not_sent() {
        assert!(spec().body("j", DATA).is_ok());
        assert!(spec().body("j", br#"{"text":"b"}"#).is_err());
    }

    /// The container and the native bundle are two copies of one service.
    #[test]
    fn both_copies_of_the_service_are_the_same() {
        assert_eq!(
            include_str!("../../../tentaflow-containers/training/python/ml-training/server.py"),
            include_str!("../../../tentaflow-containers/training/docker/ml-training/server.py"),
        );
    }
}
