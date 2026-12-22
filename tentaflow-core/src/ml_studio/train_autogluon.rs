// ===== File: ml_studio/train_autogluon.rs - AutoGluon HTTP training engine =====
//
// Drugi silnik treningu tabularnego ML Studio: zamiast trenować w procesie
// (silnik Rust w `train_tabular.rs`), wysyła surowy dataset do zewnętrznego
// serwisu HTTP AutoGluon (Python, port 8201) i odpytuje go o wynik. Zwraca
// dokładnie ten sam `TrainOutcome` co silnik Rust, więc warstwa zapisu i
// budowa odpowiedzi w dispatcherze są wspólne dla obu silników.
//
// HTTP idzie przez `ureq` - czysto synchroniczny klient bez własnego runtime
// tokio. Handler `ml_studio_tabular_train` jest synchroniczny, ale wykonuje się
// na workerze tokio (spawn_blocking); `reqwest::blocking` tworzy tam zagnieżdżony
// runtime i panikuje przy jego niszczeniu ("Cannot drop a runtime in a context
// where blocking is not allowed"), trzymając RPC aż do timeoutu. `ureq` blokuje
// tylko bieżący wątek (akceptowalne - ścieżka Rust też liczy synchronicznie).
//
// Every model AutoGluon is about to train is an operation of its own under the run. The service
// announces it and holds it back until Core has recorded it and says so, then reports how it
// ended, a failure and a model there was no time for included. The leaderboard names only those
// that succeeded, so it is never the source of the attempts, only held against them. With every
// answer the service repeats the digest of its data and its version, and without the consent of
// Core it trains nothing: a Core that went away ends the training by itself.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use base64::Engine as _;
use serde::Deserialize;

use super::{
    train_tabular::{LeaderboardEntry, Task, TrainOutcome},
    trainer::{Failure, Service},
};
use crate::compliance::governance::{
    digest,
    training::{service_version, Fit, Training},
    Error,
};
use crate::services_repo::services::ServiceRow;

/// How long the service may stay silent, asked again after every pause, before its training counts
/// as lost. Longer than it waits for news of a job and shorter than a model waits for consent
/// there, so a short outage does not end the training.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
const RETRY_PAUSE: Duration = Duration::from_secs(3);

/// Twardy limit na cały job. Po jego przekroczeniu zatrzymujemy trening w
/// serwisie i zwracamy błąd, żeby handler nie wisiał.
const JOB_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a service told to stop may take to finish the model that is already learning.
const STOP_LIMIT: Duration = Duration::from_secs(60);

/// Budżet czasu treningu przekazywany serwisowi AutoGluon (jego wewnętrzny
/// `time_limit`). Krótszy niż `JOB_TIMEOUT`, bo serwis potrzebuje jeszcze czasu
/// na ewaluację i zbudowanie leaderboardu po wytrenowaniu.
const TIME_LIMIT_SECS: u64 = 180;

/// What `server.py` promises from this number on: it trains only on bytes whose digest it
/// checked, repeats that digest and its version with every status, and lets no model learn
/// before Core admits it. Both sides change together.
const CONTRACT: u32 = 3;

#[derive(Deserialize)]
struct TrainResponse {
    job_id: String,
}

#[derive(Deserialize)]
struct Status {
    revision: u64,
    dataset_sha256: String,
    engine_version: String,
    status: Phase,
    candidates: Vec<Candidate>,
    error: Option<String>,
    result: Option<ResultPayload>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Running,
    Succeeded,
    Failed,
    Stopped,
}

/// One model AutoGluon tries, numbered by its place in the list.
#[derive(Deserialize)]
struct Candidate {
    model: String,
    /// The class that learns and the libraries it uses, each with its version.
    algorithm: String,
    state: State,
    /// The class of the error, without its message, which may quote the data.
    reason: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Waiting,
    Training,
    Completed,
    Failed,
    /// It never learned: there was no time left for it, or the training was stopped.
    Skipped,
}

#[derive(Deserialize)]
struct ResultPayload {
    target_column: String,
    train_rows: usize,
    holdout_rows: usize,
    #[serde(default)]
    class_labels: Vec<String>,
    best_model_name: String,
    #[serde(default)]
    leaderboard: Vec<LeaderboardRow>,
}

#[derive(Deserialize)]
struct LeaderboardRow {
    model_name: String,
    framework: String,
    #[serde(default)]
    accuracy: Option<f64>,
    #[serde(default)]
    f1_macro: Option<f64>,
    #[serde(default)]
    rmse: Option<f64>,
    #[serde(default)]
    r2: Option<f64>,
    #[serde(default)]
    train_secs: f64,
}

