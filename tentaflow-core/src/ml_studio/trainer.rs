// ===== File: ml_studio/trainer.rs - this node's own training services: who gets the data and what an answer proves =====

use std::time::Duration;

use anyhow::{anyhow, Context};
use serde::{de::DeserializeOwned, Deserialize};

use crate::compliance::governance::Error;
use crate::db::DbPool;
use crate::services::runtime::protection::local_endpoint;
use crate::services_repo::services::{list_by_category, DeployMethod, ServiceRow};

/// One request, not the training: jobs run on their own and are asked about.
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);

/// How a run ended without a model.
pub(crate) enum Failure {
    /// Stopped before any data left this process, by the data protection rule of this name.
    Refused(&'static str),
    /// Nothing was trained, or the service itself reported a failure.
    Failed(anyhow::Error),
    /// The service was given the data and its answer is missing: it may still be training.
    Lost(anyhow::Error),
}

impl Failure {
    pub(crate) fn into_error(self) -> anyhow::Error {
        match self {
            Failure::Refused(rule) => Error::Review(rule).into(),
            Failure::Failed(error) | Failure::Lost(error) => error,
        }
    }
}

/// Services from before the numbering leave these out.
#[derive(Deserialize)]
struct Health {
    #[serde(default)]
    engine: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    contract: u32,
}

#[derive(Deserialize)]
struct Refusal {
    detail: String,
}

/// A service that said who it is. It has been given no data yet.
#[derive(Clone)]
pub(crate) struct Service {
    http: ureq::Agent,
    base: String,
    version: String,
}

/// The running service of an engine on this node.
pub(crate) fn find(db: &DbPool, engine: &str) -> anyhow::Result<ServiceRow> {
    let conn = db.read().map_err(|_| anyhow!("core db read"))?;
    list_by_category(&conn, "training", Some(engine))?
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Serwis {engine} niedostępny - uruchom go w Serwisach"))
}

impl Service {
    /// What a service says about itself counts only because this node started it, so an address
    /// outside the node is refused without being asked. `contract` is the number under which
    /// `server.py` promises to confirm what it trained on; both sides change together.
    pub(crate) fn connect(row: &ServiceRow, engine: &str, contract: u32) -> Result<Self, Failure> {
        let base = row
            .endpoint_url
            .as_deref()
            .ok_or_else(|| Failure::Failed(anyhow!("serwis {engine} bez endpointu")))?
            .trim_end_matches('/');
        if row.deploy_method == DeployMethod::External || !local_endpoint(base) {
            return Err(Failure::Refused("local_only"));
        }
        let mut service = Self {
            http: ureq::Agent::config_builder()
                .timeout_global(Some(HTTP_TIMEOUT))
                // A proxy from the environment or a redirect would carry the dataset past the
                // receiver that was checked.
                .proxy(None)
                .max_redirects(0)
                // The body of a refusal says why.
                .http_status_as_error(false)
                .build()
                .into(),
            base: base.to_owned(),
            version: String::new(),
        };
        let health: Health = service
            .get("/health")
            .map_err(|failure| Failure::Failed(failure.into_error()))?;
        if health.contract != contract {
            return Err(Failure::Refused("service_outdated"));
        }
        if health.engine != engine {
            return Err(Failure::Refused("model_version_conflict"));
        }
        service.version = health.version;
        Ok(service)
    }

    /// For work that runs in the background and has no request to take the database from.
    pub(crate) fn open(engine: &str, contract: u32) -> Result<Self, Failure> {
        let row = crate::db::global_pool()
            .ok_or_else(|| anyhow!("core service registry unavailable"))
            .and_then(|db| find(&db, engine))
            .map_err(Failure::Failed)?;
        Self::connect(&row, engine, contract)
    }

    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    pub(crate) fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Failure> {
        let url = format!("{}{}", self.base, path);
        let answer = self.http.get(&url).call();
        read("GET", &url, answer)
    }

    pub(crate) fn post<T: DeserializeOwned>(&self, path: &str, body: &[u8]) -> Result<T, Failure> {
        let url = format!("{}{}", self.base, path);
        let request = self.http.post(&url).content_type("application/json");
        read("POST", &url, request.send(body))
    }
}

/// Only an answer proves that the service did not take a request.
fn read<T: DeserializeOwned>(
    method: &str,
    url: &str,
    answer: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<T, Failure> {
    let mut answer = answer
        .with_context(|| format!("{method} {url}"))
        .map_err(Failure::Lost)?;
    let status = answer.status();
    if !status.is_success() {
        let said = answer.body_mut().read_json::<Refusal>();
        let reason = said.map_or_else(|_| status.to_string(), |said| said.detail);
        return Err(Failure::Failed(anyhow!(
            "{method} {url} failed ({}): {reason}",
            status.as_u16()
        )));
    }
    answer
        .body_mut()
        .read_json()
        .with_context(|| format!("{method} {url}: unreadable answer"))
        .map_err(Failure::Lost)
}