/// One training in the service, and what of it the evidence holds so far.
struct Job<'a> {
    service: &'a Service,
    training: &'a Training,
    id: String,
    dataset_sha256: &'a str,
    /// What is known already. The service answers once there is more.
    seen: u64,
    /// The service itself said that it no longer works on the job.
    over: bool,
    /// The model that may be learning now.
    open: Option<Fit>,
    /// How many candidates have ended.
    ended: usize,
    /// The recorded operation of every trained model, by the name AutoGluon gives it.
    operations: HashMap<String, String>,
}

impl Job<'_> {
    fn ask(&mut self) -> Result<Status, Failure> {
        let path = format!("/status/{}?seen={}", self.id, self.seen);
        let status: Status = self.service.get(&path)?;
        self.seen = status.revision;
        self.over = status.status != Phase::Running;
        Ok(status)
    }

    fn news(&mut self) -> Result<Status, Failure> {
        let since = Instant::now();
        loop {
            match self.ask() {
                Err(Failure::Lost(error)) if since.elapsed() < SILENCE_LIMIT => {
                    tracing::warn!(%error, "AutoGluon did not answer");
                    std::thread::sleep(RETRY_PAUSE);
                }
                // A restarted service no longer knows the job.
                Err(failure) => return Err(Failure::Lost(failure.into_error())),
                status => return status,
            }
        }
    }

    /// Brings the evidence up to what the service reports and admits the model that waits. None
    /// can have begun without an open attempt here, let alone ended.
    fn follow(&mut self, candidates: &[Candidate]) -> Result<(), Failure> {
        let unrecorded = |error: Error| Failure::Failed(error.into());
        for (number, candidate) in candidates.iter().enumerate().skip(self.ended) {
            let fit = match (self.open.take(), candidate.state) {
                (Some(fit), _) => fit,
                (None, State::Waiting) => {
                    let version = self.training.version().0;
                    self.training
                        .admit(
                            &format!("AutoGluon/{}", candidate.model),
                            format!("{}, AutoGluon {version}", candidate.algorithm),
                        )
                        .map_err(unrecorded)?
                }
                (None, State::Skipped) => {
                    self.ended += 1;
                    continue;
                }
                (None, _) => {
                    return Err(Failure::Failed(anyhow!(
                        "AutoGluon trained a model without consent"
                    )))
                }
            };
            let outcome = match candidate.state {
                State::Waiting => {
                    self.open = Some(fit);
                    return self.admit(number);
                }
                State::Training => {
                    self.open = Some(fit);
                    return Ok(());
                }
                State::Completed => {
                    self.operations
                        .insert(candidate.model.clone(), fit.operation.clone());
                    "completed"
                }
                State::Failed => {
                    let reason = candidate.reason.as_deref().unwrap_or("unknown");
                    tracing::warn!(model = %candidate.model, reason, "AutoGluon could not train a model");
                    "failed"
                }
                State::Skipped => "cancelled",
            };
            self.ended += 1;
            fit.end(outcome).map_err(unrecorded)?;
        }
        Ok(())
    }

    fn admit(&mut self, number: usize) -> Result<(), Failure> {
        let path = format!("/admit/{}/{number}", self.id);
        match self.service.post::<serde_json::Value>(&path, b"{}") {
            // The next status tells whether it arrived. A model still waiting is admitted again.
            Err(Failure::Lost(error)) => {
                tracing::warn!(%error, "AutoGluon did not confirm the consent");
                self.seen = 0;
                std::thread::sleep(RETRY_PAUSE);
                Ok(())
            }
            answer => answer.map(drop),
        }
    }

    /// Follows the job to its result, one model after another.
    fn supervise(&mut self, target: &str) -> Result<ResultPayload, Failure> {
        let deadline = Instant::now() + JOB_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                let limit = JOB_TIMEOUT.as_secs();
                return Err(Failure::Lost(anyhow!("AutoGluon timed out after {limit}s")));
            }
            let status = self.news()?;
            let own = status.dataset_sha256 == self.dataset_sha256
                && status.engine_version == self.service.version()
                && status
                    .result
                    .as_ref()
                    .is_none_or(|result| result.target_column == target);
            if !own {
                return Err(Failure::Failed(anyhow!(
                    "AutoGluon answered for other data, another version or target"
                )));
            }
            self.follow(&status.candidates)?;
            match (status.status, status.result) {
                (Phase::Running, _) => {}
                (Phase::Succeeded, Some(result)) if self.open.is_none() => return Ok(result),
                (Phase::Succeeded, _) => {
                    return Err(Failure::Failed(anyhow!(
                        "AutoGluon finished without a result for every model"
                    )))
                }
                (Phase::Failed | Phase::Stopped, _) => {
                    let reason = status.error.unwrap_or_else(|| "no reason given".into());
                    return Err(Failure::Failed(anyhow!(
                        "AutoGluon training failed: {reason}"
                    )));
                }
            }
        }
    }

    /// Has the service train nothing more and waits for its word that it has ended, so that a
    /// model still learning gets its true outcome. Without that word nobody knows how it went.
    fn stop(&mut self, failure: Failure) -> Failure {
        let order = format!("/cancel/{}", self.id);
        let deadline = Instant::now() + STOP_LIMIT;
        while Instant::now() < deadline {
            let told = self.service.post::<serde_json::Value>(&order, b"{}");
            let Ok(status) = told.and_then(|_| self.ask()) else {
                break;
            };
            if self.follow(&status.candidates).is_err() {
                break;
            }
            if self.over {
                return Failure::Failed(failure.into_error());
            }
        }
        Failure::Lost(failure.into_error())
    }
}

/// This node's own service, asked who it is. It has been given no data yet.
pub(crate) struct Receiver {
    service: Service,
    source_hash: String,
}

impl Receiver {
    pub(crate) fn connect(row: &ServiceRow) -> Result<Self, Failure> {
        Ok(Self {
            service: Service::connect(row, "autogluon", CONTRACT)?,
            source_hash: row.deployed_source_hash.clone(),
        })
    }

    pub(crate) fn version(&self) -> &str {
        self.service.version()
    }

    /// The service must be the one approved and recorded for this training.
    fn confirm(&self, (version, proof): (&str, &str)) -> Result<(), Failure> {
        let running = match proof {
            "provider" => self.version().to_owned(),
            "sha256" => service_version(self.version(), &self.source_hash),
            _ => return Err(Failure::Refused("model_version_conflict")),
        };
        if matches!(self.version(), "" | "unknown") || !running.eq_ignore_ascii_case(version) {
            return Err(Failure::Refused("model_version_conflict"));
        }
        Ok(())
    }

    /// Trenuje model tabularny przez serwis. `raw_data` to surowe bajty datasetu
    /// (CSV/XLSX) w oryginalnym formacie - te same, które `training` przypiął jako
    /// wejście - a `filename` niesie rozszerzenie, po którym serwis rozpoznaje
    /// parser. Zwraca `TrainOutcome` zmapowany z leaderboardu serwisu.
    pub(crate) fn train(
        &self,
        training: &Training,
        raw_data: &[u8],
        filename: &str,
        target_col: &str,
        task: Task,
    ) -> Result<TrainOutcome, Failure> {
        self.confirm(training.version())?;

        let sha256 = digest(raw_data);
        let dataset_b64 = base64::engine::general_purpose::STANDARD.encode(raw_data);
        let train_body = serde_json::json!({
            "dataset_b64": dataset_b64,
            "dataset_sha256": sha256,
            "filename": filename,
            "target_column": target_col,
            "task": task.slug(),
            "time_limit_secs": TIME_LIMIT_SECS,
        })
        .to_string();

        let accepted: TrainResponse = self.service.post("/train_tabular", train_body.as_bytes())?;
        let mut job = Job {
            service: &self.service,
            training,
            id: accepted.job_id,
            dataset_sha256: &sha256,
            seen: 0,
            over: false,
            open: None,
            ended: 0,
            operations: HashMap::new(),
        };
        let result = match job.supervise(target_col) {
            Err(failure) if !job.over => Err(job.stop(failure)),
            result => result,
        };
        if let Some(fit) = job.open.take() {
            fit.end("unknown")
                .map_err(|error| Failure::Lost(error.into()))?;
        }
        map_result(task, &job.operations, result?)
    }
}

/// Mapuje payload serwisu na wspólny `TrainOutcome`. AutoGluon nie zwraca listy
/// cech ani krzywej straty, więc `feature_names`/`best_loss_curve` zostają puste
/// - warstwa zapisu i odpowiedzi to toleruje (puste = brak danych do wykresu).
/// Every ranked model must be one the evidence holds as trained.
fn map_result(
    task: Task,
    operations: &HashMap<String, String>,
    result: ResultPayload,
) -> Result<TrainOutcome, Failure> {
    let leaderboard = result
        .leaderboard
        .into_iter()
        .map(|row| {
            let operation_id = operations.get(&row.model_name).cloned().ok_or_else(|| {
                Failure::Failed(anyhow!("AutoGluon ranked a model it had not trained"))
            })?;
            Ok(LeaderboardEntry {
                operation_id,
                model_name: row.model_name,
                framework: row.framework,
                accuracy: row.accuracy,
                f1_macro: row.f1_macro,
                rmse: row.rmse,
                r2: row.r2,
                train_secs: row.train_secs,
            })
        })
        .collect::<Result<_, Failure>>()?;

    Ok(TrainOutcome {
        task,
        target_column: result.target_column,
        feature_names: Vec::new(),
        train_rows: result.train_rows,
        holdout_rows: result.holdout_rows,
        class_labels: result.class_labels,
        leaderboard,
        best_model_name: result.best_model_name,
        best_loss_curve: Vec::new(),
    })
}
