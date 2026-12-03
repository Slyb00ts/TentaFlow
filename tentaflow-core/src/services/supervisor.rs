// ============ File: services/supervisor.rs - health probe + restart loop for services ============
//
// The supervisor watches every row in `services` whose status is one of
// {running, degraded, starting} and applies a per-transport health probe at a
// configurable cadence. On `Failed`, exponential backoff is applied before
// `services::deploy::respawn` is invoked to bring the runtime back; on
// `Degraded` the row is annotated but no restart is triggered (transient
// upstream blip). Repeated failures past `max_restart_attempts` mark the row
// `failed` permanently.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;

use crate::db::repository;
use crate::db::DbPool;
use crate::services::deploy::{self, RuntimeHandle};
use crate::services::handles_cache::{
    build_handle, spawn_quic_reconnect_loop, BackendHandle, LiveHandlesCache,
};
use crate::services::mesh_registry::MeshServicesRegistry;
use crate::services::ports::PortAllocator;
use crate::services::snapshot_builder;
use crate::services::transport::Transport;
use crate::services_repo::services::{self as services_repo, ServiceRow, ServiceStatus};

// ----- Public types ---------------------------------------------------------

/// Aggregate health classification produced by [`check_health`]. Mirrors the
/// three persisted states the DB cares about: ok (green), degraded (yellow),
/// failed (red).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthStatus {
    Ok,
    Degraded(String),
    Failed(String),
}

/// Probe consulted by the supervisor for `Embedded` transports. Embedded
/// engines run inside the host process, so failures surface as runtime errors
/// from the inference manager rather than a separate health endpoint.
#[async_trait::async_trait]
pub trait EmbeddedHealthProbe: Send + Sync {
    async fn probe(&self, engine_id: &str) -> HealthStatus;
}

/// Default probe assuming the embedded engine is healthy. Used when the
/// inference manager doesn't expose a per-engine health accessor; supervisor
/// detects failures through inference errors instead.
pub struct DefaultEmbeddedProbe;

#[async_trait::async_trait]
impl EmbeddedHealthProbe for DefaultEmbeddedProbe {
    async fn probe(&self, _engine_id: &str) -> HealthStatus {
        HealthStatus::Ok
    }
}

/// Snapshot of the supervised fleet, refreshed once per loop iteration. Wired
/// into the watch channel so consumers (router in Phase 5) can subscribe
/// without polling the DB.
#[derive(Debug, Clone, Default)]
pub struct ServicesSnapshot {
    pub services: Vec<ServiceEntry>,
    pub models_by_name: HashMap<String, i64>,
    pub services_by_id: HashMap<i64, usize>,
    pub generated_at_unix_ms: u128,
}

impl ServicesSnapshot {
    /// Returns the first service hosting `model_name`. Snapshot is rebuilt by
    /// the supervisor on every health-tick; callers should re-borrow the
    /// `watch::Receiver` per request to pick up restarts/redeploys.
    pub fn find_service_for_model(&self, model_name: &str) -> Option<&ServiceEntry> {
        let service_id = self.models_by_name.get(model_name)?;
        let idx = *self.services_by_id.get(service_id)?;
        self.services.get(idx)
    }

    /// Returns every service hosting `model_name`. Used by the load balancer
    /// to weighted-pick across replicas of the same model.
    pub fn find_services_for_model(&self, model_name: &str) -> Vec<&ServiceEntry> {
        self.services
            .iter()
            .filter(|s| {
                s.models
                    .iter()
                    .any(|m| m.model_name == model_name || s.engine_id == model_name)
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct ServiceEntry {
    pub id: i64,
    pub engine_id: String,
    pub category: String,
    pub display_name: String,
    pub deploy_method: crate::services_repo::services::DeployMethod,
    pub transport: Transport,
    pub status: ServiceStatus,
    pub pinned: bool,
    pub paused: bool,
    pub endpoint_url: Option<String>,
    pub runtime_pid: Option<i32>,
    pub runtime_port: Option<u16>,
    pub sidecar_quic_port: Option<u16>,
    pub models: Vec<ModelEntry>,
    /// `timeout_ms` of `services.config_json` (default 30000), materialised at
    /// snapshot build time so the routing path never re-parses it. For a live
    /// handle this is how long a request waits for a free slot of
    /// `max_concurrent` before it fails with `CoreError::BackendBusy`; the
    /// request timeout itself is separate (`INFERENCE_TIMEOUT_MS` of the handle).
    /// Only a client built straight from the entry
    /// (`transport_client::entry_to_backend_client`) uses it as a request timeout.
    pub timeout_ms: u64,
    /// `max_concurrent` of `services.config_json`: the most requests in flight
    /// to this service on this node, enforced by `services::limiter`. `None`
    /// (key absent, or 0) means no limit. It also sizes the idle connection
    /// pool of the HTTP client, where the absent value reads as 16.
    pub max_concurrent: Option<u32>,
    /// Weight for weighted random load balancing across replicas. Default 100.
    pub weight: u32,
    /// Optional alias the engine prefers for this model (e.g. ollama maps
    /// `llama3.1` → `llama3.1:8b-instruct-q4_0`).
    pub model_name_override: Option<String>,
    /// Verbatim string-typed entries from `services.config_json`. The
    /// transport client glue reads `api_key`, `api_key_env`, `request_format`,
    /// `custom_endpoint`, `custom_headers_json`, plus any other string-valued
    /// top-level keys, when materialising a legacy `ServiceBackend` for
    /// `BackendClient::new`. Numeric / object / array values are excluded.
    pub extra_config: HashMap<String, String>,
    /// Krótki opis aktualnej fazy startu (np. "warming up - alive 30s,
    /// waiting for /v1/models"). Aktualizowany przez supervisor heartbeat
    /// w detached deploy task. GUI snapshot pokazuje obok statusu -
    /// klient widzi PROGRES startu zamiast tylko "Starting" przez
    /// minuty. NULL gdy serwis Running albo nie ma nic do raportowania.
    pub progress_message: Option<String>,
    /// Ostatni błąd zdrowia (failed health probe, pinned auto-start
    /// failure). Przekazywany 1:1 z `services.health_last_err`.
    pub health_last_err: Option<String>,
    /// Hash drzewa źródeł bundla z momentu deployu (`services.deployed_source_hash`).
    /// Snapshot porównuje go z aktualnym hashem manifestu, by wystawić
    /// `update_available`. Pusty dla embedded/external i zdalnych serwisów mesh.
    pub deployed_source_hash: String,
}

#[derive(Debug, Clone)]
pub struct ModelEntry {
    pub id: i64,
    pub model_name: String,
    pub display_name: Option<String>,
    pub is_default: bool,
}

// ----- Errors ---------------------------------------------------------------

#[derive(thiserror::Error, Debug)]
pub enum SupervisorError {
    #[error("db error: {0}")]
    Database(String),
    #[error("config: {0}")]
    Config(String),
}

impl From<anyhow::Error> for SupervisorError {
    fn from(e: anyhow::Error) -> Self {
        SupervisorError::Database(format!("{:#}", e))
    }
}

// ----- Restart bookkeeping --------------------------------------------------

/// Consecutive failed health probes tolerated before the supervisor treats an
/// engine as down and respawns it. A single slow request used to be enough: an
/// engine whose `/health` stalled for one probe (e.g. a multi-second inference
/// briefly occupying its event loop, or any transient blip) was killed and
/// respawned MID-REQUEST. Requiring several consecutive failures rides out those
/// blips; a genuinely dead engine still fails every probe and is respawned after
/// `threshold * health_check_interval`.
const HEALTH_FAILURE_THRESHOLD: u32 = 3;

#[derive(Debug, Clone)]
struct RestartState {
    attempts: u32,
    next_backoff: Duration,
    last_attempt: Option<Instant>,
    /// Failed probes since the last `Ok`. Reset by `clear_restart_state` on Ok.
    consecutive_failures: u32,
}

impl RestartState {
    fn new(initial_backoff: Duration) -> Self {
        Self {
            attempts: 0,
            next_backoff: initial_backoff,
            last_attempt: None,
            consecutive_failures: 0,
        }
    }

    fn ready(&self) -> bool {
        match self.last_attempt {
            None => true,
            Some(t) => t.elapsed() >= self.next_backoff,
        }
    }

    fn record_attempt(&mut self, max_backoff: Duration) {
        self.attempts = self.attempts.saturating_add(1);
        self.last_attempt = Some(Instant::now());
        self.next_backoff = (self.next_backoff.saturating_mul(2)).min(max_backoff);
    }
}

// ----- Supervisor -----------------------------------------------------------

pub struct Supervisor {
    interval: Duration,
    max_restart_attempts: u32,
    restart_backoff_max: Duration,
    initial_backoff: Duration,
    db: DbPool,
    ports: Arc<PortAllocator>,
    /// Szyfr `settings` - `respawn()` rozwiazuje przez niego HF_TOKEN tego noda
    /// dla auto-restartu gated-repo (vLLM/Bielik). Token nigdy nie jest w
    /// config_json.
    settings_cipher: Arc<crate::crypto::SettingsCipher>,
    snapshot_tx: watch::Sender<Arc<ServicesSnapshot>>,
    restart_state: Arc<Mutex<HashMap<i64, RestartState>>>,
    embedded_probe: Option<Arc<dyn EmbeddedHealthProbe>>,
    health_timeout: Duration,
    /// Set on process shutdown so the (intentionally leaked) health loop stops
    /// respawning services. Without it, `stop_all_supervised` kills an engine
    /// and the still-running loop immediately sees it `Failed` and respawns it -
    /// the respawn then orphans when the process exits. Checked at the top of
    /// the loop AND right before any restart in `apply_health`.
    shutdown: Arc<AtomicBool>,
    /// Local node id stamped on `ServiceInfo` records published into the mesh
    /// services registry. Set via `Supervisor::new`.
    local_node_id: String,
    /// In-memory registry of services advertised by every reachable node
    /// (local + remote). The supervisor owns the local entry and republishes
    /// it on every tick from `snapshot_builder::build_local_snapshot`.
    mesh_registry: Arc<MeshServicesRegistry>,
    /// Lock-free cache of live runtime handles (HTTP / QUIC / Embedded). The
    /// supervisor diffs DB state against this map every tick: new rows get a
    /// fresh `BackendHandle` (and a QUIC reconnect task when applicable),
    /// vanished rows have their handle shut down and dropped.
    live_handles: Arc<LiveHandlesCache>,
    /// Per-handle reconnect tasks spawned for `Transport::SidecarQuic`. Keyed
    /// by `(node_id, service_id)` so the supervisor can abort the right task
    /// when a row is removed from the snapshot. Sole producer.
    reconnect_tasks: Arc<Mutex<HashMap<(String, i64), JoinHandle<()>>>>,
    /// Optional catalog provider; when set, every successful
    /// `reconcile_handles` tick triggers a rebuild so deploy / undeploy /
    /// peer announce/disconnect propagate to `/v1/models` without an
    /// explicit alias mutation.
    catalog_provider: Option<Arc<crate::services::catalog::CatalogProvider>>,
    /// Optional STT runtime. Reconcile registers one backend per local STT
    /// service row (`SttBackend::Http` for python-bundle wrappers such as
    /// qwen-asr/parakeet, `SttBackend::Embedded` for the in-process engine) -
    /// `SttRuntime` dispatches only to registered rows.
    stt_runtime: Option<Arc<crate::services::stt::SttRuntime>>,
    /// When the context windows of each external service were last read from
    /// its model list (`EXTERNAL_WINDOW_REFRESH`).
    windows_read_at: Arc<std::sync::Mutex<HashMap<i64, Instant>>>,
}

/// How often a reachable external service's model list is re-read for the
/// context windows it states. A server restarted with another
/// `--max-model-len` is noticed within this time; reading it on every health
/// tick would download a cloud provider's whole catalog every few seconds.
const EXTERNAL_WINDOW_REFRESH: Duration = Duration::from_secs(600);

impl Supervisor {
    /// Builds a supervisor from runtime config plus the shared DB / port allocator.
    /// Returns the supervisor itself and a `watch::Receiver` for the snapshot -
    /// the receiver can be passed to consumers that want push notifications when
    /// the fleet changes.
    pub fn new(
        config: &crate::config::ServicesRuntimeConfig,
        db: DbPool,
        ports: Arc<PortAllocator>,
        settings_cipher: Arc<crate::crypto::SettingsCipher>,
        local_node_id: String,
        mesh_registry: Arc<MeshServicesRegistry>,
        live_handles: Arc<LiveHandlesCache>,
    ) -> (Self, watch::Receiver<Arc<ServicesSnapshot>>) {
        let (tx, rx) = watch::channel(Arc::new(ServicesSnapshot::default()));
        let initial = Duration::from_secs(1);
        let supervisor = Self {
            interval: Duration::from_millis(config.health_check_interval_ms.max(100)),
            max_restart_attempts: config.max_restart_attempts,
            restart_backoff_max: Duration::from_millis(config.restart_backoff_max_ms.max(1_000)),
            initial_backoff: initial,
            db,
            ports,
            settings_cipher,
            snapshot_tx: tx,
            restart_state: Arc::new(Mutex::new(HashMap::new())),
            embedded_probe: None,
            health_timeout: Duration::from_secs(3),
            shutdown: Arc::new(AtomicBool::new(false)),
            local_node_id,
            mesh_registry,
            live_handles,
            reconnect_tasks: Arc::new(Mutex::new(HashMap::new())),
            catalog_provider: None,
            // Shared singleton zgodny z router/handler/executor/flow_engine.
            // reconcile uzywa go do rejestrowania HTTP backendow STT services
            // (qwen-asr/parakeet python-bundle).
            stt_runtime: Some(crate::services::stt::shared_stt_runtime()),
            windows_read_at: Arc::new(std::sync::Mutex::new(HashMap::new())),
        };
        (supervisor, rx)
    }

    /// Optional: inject the embedded engine probe (Phase 5 hook). Without this
    /// the supervisor treats every embedded service as healthy.
    pub fn with_embedded_probe(mut self, probe: Arc<dyn EmbeddedHealthProbe>) -> Self {
        self.embedded_probe = Some(probe);
        self
    }

    /// Inject the public catalog provider so the supervisor can rebuild it
    /// after every reconcile tick. Without this hook the catalog only
    /// refreshes on alias mutation / start-up, which means deploys and
    /// remote announcements take an alias change to become visible on
    /// `/v1/models`. Optional - the supervisor degrades gracefully if no
    /// provider is attached (older tests / harnesses without the catalog).
    pub fn with_catalog_provider(
        mut self,
        provider: Arc<crate::services::catalog::CatalogProvider>,
    ) -> Self {
        self.catalog_provider = Some(provider);
        self
    }

    /// Synchronous first tick - runs at startup before the router is online so
    /// the initial snapshot is non-empty. PID liveness is consulted before any
    /// probe; a stale row is marked `failed` (the loop will respawn it).
    pub async fn run_first_tick(&self) -> Result<(), SupervisorError> {
        // `list_supervised` covers running/degraded/starting only, so a row left
        // in `deploying` by a Core restart mid-deploy is invisible to every later
        // tick: no process runs, no probe touches it, and the UI shows a deploy
        // that never ends. At boot no deploy can legitimately be in flight yet,
        // so every such row is a leftover and gets the honest terminal state.
        if let Err(e) = self.fail_interrupted_deploys().await {
            tracing::warn!("supervisor: fail_interrupted_deploys failed: {}", e);
        }

        let services = self.read_supervised().await?;

        for svc in &services {
            if svc.paused {
                continue;
            }
            // Czlonek distributed-deploymentu: zdrowie mierzy koordynator klastra
            // (endpoint heada), nie lokalny probe. Worker jest headless (bez
            // endpointu i bez wierszy modeli), wiec lokalna sonda ZAWSZE oznaczy
            // go Failed/AWARIA mimo ze klaster serwuje - pomijamy w calosci.
            if crate::services::deploy::distributed::service_is_distributed_member(&svc.config_json)
            {
                continue;
            }
            // PID-reuse defence runs only for transports that actually own a process.
            if let Some(pid) = svc.runtime_pid {
                let needs_pid_check = matches!(
                    svc.transport,
                    Transport::HttpDirect | Transport::SidecarQuic
                );
                if needs_pid_check
                    && !crate::services::lifecycle::pid_alive_with_cmdline_marker(
                        pid as i32,
                        &svc.engine_id,
                    )
                {
                    let msg = format!("pid {} no longer alive at startup", pid);
                    self.mark_health(svc.id, false, Some(&msg)).await;
                    self.mark_status(svc.id, ServiceStatus::Failed, Some(&msg))
                        .await;
                    continue;
                }
            }

            let health = self.health_of(svc).await;
            self.apply_health(svc, health, /*allow_restart=*/ false)
                .await;
        }

        // Auto-start pinned services that are stopped/failed and not paused.
        // Pinned auto-respawn is intentionally limited to the boot tick: the
        // run loop never re-pins a service the supervisor's own restart-loop
        // gave up on, so the user must press Start manually after a permanent
        // failure. Health-check restart logic in run_loop handles the
        // already-up-but-then-crashed case via its own backoff state.
        // Reload Core-owned model state and agent gateways before pinned auto-start
        // can select the same rows; detached reload marks its targets Starting.
        if let Err(e) = self.reload_process_state_on_boot(&services).await {
            tracing::warn!("supervisor: reload_process_state_on_boot failed: {}", e);
        }

        // Materialize the auto-managed `onnx-cv` service row from the
        // `vision_models` registry (dynamic camera-CV models). Idempotent;
        // the reconcile handlers keep it fresh after boot.
        {
            let db = self.db.clone();
            if let Err(e) = tokio::task::spawn_blocking(move || {
                crate::services::onnx_cv_service::reconcile(&db)
            })
            .await
            .map_err(|e| SupervisorError::Database(format!("join: {e}")))?
            {
                tracing::warn!("supervisor: onnx-cv reconcile failed: {e:#}");
            }
        }

        if let Err(e) = self.auto_start_pinned().await {
            tracing::warn!("supervisor: auto_start_pinned failed: {}", e);
        }

        // Mesh registry + live handles reconcile before the V2 snapshot so
        // call sites that pull handles via `live_handles.get_for_model` see a
        // populated cache as soon as the watcher fires.
        self.reconcile_handles().await;

        let snapshot = self.build_snapshot().await?;
        let _ = self.snapshot_tx.send(Arc::new(snapshot));
        Ok(())
    }

    /// Marks every `deploying` row as failed. Run once, at the top of the boot
    /// tick - see the call site for why such a row can only be a leftover.
    async fn fail_interrupted_deploys(&self) -> Result<(), SupervisorError> {
        let db = self.db.clone();
        let stale: Vec<i64> = tokio::task::spawn_blocking(move || {
            let conn = db
                .read()
                .map_err(|e| SupervisorError::Database(format!("db read: {}", e)))?;
            let rows = services_repo::list_all(&conn)
                .map_err(|e| SupervisorError::Database(e.to_string()))?;
            Ok::<_, SupervisorError>(
                rows.into_iter()
                    .filter(|r| r.status == ServiceStatus::Deploying)
                    .map(|r| r.id)
                    .collect(),
            )
        })
        .await
        .map_err(|e| SupervisorError::Database(format!("join: {}", e)))??;
        for id in stale {
            tracing::warn!(
                "supervisor: service {} still 'deploying' at boot - deploy was interrupted",
                id
            );
            self.mark_status(
                id,
                ServiceStatus::Failed,
                Some("deploy interrupted by core restart"),
            )
            .await;
        }
        Ok(())
    }

    /// Iterates pinned services and re-launches every one that is stopped /
    /// failed and not paused. Used exclusively by `run_first_tick`.
    ///
    /// Non-blocking: każdy pinned service deploy::respawn idzie do osobnego
    /// detached `tokio::spawn` task'a. `run_first_tick` (i tym samym
    /// `main.rs::Wszystkie serwery uruchomione`) nie czeka na deploy
    /// pythonowych bundli (vLLM ~140s, qwen-asr ~6s). Status w DB jest
    /// `Starting` od razu po spawn'ie, GUI/snapshot zobaczy `Running` po
    /// najbliższym health-check tick'u (default 2s). Przy fail status jest
    /// `Failed` z error message - zgodnie z zamiarem "po porażce user
    /// musi nacisnąć Start manualnie" (komentarz w `run_first_tick`).
    async fn auto_start_pinned(&self) -> Result<(), SupervisorError> {
        let db = self.db.clone();
        let pinned =
            tokio::task::spawn_blocking(move || -> Result<Vec<ServiceRow>, SupervisorError> {
                let conn = db
                    .read()
                    .map_err(|e| SupervisorError::Database(format!("db read: {}", e)))?;
                services_repo::list_pinned(&conn)
                    .map_err(|e| SupervisorError::Database(e.to_string()))
            })
            .await
            .map_err(|e| SupervisorError::Database(format!("join: {}", e)))??;

        for svc in pinned {
            if svc.paused {
                tracing::debug!(
                    "supervisor: skipping pinned but paused service {} ({})",
                    svc.id,
                    svc.engine_id
                );
                continue;
            }
            if !matches!(
                svc.status,
                ServiceStatus::Stopped | ServiceStatus::Failed | ServiceStatus::Interrupted
            ) {
                continue;
            }
            tracing::info!(
                "supervisor: auto-starting pinned service {} ({}) [detached]",
                svc.id,
                svc.engine_id
            );
            self.spawn_detached_respawn(&svc, "pinned auto-start").await;
        }
        Ok(())
    }

    /// Embedded model state belongs to Core: it lives in this process, so a
    /// restart loses it and a pinned engine must reload before it can serve.
    async fn reload_process_state_on_boot(&self, services: &[ServiceRow]) -> Result<(), SupervisorError> {
        for svc in services {
            if svc.paused || svc.transport != Transport::Embedded || !svc.pinned {
                continue;
            }
            if !matches!(svc.status, ServiceStatus::Running | ServiceStatus::Degraded | ServiceStatus::Starting | ServiceStatus::Deploying) {
                continue;
            }
            self.spawn_detached_respawn(svc, "Core-owned state boot-reload").await;
        }
        Ok(())
    }

    /// Marks the service `Starting` and launches a detached task that re-runs
    /// the deploy (process spawn or in-process model load), then flips the DB
    /// row to `Running` / `Failed`. Shared by pinned auto-start and Core-owned
    /// state boot-reload; `label` prefixes log + error messages.
    async fn spawn_detached_respawn(&self, svc: &ServiceRow, label: &'static str) {
        // Czlonek distributed-deploymentu (cluster TP): respawn przez zwykly
        // pipeline odtwarza SAM kontener (`sleep infinity` na headzie), gubiac
        // `vllm serve` odpalony przez koordynatora w P5 - czyli zabija zywy
        // klaster. Cyklem zycia czlonkow zarzadza WYLACZNIE cluster deploy/stop.
        if crate::services::deploy::distributed::service_is_distributed_member(&svc.config_json) {
            tracing::warn!(
                service_id = svc.id,
                engine = %svc.engine_id,
                label,
                "supervisor: pomijam respawn czlonka distributed-deploymentu (zarzadza nim cluster deploy)"
            );
            return;
        }
        self.mark_status(svc.id, ServiceStatus::Starting, None)
            .await;

        let svc_id = svc.id;
        let engine_id = svc.engine_id.clone();
        let deploy_method = svc.deploy_method;
        let config_json = svc.config_json.clone();
        let preserved_port = svc.runtime_port;
        let db_for_task = self.db.clone();
        let ports_for_task = self.ports.clone();
        let settings_cipher_for_task = self.settings_cipher.clone();

        tokio::spawn(async move {
            // Heartbeat progress: co 5s update progress_message
            // ("warming up - alive Xs") zeby GUI snapshot pokazywal
            // user'owi PROGRES startu (cold start vLLM ~3 min).
            // tokio::select! z deploy::respawn() future i interval
            // tick - pierwszy deploy result wins, interval jest
            // anulowany.
            update_progress_detached(&db_for_task, svc_id, Some("starting - bootstrap+spawn"))
                .await;
            let respawn_fut = deploy::respawn(
                &engine_id,
                deploy_method,
                &config_json,
                ports_for_task,
                &db_for_task,
                &settings_cipher_for_task,
                preserved_port,
            );
            tokio::pin!(respawn_fut);
            let started = std::time::Instant::now();
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            tick.tick().await; // skip immediate first tick
            let outcome: Result<deploy::RuntimeHandle, deploy::DeployError> = loop {
                tokio::select! {
                    biased;
                    res = &mut respawn_fut => break res,
                    _ = tick.tick() => {
                        let secs = started.elapsed().as_secs();
                        update_progress_detached(
                            &db_for_task,
                            svc_id,
                            Some(&format!("warming up - alive {}s, waiting for ready", secs)),
                        )
                        .await;
                    }
                }
            };
            match outcome {
                Ok(handle) => {
                    if let Err(e) = update_runtime_detached(&db_for_task, svc_id, &handle).await {
                        tracing::warn!(
                            "supervisor: write_runtime failed for {} {} ({}): {}",
                            label,
                            svc_id,
                            engine_id,
                            e
                        );
                    }
                    update_status_detached(&db_for_task, svc_id, ServiceStatus::Running, None)
                        .await;
                    update_progress_detached(&db_for_task, svc_id, None).await;
                    tracing::info!(
                        "supervisor: {} service {} ({}) up after detached deploy ({}s)",
                        label,
                        svc_id,
                        engine_id,
                        started.elapsed().as_secs()
                    );
                }
                Err(e) => {
                    let msg = format!("{}: {:#}", label, e);
                    tracing::warn!(
                        "supervisor: {} failed for {} ({}): {:#}",
                        label,
                        svc_id,
                        engine_id,
                        e
                    );
                    update_status_detached(&db_for_task, svc_id, ServiceStatus::Failed, Some(&msg))
                        .await;
                    clear_runtime_detached(&db_for_task, svc_id).await;
                    update_progress_detached(
                        &db_for_task,
                        svc_id,
                        Some(&format!("failed after {}s", started.elapsed().as_secs())),
                    )
                    .await;
                }
            }
        });
    }

    /// Shared shutdown flag. Capture this BEFORE `spawn()` (which consumes
    /// `self`) and set it on process shutdown - before `stop_all_supervised` -
    /// so the health loop stops respawning the engines being torn down.
    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.shutdown.clone()
    }

    /// Spawns the detached supervisor loop. The returned handle joins to `()`
    /// when the channel is dropped; in production we leak it intentionally.
    pub fn spawn(self) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            self.run_loop().await;
        })
    }

    async fn run_loop(self) {
        loop {
            tokio::time::sleep(self.interval).await;

            // Stop the moment shutdown begins so we never respawn an engine that
            // `stop_all_supervised` is tearing down (would orphan on exit).
            if self.shutdown.load(Ordering::Relaxed) {
                return;
            }

            // Keep the auto-managed `onnx-cv` service row in sync with the
            // `vision_models` registry every tick - this is how rows applied by
            // MESH SYNC become advertised without a reboot (the materializer
            // cannot reach the service layer; the tick republished snapshot +
            // registry callback rebuilds the catalog right below). Idempotent
            // and write-free when nothing changed.
            {
                let db = self.db.clone();
                match tokio::task::spawn_blocking(move || {
                    crate::services::onnx_cv_service::reconcile(&db)
                })
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => tracing::warn!("supervisor: onnx-cv reconcile failed: {e:#}"),
                    Err(e) => tracing::warn!("supervisor: onnx-cv reconcile join: {e}"),
                }
            }

            let services = match self.read_supervised().await {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("supervisor: list_supervised failed: {}", e);
                    continue;
                }
            };

            for svc in &services {
                // Paused services are observation-frozen: skip the probe entirely
                // so we neither flip status nor count restart attempts. The user
                // controls the runtime state directly through the pin/pause API.
                if svc.paused {
                    continue;
                }
                // Czlonek distributed-deploymentu - patrz run_first_tick: zdrowie
                // klastra mierzy koordynator, lokalna sonda daje falszywe Failed.
                if crate::services::deploy::distributed::service_is_distributed_member(
                    &svc.config_json,
                ) {
                    continue;
                }
                // Status=Starting/Deploying znaczy ze deploy task wciaz pracuje
                // (vLLM cold-start ~3 min). Endpoint_url jest NULL do momentu
                // gdy `write_runtime` zapisze go po sukcesie deploy. Bez tego
                // skipa health probe widzi NULL endpoint_url → Failed →
                // run_loop wola deploy::respawn rownoczesnie z trwajacym
                // deployem → dwie instancje walcza o ten sam port. Failed /
                // Interrupted / Stopped obsluguje auto-start pinned, a nie
                // health probe.
                // External cloud providers have no local process; a previously
                // `Failed` one must keep being re-probed so it can recover to
                // Running once it is reachable (the user did not stop it).
                let is_external = matches!(svc.transport, Transport::ExternalHttp);
                let recover_external = is_external && svc.status == ServiceStatus::Failed;
                if !recover_external
                    && !matches!(svc.status, ServiceStatus::Running | ServiceStatus::Degraded)
                {
                    continue;
                }
                // Local engines with no registered model can never serve, so they
                // are marked Failed. External providers manage their model set via
                // the editor's picker - an empty set is "needs configuration", not
                // a failure, and must not get stuck Failed.
                if !is_external
                    && Self::service_requires_registered_model(svc)
                    && self.model_count(svc.id).await.unwrap_or(0) == 0
                {
                    self.mark_status(
                        svc.id,
                        ServiceStatus::Failed,
                        Some("service has no registered models"),
                    )
                    .await;
                    continue;
                }
                let health = self.health_of(svc).await;
                self.apply_health(svc, health, /*allow_restart=*/ true)
                    .await;
            }

            // Zsynchronizuj `deployed_source_hash` z REALNYM obrazem running
            // docker-kontenerów. Bez tego badge „update_available" nie wraca
            // dla kontenerów na starym flat-tagu (poprzedni deploy zaksięgował
            // baked hash, ale nie przebudował obrazu - running obraz jest stary,
            // a DB twierdzi że aktualny). ŹRÓDŁEM PRAWDY jest tag obrazu.
            self.sync_docker_deployed_hashes(&services).await;

            // pinned-respawn handled by Krok N4 - list_pinned() is already
            // available in services_repo for the consumer there.
            self.reconcile_handles().await;
            match self.build_snapshot().await {
                Ok(snap) => {
                    let _ = self.snapshot_tx.send(Arc::new(snap));
                }
                Err(e) => tracing::warn!("supervisor: build_snapshot failed: {}", e),
            }
        }
    }

    // ---- DB I/O ------------------------------------------------------------

    async fn read_supervised(&self) -> Result<Vec<ServiceRow>, SupervisorError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db
                .read()
                .map_err(|e| SupervisorError::Database(format!("db read: {}", e)))?;
            services_repo::list_supervised(&conn)
                .map_err(|e| SupervisorError::Database(e.to_string()))
        })
        .await
        .map_err(|e| SupervisorError::Database(format!("join: {}", e)))?
    }

    /// Reconcile `deployed_source_hash` w DB z REALNYM obrazem running
    /// docker-kontenerów. Dla każdego LOKALNEGO serwisu docker w stanie
    /// Running/Degraded:
    ///   1. odczytaj tag obrazu running kontenera (źródło prawdy co biegnie),
    ///   2. wyłuskaj 12-hex hash z tagu (`...-<12hex>$`), albo "" dla flat/arch,
    ///   3. porównaj z baked `manifest.docker_source_hash[..12]`,
    ///   4. nowy deployed = pełny baked gdy hash się zgadza (badge znika),
    ///      inaczej running12 (pusty/inny → != pełny baked → badge wraca),
    ///   5. UPDATE tylko gdy `deployed_source_hash` się zmienia (zero churn).
    /// Nie dotyka serwisów nie-docker ani niebiegnących (brak docker-inspect).
    #[cfg(feature = "docker")]
    async fn sync_docker_deployed_hashes(&self, services: &[ServiceRow]) {
        use crate::services_repo::services::DeployMethod;
        for svc in services {
            if svc.deploy_method != DeployMethod::Docker {
                continue;
            }
            if !matches!(svc.status, ServiceStatus::Running | ServiceStatus::Degraded) {
                continue;
            }
            let Some(port) = svc.runtime_port else {
                continue;
            };
            // Pełny baked hash z manifestu; brak manifestu/hasha → nie ma z czym
            // porównywać, pomijamy (badge i tak liczy się tylko gdy oba != "").
            let baked_full = match crate::services::manifest::registry().by_id(&svc.engine_id) {
                Some(m) if !m.docker_source_hash.is_empty() => m.docker_source_hash.clone(),
                _ => continue,
            };
            // Tag obrazu running kontenera - JEDYNE wiarygodne źródło tego, co
            // realnie biegnie (DB deployed_source_hash bywa błędnie zaksięgowany).
            let Some(image) =
                deploy::docker::running_container_image_tag(&svc.engine_id, port).await
            else {
                continue;
            };
            let running_hash12 = deploy::docker::hash12_from_image_tag(&image).unwrap_or_default();
            let baked12 = &baked_full[..baked_full.len().min(12)];
            let new_deployed = if running_hash12 == baked12 {
                // Running obraz = aktualne źródło → deployed=pełny baked → bez badge.
                baked_full.clone()
            } else if running_hash12.is_empty() {
                // Flat/arch tag bez hasha = obraz SPRZED schematu hash-tag → nie znamy
                // jego source-hash, ale na pewno jest przestarzały. Sentinel "legacy"
                // jest NIEPUSTY i != baked, więc badge "Aktualizacja dostępna" się
                // pokaże (snapshot_builder wymaga `!deployed.is_empty() && deployed
                // != baked`). Pusty string by badge ZABLOKOWAŁ - stąd sentinel.
                "legacy".to_string()
            } else {
                // Inny 12-hex = starszy/inny build → niepusty i != pełny baked → badge.
                running_hash12
            };
            if svc.deployed_source_hash == new_deployed {
                continue;
            }
            let db = self.db.clone();
            let id = svc.id;
            let _ = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
                services_repo::update_deployed_source_hash(&conn, id, &new_deployed)?;
                Ok(())
            })
            .await;
        }
    }

    #[cfg(not(feature = "docker"))]
    async fn sync_docker_deployed_hashes(&self, _services: &[ServiceRow]) {}

    async fn mark_status(&self, id: i64, status: ServiceStatus, err: Option<&str>) {
        let db = self.db.clone();
        let err_owned = err.map(|s| s.to_string());
        let _ = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
            services_repo::update_status(&conn, id, status)?;
            if let Some(msg) = err_owned {
                services_repo::update_health(&conn, id, false, Some(&msg))?;
            }
            Ok(())
        })
        .await;
    }

    async fn mark_health(&self, id: i64, ok: bool, err: Option<&str>) {
        let db = self.db.clone();
        let err_owned = err.map(|s| s.to_string());
        let _ = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
            services_repo::update_health(&conn, id, ok, err_owned.as_deref())?;
            Ok(())
        })
        .await;
    }

    async fn model_count(&self, service_id: i64) -> Result<i64, SupervisorError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db
                .read()
                .map_err(|e| SupervisorError::Database(format!("db read: {}", e)))?;
            crate::services_repo::models::count_for_service(&conn, service_id)
                .map_err(|e| SupervisorError::Database(e.to_string()))
        })
        .await
        .map_err(|e| SupervisorError::Database(format!("join: {}", e)))?
    }

    async fn write_runtime(&self, id: i64, runtime: &RuntimeHandle) -> Result<(), SupervisorError> {
        let db = self.db.clone();
        let pid = runtime.pid;
        let port = runtime.port;
        let sidecar = runtime.sidecar_port;
        let url = runtime.endpoint_url.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
            services_repo::update_runtime(&conn, id, pid, port, sidecar, url.as_deref())?;
            Ok(())
        })
        .await
        .map_err(|e| SupervisorError::Database(format!("join: {}", e)))?
        .map_err(|e| SupervisorError::Database(e.to_string()))
    }

    async fn increment_restart(&self, id: i64) {
        let db = self.db.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = db.write() {
                let _ = services_repo::increment_restart(&conn, id);
            }
        })
        .await;
    }

    async fn build_snapshot(&self) -> Result<ServicesSnapshot, SupervisorError> {
        let snapshot = self.read_snapshot().await?;
        // Applied on every rebuild, so a changed `max_concurrent` resizes the
        // limiter in place (and a removed key lifts the limit); handles are not
        // rebuilt for it. Each service is read again at the moment it is
        // configured, so a save that landed after the snapshot was read wins.
        for svc in &snapshot.services {
            apply_limits_from_row(&self.db, &self.local_node_id, svc.id);
        }
        crate::services::limiter::prune(&self.local_node_id, |id| {
            snapshot.services_by_id.contains_key(&id)
        });
        Ok(snapshot)
    }

    async fn read_snapshot(&self) -> Result<ServicesSnapshot, SupervisorError> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || -> Result<ServicesSnapshot, SupervisorError> {
            let conn = db
                .read()
                .map_err(|e| SupervisorError::Database(format!("db read: {}", e)))?;
            let rows = services_repo::list_supervised(&conn)
                .map_err(|e| SupervisorError::Database(e.to_string()))?;

            let mut services = Vec::with_capacity(rows.len());
            let mut models_by_name = HashMap::new();
            let mut services_by_id = HashMap::new();

            for row in rows {
                if !matches!(row.status, ServiceStatus::Running | ServiceStatus::Degraded) {
                    continue;
                }
                let models = crate::services_repo::models::list_for_service(&conn, row.id)
                    .map_err(|e| SupervisorError::Database(e.to_string()))?;
                let model_entries: Vec<ModelEntry> = models
                    .into_iter()
                    .map(|m| {
                        models_by_name.insert(m.model_name.clone(), row.id);
                        ModelEntry {
                            id: m.id,
                            model_name: m.model_name,
                            display_name: m.display_name,
                            is_default: m.is_default,
                        }
                    })
                    .collect();
                let meta = parse_backend_meta(&row.config_json);
                let idx = services.len();
                services_by_id.insert(row.id, idx);
                services.push(ServiceEntry {
                    id: row.id,
                    engine_id: row.engine_id,
                    category: row.category,
                    display_name: row.display_name,
                    deploy_method: row.deploy_method,
                    transport: row.transport,
                    status: row.status,
                    pinned: row.pinned,
                    paused: row.paused,
                    endpoint_url: row.endpoint_url,
                    runtime_pid: row.runtime_pid.map(|p| p as i32),
                    runtime_port: row.runtime_port,
                    sidecar_quic_port: row.sidecar_quic_port,
                    models: model_entries,
                    timeout_ms: meta.timeout_ms,
                    max_concurrent: meta.max_concurrent,
                    weight: meta.weight,
                    model_name_override: meta.model_name_override,
                    extra_config: meta.extra_config,
                    progress_message: row.progress_message,
                    health_last_err: row.health_last_err,
                    deployed_source_hash: row.deployed_source_hash,
                });
            }

            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);

            Ok(ServicesSnapshot {
                services,
                models_by_name,
                services_by_id,
                generated_at_unix_ms: now_ms,
            })
        })
        .await
        .map_err(|e| SupervisorError::Database(format!("join: {}", e)))?
    }

    // ---- Mesh registry + live handles reconcile ---------------------------

    /// Refresh the local entry of the mesh services registry from SQLite, then
    /// reconcile the live-handles cache against the union of local and remote
    /// snapshots. New `(node_id, service_id)` keys get a freshly-built
    /// `BackendHandle`; keys that disappeared have their handle shut down and
    /// dropped. QUIC handles get a per-handle reconnect task spawned on insert
    /// and aborted on remove.
    async fn reconcile_handles(&self) {
        // (1) Republish local snapshot.
        let local_services =
            match snapshot_builder::build_local_snapshot(&self.db, &self.local_node_id) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("supervisor: build_local_snapshot failed: {}", e);
                    return;
                }
            };
        self.mesh_registry
            .replace_local(self.local_node_id.clone(), local_services);

        // (2) Compute the desired set of (node_id, service_id) pairs from the
        // registry (local + remote), keyed for diffing.
        //
        // For remote nodes we only build a handle when the transport is
        // network-reachable from this node - i.e. SidecarQuic or ExternalHttp.
        // Embedded engines run in-process on the owning node and HttpDirect
        // typically binds to 127.0.0.1, so neither has a usable network path
        // from a peer. Such remote rows are still observable through the
        // registry (GUI shows them) but they will never appear in the live
        // handles cache, and any chat / embedding / stt / tts / memory call
        // routed to that model must be forwarded across mesh by the dispatch
        // layer.
        let local_id = self.local_node_id.as_str();
        let desired: HashMap<(String, i64), tentaflow_protocol::ServiceInfo> = self
            .mesh_registry
            .visible_services()
            .into_iter()
            .filter(|svc| {
                if svc.node_id == local_id {
                    return true;
                }
                matches!(svc.transport.as_str(), "sidecar_quic" | "external_http")
            })
            // Pomin handle build dla serwisow bez aktywnego runtime. HTTP
            // transports (http_direct / external_http) wymagaja `endpoint_url`
            // z DB, a `sidecar_quic` wymaga `sidecar_quic_port`; gdy te sa NULL
            // (serwis Stopped/Failed albo Starting przed pierwszym
            // deploy_writeback - np. nieudany deploy stacka compose), `build_handle`
            // i tak zwrocilby "... missing" co tickiem zalewajac logi WARN.
            // Embedded budujemy zawsze (nie ma URLa ani portu).
            .filter(|svc| match svc.transport.as_str() {
                "http_direct" | "external_http" => svc.endpoint_url.is_some(),
                "sidecar_quic" => svc.sidecar_quic_port.is_some(),
                _ => true,
            })
            .map(|svc| ((svc.node_id.clone(), svc.id), svc))
            .collect();

        // (3) Drop handles that are no longer in `desired`.
        let mut to_remove: Vec<(String, i64)> = Vec::new();
        for (node_id, service_id) in self.live_handles.keys() {
            if !desired.contains_key(&(node_id.clone(), service_id)) {
                to_remove.push((node_id, service_id));
            }
        }
        for (node_id, service_id) in to_remove {
            if let Some(handle) = self.live_handles.remove(&node_id, service_id) {
                handle.shutdown();
            }
            // Abort the reconnect task if any (QUIC) so it does not linger
            // after the handle's shutdown signal is processed.
            let mut tasks = self.reconnect_tasks.lock().await;
            if let Some(task) = tasks.remove(&(node_id.clone(), service_id)) {
                task.abort();
            }
            // Wyrejestruj backend STT (jezeli byl) - bez tego
            // `transcribe_for_service(service_id)` po stop deploy nadal
            // bralby stary BackendClient z mapy.
            if node_id == self.local_node_id {
                if let Some(rt) = self.stt_runtime.as_ref() {
                    rt.unregister_backend(service_id).await;
                }
            }
        }

        // (4) Insert / refresh handles. Bug N7.3: gdy serwis dostaje
        // nowy port (np. po CUDA OOM crash + respawn na innym porcie z
        // alokatora), DB endpoint_url zmienia sie ale live_handles
        // trzymalo stary handle ze starym URL. Skutek: routing chat
        // trafial na zwolniony port (zombie z poprzedniego attempta).
        // Fix: porownaj endpoint signature; gdy rozni sie od desired,
        // shutdown old + insert new.
        for ((node_id, service_id), svc) in desired.into_iter() {
            // External cloud providers: resolve this node's decrypted API key
            // BEFORE the signature compare - subscription creds can override
            // the endpoint (OpenAI ChatGPT plan → Codex Responses URL), and a
            // signature computed from the bare ServiceInfo would either miss
            // a creds-less cached handle (same URL → skip forever, requests
            // go out unauthenticated) or flag the correct creds-built handle
            // as drifted (override URL → rebuild every tick).
            let creds = if svc.node_id == self.local_node_id {
                local_service_creds(&self.db, &self.settings_cipher, &svc)
            } else {
                None
            };
            let existing_signature = self
                .live_handles
                .get(&node_id, service_id)
                .map(|h| h.endpoint_signature());
            let desired_signature = handle_endpoint_signature(&svc, creds.as_ref());
            if existing_signature.as_deref() == Some(desired_signature.as_str()) {
                continue;
            }
            // Endpoint mismatch (lub brak handle) → shutdown stary, build nowy.
            if existing_signature.is_some() {
                if let Some(old) = self.live_handles.remove(&node_id, service_id) {
                    old.shutdown();
                }
                let mut tasks = self.reconnect_tasks.lock().await;
                if let Some(task) = tasks.remove(&(node_id.clone(), service_id)) {
                    task.abort();
                }
                tracing::info!(
                    "supervisor: handle endpoint changed for service {} ({}) - rebuilding",
                    service_id,
                    svc.engine_id
                );
            }
            // The limit is in force before the handle can serve a request, not
            // from the next snapshot rebuild on.
            if node_id == self.local_node_id {
                self.configure_limiter_from_row(service_id);
            }
            let handle = match build_handle(&svc, creds) {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!(
                        "supervisor: build_handle failed for ({}, {}): {}",
                        node_id,
                        service_id,
                        e
                    );
                    continue;
                }
            };
            // Grab a clone of the inner `Arc<QuicServiceHandle>` BEFORE the
            // outer enum is moved into the cache, so the spawned reconnect
            // task can keep its own ref without going through the cache.
            let quic_inner = match &handle {
                BackendHandle::Quic(h) => Some(h.clone()),
                _ => None,
            };
            // Register the STT backend for a local `category=stt` row: HTTP
            // wrappers (qwen-asr/parakeet python-bundle) by client, embedded
            // engines as the singleton marker. `SttRuntime` serves ONLY
            // registered rows, so this is what makes a deployed STT service
            // reachable; removal above unregisters it. Other categories go
            // through ResolvedExecutionTarget → live_handles.
            if node_id == self.local_node_id && svc.category == "stt" {
                if let Some(rt) = self.stt_runtime.as_ref() {
                    let backend = match &handle {
                        BackendHandle::Http(client) => {
                            Some(crate::services::stt::SttBackend::Http(client.clone()))
                        }
                        BackendHandle::Embedded { .. } => {
                            Some(crate::services::stt::SttBackend::Embedded)
                        }
                        _ => None,
                    };
                    if let Some(backend) = backend {
                        rt.register_backend(service_id, backend).await;
                    }
                }
            }
            self.live_handles
                .insert(node_id.clone(), service_id, handle);
            if let Some(qh) = quic_inner {
                let task = spawn_quic_reconnect_loop(qh);
                let mut tasks = self.reconnect_tasks.lock().await;
                tasks.insert((node_id, service_id), task);
            }
        }

        // (5) Republish the unified catalog so `/v1/models`, mesh
        // `catalog.list`, and the GUI see deploys / peer changes without
        // waiting for an unrelated alias mutation. Cheap (one rebuild walks
        // the registry + DB once); skipped when no provider is attached
        // (test harnesses, supervisor-only fixtures).
        if let Some(provider) = self.catalog_provider.as_ref() {
            if let Err(e) = provider.rebuild(&self.mesh_registry, &self.db) {
                tracing::warn!("supervisor: catalog rebuild failed: {}", e);
            }
        }
    }

    /// Reads `max_concurrent` / `timeout_ms` of one local service from its row
    /// and applies them to its limiter.
    fn configure_limiter_from_row(&self, service_id: i64) {
        apply_limits_from_row(&self.db, &self.local_node_id, service_id);
    }

    /// Drain every live handle and abort every reconnect task. Called on
    /// process shutdown to release sockets cleanly. After this returns the
    /// supervisor is unusable; do not call any other method on it.
    pub async fn shutdown(&self) {
        for (node_id, service_id) in self.live_handles.keys() {
            if let Some(handle) = self.live_handles.remove(&node_id, service_id) {
                handle.shutdown();
            }
        }
        let mut tasks = self.reconnect_tasks.lock().await;
        for (_, task) in tasks.drain() {
            task.abort();
        }
    }

    // ---- Health-check dispatch --------------------------------------------

    /// True when the engine is declared `resource_kind = "infra"` in its
    /// manifest (Milvus, iroh-relay, …). Such services are supporting
    /// infrastructure, not inference backends: TentaFlow talks to them
    /// out-of-band (e.g. the vector backend uses Milvus via `__vector_config`), so
    /// the inference-style HTTP health probe does not apply and would spuriously
    /// mark them `Degraded` (a DB on a gRPC port answers an HTTP GET with 404).
    fn engine_is_infra(engine_id: &str) -> bool {
        crate::services::manifest::registry()
            .by_id(engine_id)
            .map(|m| m.engine.resource_kind == Some(crate::services::manifest::ResourceKind::Infra))
            .unwrap_or(false)
    }

    fn service_requires_registered_model(svc: &ServiceRow) -> bool {
        crate::services::manifest::registry()
            .by_id(&svc.engine_id)
            .map(|m| !m.engine.is_model_less() && m.engine.requires_model != Some(false))
            .unwrap_or_else(|| {
                matches!(
                    svc.category.as_str(),
                    "llm"
                        | "stt"
                        | "tts"
                        | "embeddings"
                        | "vision"
                        | "image-gen"
                        | "video-gen"
                        | "music-gen"
                        | "model-3d-gen"
                )
            })
    }

    /// Health of one service, whatever its kind. Boot tick and run loop share
    /// it so the two can never disagree about how a service is judged - they
    /// held separate copies of this decision, and both said "infra is healthy"
    /// without asking anything.
    async fn health_of(&self, svc: &ServiceRow) -> HealthStatus {
        if Self::engine_is_infra(&svc.engine_id) {
            return match svc.runtime_port {
                Some(port) => infra_probe(port, self.health_timeout).await,
                // No port to probe: nothing to check. Keep the previous
                // assume-healthy behaviour rather than fail a service that may
                // legitimately expose no HTTP surface.
                None => HealthStatus::Ok,
            };
        }
        let bearer = if svc.transport == Transport::ExternalHttp {
            external_probe_bearer(&self.db, &self.settings_cipher, svc.id)
        } else {
            crate::services::local_bearer::of_service(&svc.engine_id, svc.runtime_port)
        };
        let health = self
            .check_health(
                svc.transport,
                svc.endpoint_url.as_deref(),
                svc.runtime_port,
                bearer.as_deref(),
            )
            .await;
        if svc.transport == Transport::ExternalHttp && health == HealthStatus::Ok {
            self.read_external_windows(svc.id);
        }
        health
    }

    /// Re-reads the context windows an external service's model list states,
    /// at most once per `EXTERNAL_WINDOW_REFRESH`, on a task of its own so a
    /// slow provider never delays the health loop.
    fn read_external_windows(&self, service_id: i64) {
        {
            let mut read_at = self
                .windows_read_at
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if read_at
                .get(&service_id)
                .is_some_and(|at| at.elapsed() < EXTERNAL_WINDOW_REFRESH)
            {
                return;
            }
            read_at.insert(service_id, Instant::now());
        }
        let db = self.db.clone();
        let cipher = self.settings_cipher.clone();
        tokio::spawn(async move {
            if let Err(e) =
                crate::services::providers::refresh_context_lengths(&db, &cipher, service_id).await
            {
                tracing::debug!(service_id, "external model list states no windows: {e}");
            }
        });
    }

    async fn check_health(
        &self,
        transport: Transport,
        endpoint_url: Option<&str>,
        runtime_port: Option<u16>,
        bearer: Option<&str>,
    ) -> HealthStatus {
        match transport {
            Transport::Embedded => match &self.embedded_probe {
                Some(p) => p.probe("").await,
                None => HealthStatus::Ok,
            },
            Transport::HttpDirect => match endpoint_url {
                Some(url) => http_probe(url, self.health_timeout, bearer).await,
                None => HealthStatus::Failed("HttpDirect: missing endpoint_url".into()),
            },
            Transport::ExternalHttp => match endpoint_url {
                Some(url) => http_probe_external(url, self.health_timeout, bearer).await,
                None => HealthStatus::Failed("ExternalHttp: missing endpoint_url".into()),
            },
            Transport::SidecarQuic => {
                // QUIC bidi ping infrastructure is not yet exposed for the
                // supervisor; fall back to the runtime HTTP port the sidecar
                // also exposes. When QUIC ping support lands the branch will
                // pick it up first and treat HTTP as the secondary probe.
                let port = match runtime_port {
                    Some(p) => p,
                    None => {
                        return HealthStatus::Failed(
                            "SidecarQuic: missing runtime_port for HTTP fallback".into(),
                        )
                    }
                };
                let url = format!("http://127.0.0.1:{}/v1/models", port);
                http_probe(&url, self.health_timeout, bearer).await
            }
        }
    }

    // ---- Reaction logic ----------------------------------------------------

    async fn apply_health(&self, svc: &ServiceRow, health: HealthStatus, allow_restart: bool) {
        match health {
            HealthStatus::Ok => {
                self.mark_health(svc.id, true, None).await;
                if svc.status != ServiceStatus::Running {
                    self.mark_status(svc.id, ServiceStatus::Running, None).await;
                }
                self.clear_restart_state(svc.id).await;
            }
            HealthStatus::Degraded(reason) => {
                self.mark_health(svc.id, false, Some(&reason)).await;
                if svc.status != ServiceStatus::Degraded {
                    self.mark_status(svc.id, ServiceStatus::Degraded, Some(&reason))
                        .await;
                }
            }
            HealthStatus::Failed(reason) => {
                self.mark_health(svc.id, false, Some(&reason)).await;
                if !allow_restart {
                    return;
                }
                // Shutdown in progress: do not resurrect an engine that
                // `stop_all_supervised` just killed (race with the still-live
                // health tick). Closes the window the loop-top check can't.
                if self.shutdown.load(Ordering::Relaxed) {
                    return;
                }
                let mut states = self.restart_state.lock().await;
                let state = states
                    .entry(svc.id)
                    .or_insert_with(|| RestartState::new(self.initial_backoff));

                // Ride out transient blips: only a run of consecutive failed
                // probes counts as "down". A busy engine that missed one probe
                // recovers on the next tick (which clears this via `Ok`).
                state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                if state.consecutive_failures < HEALTH_FAILURE_THRESHOLD {
                    return;
                }

                if state.attempts >= self.max_restart_attempts {
                    let msg = format!("permanent failure after {} attempts", state.attempts);
                    let attempts_made = state.attempts;
                    drop(states);
                    self.mark_status(svc.id, ServiceStatus::Failed, Some(&msg))
                        .await;
                    self.audit_restart_failed(svc, attempts_made).await;
                    return;
                }
                if !state.ready() {
                    return;
                }

                // Backoff that gated THIS attempt - captured before
                // `record_attempt` doubles it for the next one, so the audit
                // trail records the delay actually observed, not the future one.
                let backoff_ms = state.next_backoff.as_millis() as u64;
                state.record_attempt(self.restart_backoff_max);
                let attempt = state.attempts;
                drop(states);

                // Cluster-TP member: health-restart would recreate the bare
                // container and drop the coordinator-exec'd `vllm serve` -
                // the cluster deploy/stop lifecycle owns these rows.
                if crate::services::deploy::distributed::service_is_distributed_member(
                    &svc.config_json,
                ) {
                    tracing::warn!(
                        service_id = svc.id,
                        engine = %svc.engine_id,
                        "supervisor: pomijam health-restart czlonka distributed-deploymentu"
                    );
                    return;
                }

                self.mark_status(svc.id, ServiceStatus::Starting, None)
                    .await;
                self.increment_restart(svc.id).await;
                self.audit_restart_attempted(svc, attempt, backoff_ms).await;

                match deploy::respawn(
                    &svc.engine_id,
                    svc.deploy_method,
                    &svc.config_json,
                    self.ports.clone(),
                    &self.db,
                    &self.settings_cipher,
                    svc.runtime_port,
                )
                .await
                {
                    Ok(handle) => {
                        if let Err(e) = self.write_runtime(svc.id, &handle).await {
                            tracing::warn!(
                                "supervisor: write_runtime failed for {}: {}",
                                svc.id,
                                e
                            );
                        }
                        self.mark_status(svc.id, ServiceStatus::Running, None).await;
                        self.clear_restart_state(svc.id).await;
                        tracing::info!(
                            "supervisor: respawn ok for service {} ({})",
                            svc.id,
                            svc.engine_id
                        );
                    }
                    Err(e) => {
                        let msg = format!("restart {}: {}", attempt, e);
                        self.mark_status(svc.id, ServiceStatus::Failed, Some(&msg))
                            .await;
                        clear_runtime_detached(&self.db, svc.id).await;
                        tracing::warn!(
                            "supervisor: respawn failed for service {} ({}): {}",
                            svc.id,
                            svc.engine_id,
                            e
                        );
                    }
                }
            }
        }
    }

    async fn clear_restart_state(&self, id: i64) {
        let mut g = self.restart_state.lock().await;
        g.remove(&id);
    }

    /// Audit trail for an auto-restart attempt (`apply_health`, `HealthStatus::Failed`
    /// branch, just before `deploy::respawn` is invoked).
    async fn audit_restart_attempted(&self, svc: &ServiceRow, attempt: u32, backoff_ms: u64) {
        self.audit_restart(
            svc,
            "service.restart_attempted",
            serde_json::json!({
                "engine_id": svc.engine_id,
                "display_name": svc.display_name,
                "attempt_number": attempt,
                "backoff_ms": backoff_ms,
                "max_restart_attempts": self.max_restart_attempts,
            }),
        )
        .await;
    }

    /// Audit trail for the permanent-failure transition (`apply_health`, past
    /// `max_restart_attempts`) - the row is marked `failed` and stays down until
    /// an operator intervenes.
    async fn audit_restart_failed(&self, svc: &ServiceRow, attempts_made: u32) {
        self.audit_restart(
            svc,
            "service.restart_failed",
            serde_json::json!({
                "engine_id": svc.engine_id,
                "display_name": svc.display_name,
                "attempts_made": attempts_made,
                "max_restart_attempts": self.max_restart_attempts,
            }),
        )
        .await;
    }

    /// Shared hash-chained audit write for the two restart events above.
    /// Fire-and-forget: a failed audit write must never block the restart
    /// itself, so the error is logged and dropped rather than propagated - a
    /// service that needs restarting still gets restarted when the audit table
    /// is unavailable.
    async fn audit_restart(
        &self,
        svc: &ServiceRow,
        action: &'static str,
        details: serde_json::Value,
    ) {
        let db = self.db.clone();
        let resource = format!("service:{}", svc.id);
        let details = details.to_string();
        let node_id = self.local_node_id.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = repository::log_audit(
                &db,
                None,
                None,
                action,
                Some(&resource),
                Some(&details),
                None,
                Some(&node_id),
            ) {
                tracing::warn!(%action, %resource, "supervisor: audit write failed: {}", e);
            }
        })
        .await
        .ok();
    }
}

// ----- Detached pinned-deploy helpers ---------------------------------------
//
// Free fn'y dla detached `tokio::spawn` w `auto_start_pinned`. Logika
// identyczna jak `Supervisor::write_runtime` / `mark_status` ale bez
// `&self`, żeby spawn task mógł żyć po zwrocie z first_tick. Snapshot
// rebuild dzieje się w run_loop tick (interval=2000ms domyślnie),
// więc GUI zobaczy `Running`/`Failed` w max ~2s po deploy complete.

async fn update_runtime_detached(
    db: &DbPool,
    id: i64,
    runtime: &RuntimeHandle,
) -> Result<(), SupervisorError> {
    let db = db.clone();
    let pid = runtime.pid;
    let port = runtime.port;
    let sidecar = runtime.sidecar_port;
    let url = runtime.endpoint_url.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
        services_repo::update_runtime(&conn, id, pid, port, sidecar, url.as_deref())?;
        Ok(())
    })
    .await
    .map_err(|e| SupervisorError::Database(format!("join: {}", e)))?
    .map_err(|e| SupervisorError::Database(e.to_string()))
}

/// Aktualizuje progress_message przez `services_repo::update_progress_message`.
/// `None` = wyczyść message (Running success / Failed cleanup). Erroram
/// w spawn_blocking nie reagujemy - heartbeat to best-effort UX.
/// Decrypted, node-local credentials for a local external-provider service,
/// read from its `services.config_json`. Returns `None` when the service is
/// not an external provider, carries no key, or decryption fails. Used only
/// to build the owning node's BackendClient handle - the key never leaves the
/// node (it is absent from the broadcast `ServiceInfo`). For OpenAI
/// subscription auth (`auth_mode = "subscription"`) the key is the Codex auth
/// blob and the handle is redirected to the ChatGPT Responses backend. Free
/// function (not a Supervisor method) because the deploy handler must resolve
/// the same creds when it seeds the live handle right after a deploy.
pub(crate) fn external_provider_creds(
    db: &crate::db::DbPool,
    settings_cipher: &crate::crypto::SettingsCipher,
    service_id: i64,
) -> Option<crate::services::handles_cache::ExternalProviderCreds> {
    let row = {
        let conn = db.read().ok()?;
        crate::services_repo::services::get(&conn, service_id).ok()??
    };
    let parsed: serde_json::Value = serde_json::from_str(&row.config_json).ok()?;
    let raw = parsed.get("api_key").and_then(|v| v.as_str())?;
    let key = settings_cipher.decrypt(raw).ok()?;
    let key = key.trim().to_string();
    if key.is_empty() {
        return None;
    }
    let mut creds = crate::services::handles_cache::ExternalProviderCreds {
        api_key: key,
        request_format: None,
        endpoint_override: None,
    };
    let subscription = parsed
        .get("auth_mode")
        .and_then(|v| v.as_str())
        .map(|m| m.eq_ignore_ascii_case("subscription"))
        .unwrap_or(false);
    if subscription && row.engine_id.eq_ignore_ascii_case("openai") {
        creds.request_format = Some("codex".to_string());
        creds.endpoint_override =
            Some(crate::services::backend::codex::CHATGPT_CODEX_RESPONSES_URL.to_string());
    }
    Some(creds)
}

/// Credentials the live handle of a service owned by THIS node authenticates
/// with: an external provider's decrypted key, or the bearer minted for a local
/// engine that asks for one. `None` for every anonymous local engine.
pub(crate) fn local_service_creds(
    db: &crate::db::DbPool,
    settings_cipher: &crate::crypto::SettingsCipher,
    svc: &tentaflow_protocol::ServiceInfo,
) -> Option<crate::services::handles_cache::ExternalProviderCreds> {
    if svc.deploy_method == "external" {
        return external_provider_creds(db, settings_cipher, svc.id);
    }
    let bearer = crate::services::local_bearer::of_service(&svc.engine_id, svc.runtime_port)?;
    Some(crate::services::handles_cache::ExternalProviderCreds {
        api_key: bearer,
        request_format: None,
        endpoint_override: None,
    })
}

/// Sygnatura endpointu dla `tentaflow_protocol::ServiceInfo` -
/// odpowiednik `BackendHandle::endpoint_signature()`. Pozwala wykryć że
/// serwis dostal nowy port (CUDA OOM crash + respawn z innym portem
/// alokatora) i `live_handles` cached musi zostać przebudowany.
/// `creds` musi być TYM SAMYM zestawem, który pójdzie do `build_handle` -
/// subscription endpoint_override zmienia URL klienta, więc sygnatura liczona
/// bez niego nigdy nie zgadza się z handle'em zbudowanym z credami.
pub(crate) fn handle_endpoint_signature(
    svc: &tentaflow_protocol::ServiceInfo,
    creds: Option<&crate::services::handles_cache::ExternalProviderCreds>,
) -> String {
    match svc.transport.as_str() {
        "http_direct" | "external_http" => {
            let url = creds
                .and_then(|c| c.endpoint_override.as_deref())
                .or(svc.endpoint_url.as_deref())
                .unwrap_or("");
            let auth = crate::services::backend::client::auth_marker(
                creds.map_or("", |c| c.api_key.as_str()),
            );
            format!("http:{}{}", url, auth)
        }
        "sidecar_quic" => format!(
            "quic:quic://127.0.0.1:{}",
            svc.sidecar_quic_port.unwrap_or(0)
        ),
        "embedded" => {
            let model = svc
                .models
                .first()
                .map(|m| m.model_name.as_str())
                .unwrap_or("");
            format!("embedded:{}:{}", svc.engine_id, model)
        }
        other => format!("unknown:{}:{}", other, svc.engine_id),
    }
}

/// Czyści `runtime_pid` i `endpoint_url` w `services` row. Wywoływane gdy
/// deploy padł - bez tego DB wlokła stary endpoint z poprzedniego sukcesu
/// przez restart tentaflow, a `LiveHandlesCache::build_handle` przy boot
/// trafiał na ten URL i chat/embeddings/tts wysyłali request na zwolniony
/// / zajęty przez zombie port.
///
/// `runtime_port` i `sidecar_quic_port` ZOSTAJĄ - port to permanentny
/// atrybut serwisu na całe życie wpisu w `services`. Następny respawn
/// musi wziąć dokładnie ten sam port (`acquire_or_specific`), żeby
/// klient widzący `:5002` w GUI / DB nigdy nie trafił na inny port po
/// crashu + retry.
async fn clear_runtime_detached(db: &DbPool, id: i64) {
    let db = db.clone();
    let _ = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
        let n = conn.execute(
            "UPDATE services SET runtime_pid = NULL, endpoint_url = NULL, \
             updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
            rusqlite::params![id],
        )?;
        if n == 0 {
            return Err(anyhow::anyhow!(
                "clear_runtime_detached: id={} not found",
                id
            ));
        }
        Ok(())
    })
    .await;
}

async fn update_progress_detached(db: &DbPool, id: i64, msg: Option<&str>) {
    let db = db.clone();
    let msg_owned = msg.map(|s| s.to_string());
    let _ = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
        services_repo::update_progress_message(&conn, id, msg_owned.as_deref())?;
        Ok(())
    })
    .await;
}

async fn update_status_detached(db: &DbPool, id: i64, status: ServiceStatus, err: Option<&str>) {
    let db = db.clone();
    let err_owned = err.map(|s| s.to_string());
    let _ = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {}", e))?;
        services_repo::update_status(&conn, id, status)?;
        if let Some(msg) = err_owned {
            services_repo::update_health(&conn, id, false, Some(&msg))?;
        }
        Ok(())
    })
    .await;
}

// ----- HTTP probe helper ----------------------------------------------------

/// Wspoldzielony klient HTTP dla health-probe. Budowanie `reqwest::Client`
/// laduje i parsuje CALY systemowy bundle certyfikatow CA (~150 PEM) - robienie
/// tego per-probe (supervisor sprawdza N serwisow co ~1-3s w nieskonczonosc)
/// palilo rdzen na parsowaniu certow w tle i dlawilo m.in. ingest RAG.
/// `reqwest::Client` jest tani do klonowania (Arc + pool wewnatrz) i bezpieczny
/// wspolbieznie - budujemy go RAZ, a timeout nakladamy per-request.
static HEALTH_PROBE_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();

fn health_probe_client() -> &'static reqwest::Client {
    HEALTH_PROBE_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .build()
            .expect("zbudowanie wspoldzielonego health-probe reqwest::Client")
    })
}

/// Liveness probe for an infra container (searxng, browser-renderer, …).
///
/// Infra services were assumed healthy WITHOUT any probe, so a container that
/// died left its row reading `running` indefinitely and Core kept routing to a
/// port nobody listened on - the searxng rows behaved exactly this way for
/// hours. They are not OpenAI-compatible, so the engine probe's `/v1/models`
/// path does not apply; and for "is the container up" the status code is
/// irrelevant. Any HTTP answer proves a process is listening, a refused or
/// timed-out connection proves it is not.
async fn infra_probe(port: u16, timeout: Duration) -> HealthStatus {
    match health_probe_client()
        .get(format!("http://127.0.0.1:{port}/"))
        .timeout(timeout)
        .send()
        .await
    {
        Ok(_) => HealthStatus::Ok,
        Err(e) => HealthStatus::Failed(format!("infra port {port} unreachable: {e}")),
    }
}

/// `bearer` is sent with every request of the probe: an engine that declares
/// `local_bearer` answers 401 to an anonymous `/v1/models`, which would read as
/// a degraded service.
async fn http_probe(url: &str, timeout: Duration, bearer: Option<&str>) -> HealthStatus {
    // Engines speak OpenAI-compatible APIs in the dominant case, so probe the
    // /v1/models endpoint. `endpoint_url` z `build_endpoint_url` jest baza API
    // (np. http://127.0.0.1:5001/v1) - strip ewentualny trailing /v1 i
    // dolep /v1/models. Bez tego probe trafiał w bare /v1 → 404 na vllm
    // i restart loop.
    let trimmed = url
        .trim_end_matches('/')
        .trim_end_matches("/v1/models")
        .trim_end_matches("/v1");
    let probe_url = if url.contains("/health") {
        url.to_string()
    } else {
        format!("{}/v1/models", trimmed)
    };

    let client = health_probe_client();
    let get = |url: &str| {
        let request = client.get(url);
        match bearer {
            Some(bearer) => request.bearer_auth(bearer),
            None => request,
        }
    };

    match get(&probe_url).timeout(timeout).send().await {
        Ok(resp) => {
            let status = resp.status();
            if status.is_success() {
                HealthStatus::Ok
            } else if status.as_u16() == 404 && !probe_url.contains("/health") {
                // Fallback: /v1/models nieobecne - probuj /health, potem /healthz
                // (konwencja k8s, np. SearXNG / kokoro wystawiaja /healthz).
                let mut last = HealthStatus::Degraded(format!("http {}", status));
                for path in ["/health", "/healthz", "/system_stats"] {
                    match get(&format!("{}{}", trimmed, path)).send().await {
                        Ok(r2) if r2.status().is_success() => return HealthStatus::Ok,
                        Ok(r2) => last = HealthStatus::Degraded(format!("http {}", r2.status())),
                        Err(e) => last = HealthStatus::Failed(format!("http error: {}", e)),
                    }
                }
                last
            } else {
                HealthStatus::Degraded(format!("http {}", status))
            }
        }
        Err(e) if e.is_timeout() => HealthStatus::Failed(format!("timeout: {}", e)),
        Err(e) if e.is_connect() => HealthStatus::Failed(format!("connect: {}", e)),
        Err(e) => HealthStatus::Failed(format!("http error: {}", e)),
    }
}

/// The key an external service's probe authenticates with: the one its chat
/// requests send (`external_provider_creds`). A server behind a key (vLLM with
/// `--api-key`) answered every anonymous probe with 401, a steady run of
/// failed logins in its own log. A subscription login is not a bearer for the
/// service's endpoint (its requests go to another URL), so it probes
/// anonymously as before.
fn external_probe_bearer(
    db: &DbPool,
    settings_cipher: &crate::crypto::SettingsCipher,
    service_id: i64,
) -> Option<String> {
    external_provider_creds(db, settings_cipher, service_id)
        .filter(|creds| creds.request_format.is_none() && creds.endpoint_override.is_none())
        .map(|creds| creds.api_key)
}

/// Health probe for external cloud providers (OpenAI, Anthropic, …). Every
/// provider endpoint is auth-gated and a key may be missing or wrong, so a
/// 401/403 still counts - and some providers expose no `/v1/models` (404). Any
/// HTTP response below 500 proves the provider is REACHABLE, which is "running"
/// for us. Only a 5xx or a transport error counts against it, and even then we
/// stay `Degraded` rather than `Failed` - the provider is user-owned, we never
/// restart it. `bearer` is the service's own key (`external_probe_bearer`).
async fn http_probe_external(url: &str, timeout: Duration, bearer: Option<&str>) -> HealthStatus {
    let trimmed = url
        .trim_end_matches('/')
        .trim_end_matches("/v1/models")
        .trim_end_matches("/v1");
    let probe_url = if url.contains("/health") {
        url.to_string()
    } else {
        format!("{}/v1/models", trimmed)
    };
    let client = health_probe_client();
    let mut request = client.get(&probe_url).timeout(timeout);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    match request.send().await {
        Ok(resp) if resp.status().as_u16() < 500 => HealthStatus::Ok,
        Ok(resp) => HealthStatus::Degraded(format!("provider http {}", resp.status())),
        Err(e) => HealthStatus::Degraded(format!("provider unreachable: {}", e)),
    }
}

/// Serializes "read the stored limits, then configure the limiter" so that the
/// last one to run always applies what the database holds at that moment: a
/// save that commits between a snapshot rebuild's read and its configure is
/// followed by its own apply, which then reads the newer row.
static LIMITS_APPLY: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Applies `max_concurrent` / `timeout_ms` of the stored row of one local
/// service to its limiter. A row that no longer exists is left alone.
pub(crate) fn apply_limits_from_row(db: &DbPool, node_id: &str, service_id: i64) {
    let _serialized = LIMITS_APPLY.lock().unwrap_or_else(|e| e.into_inner());
    let config_json = db
        .read()
        .ok()
        .and_then(|conn| services_repo::get(&conn, service_id).ok().flatten())
        .map(|row| row.config_json);
    let Some(config_json) = config_json else {
        return;
    };
    let meta = parse_backend_meta(&config_json);
    crate::services::limiter::configure(
        node_id,
        service_id,
        meta.max_concurrent,
        Duration::from_millis(meta.timeout_ms),
    );
}

/// The limits a config enforces, as the list shows them: the limiter's own
/// reading of `max_concurrent` (absent or 0 = `None`) and `timeout_ms` only
/// when the config sets it.
pub(crate) fn configured_limits(config_json: &str) -> (Option<u32>, Option<u64>) {
    let meta = parse_backend_meta(config_json);
    let timeout_ms = serde_json::from_str::<serde_json::Value>(config_json)
        .ok()
        .and_then(|v| v.get("timeout_ms").and_then(|t| t.as_u64()));
    (meta.max_concurrent, timeout_ms)
}

// ----- config_json materialisation ------------------------------------------

/// Materialised form of `services.config_json` consumed by the snapshot
/// builder. Numeric scalars are extracted into typed fields; every remaining
/// string-valued top-level entry is preserved in `extra_config` for the
/// transport-client glue (api keys, custom endpoints, request format, etc.).
#[derive(Debug, Clone, Default)]
pub(crate) struct BackendMeta {
    pub timeout_ms: u64,
    pub max_concurrent: Option<u32>,
    pub weight: u32,
    pub model_name_override: Option<String>,
    pub extra_config: HashMap<String, String>,
}

/// Parses optional `timeout_ms` / `max_concurrent` / `weight` /
/// `model_name_override` from `services.config_json` (a JSON object).
/// Missing or malformed fields fall back to documented defaults so the
/// routing path can rely on these values being populated unconditionally.
/// All string-valued top-level entries are also collected into
/// `extra_config` for transport-client materialisation.
fn parse_backend_meta(config_json: &str) -> BackendMeta {
    let parsed: serde_json::Value =
        serde_json::from_str(config_json).unwrap_or(serde_json::Value::Null);
    let obj = parsed.as_object();
    let timeout_ms = obj
        .and_then(|m| m.get("timeout_ms"))
        .and_then(|v| v.as_u64())
        .unwrap_or(30_000);
    let max_concurrent = obj
        .and_then(|m| m.get("max_concurrent"))
        .and_then(|v| v.as_u64())
        .filter(|v| *v > 0)
        .map(|v| v.min(u32::MAX as u64) as u32);
    let weight = obj
        .and_then(|m| m.get("weight"))
        .and_then(|v| v.as_u64())
        .map(|v| v.min(u32::MAX as u64) as u32)
        .unwrap_or(100);
    let model_name_override = obj
        .and_then(|m| m.get("model_name_override"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let mut extra_config = HashMap::new();
    if let Some(map) = obj {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                // model_name_override is already typed above; keep extra_config
                // strictly for transport-client knobs to avoid double-write
                // confusion at consumer side.
                if k == "model_name_override" {
                    continue;
                }
                extra_config.insert(k.clone(), s.to_string());
            }
        }
    }

    BackendMeta {
        timeout_ms,
        max_concurrent,
        weight,
        model_name_override,
        extra_config,
    }
}

// ----- Tests ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::AuditLogFilters;
    use crate::services_repo::services::{DeployMethod, NewService};
    use std::sync::Arc;

    fn open_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::db::migrations::run(&conn).unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn ports_for_test(lo: u16, hi: u16) -> Arc<PortAllocator> {
        Arc::new(PortAllocator::new((lo, hi), Default::default()).unwrap())
    }

    fn cipher_for_test() -> Arc<crate::crypto::SettingsCipher> {
        Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]))
    }

    fn cfg(
        interval_ms: u64,
        max_restart: u32,
        backoff_max_ms: u64,
    ) -> crate::config::ServicesRuntimeConfig {
        crate::config::ServicesRuntimeConfig {
            port_range: (50_000, 50_100),
            health_check_interval_ms: interval_ms,
            max_restart_attempts: max_restart,
            restart_backoff_max_ms: backoff_max_ms,
        }
    }

    /// Infra liveness asks one question: is anything listening. A 404 from a
    /// container that has no root route still proves the container is up, and
    /// treating it as failure would restart healthy services in a loop.
    #[tokio::test]
    async fn infra_probe_accepts_any_http_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });

        assert!(matches!(
            infra_probe(port, Duration::from_secs(2)).await,
            HealthStatus::Ok
        ));
    }

    /// The case that went unnoticed for hours: the container is gone, the row
    /// still reads `running`, and Core keeps routing to a dead port.
    #[tokio::test]
    async fn infra_probe_fails_when_nothing_listens() {
        // Bind then drop, so the port is known-free rather than guessed.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        assert!(matches!(
            infra_probe(port, Duration::from_secs(2)).await,
            HealthStatus::Failed(_)
        ));
    }

    #[tokio::test]
    async fn http_probe_ok_on_200() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await;
            }
        });
        let url = format!("http://{}", addr);
        let h = http_probe(&url, Duration::from_secs(2), None).await;
        assert_eq!(h, HealthStatus::Ok);
    }

    /// An engine that answers no route without a bearer is healthy only to a
    /// probe that carries it: the anonymous probe reads its 401 as degraded.
    #[tokio::test]
    async fn http_probe_carries_the_bearer_of_a_gated_engine() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 2048];
                let read = stream.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase();
                let answer: &[u8] = if request.contains("authorization: bearer secret-token") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = stream.write_all(answer).await;
            }
        });
        let url = format!("http://{}", addr);
        let timeout = Duration::from_secs(2);
        assert_eq!(
            http_probe(&url, timeout, Some("secret-token")).await,
            HealthStatus::Ok
        );
        assert!(matches!(
            http_probe(&url, timeout, None).await,
            HealthStatus::Degraded(_)
        ));
        assert!(matches!(
            http_probe(&url, timeout, Some("another-token")).await,
            HealthStatus::Degraded(_)
        ));
    }

    /// The external probe authenticates with the key the service's chat
    /// requests send; a subscription login (Codex blob, other URL) does not.
    #[tokio::test]
    async fn the_external_probe_sends_the_services_own_key() {
        let db = open_db();
        let cipher = cipher_for_test();
        let insert = |engine: &str, config: serde_json::Value| {
            let mut row =
                NewService::minimal(engine, DeployMethod::External, Transport::ExternalHttp);
            row.config_json = config.to_string();
            let conn = db.write().unwrap();
            crate::services_repo::services::insert(&conn, &row).unwrap()
        };
        let keyed = insert(
            "vllm",
            serde_json::json!({ "api_key": cipher.encrypt("sk-local").unwrap() }),
        );
        let subscription = insert(
            "openai",
            serde_json::json!({
                "api_key": cipher.encrypt("{\"tokens\":{}}").unwrap(),
                "auth_mode": "subscription",
            }),
        );
        let keyless = insert("vllm", serde_json::json!({}));
        assert_eq!(
            external_probe_bearer(&db, &cipher, keyed).as_deref(),
            Some("sk-local")
        );
        assert_eq!(external_probe_bearer(&db, &cipher, subscription), None);
        assert_eq!(external_probe_bearer(&db, &cipher, keyless), None);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 2048];
                let read = stream.read(&mut buf).await.unwrap_or(0);
                let _ = seen_tx.send(String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase());
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });
        let url = format!("http://{addr}/v1");
        let timeout = Duration::from_secs(2);
        assert_eq!(
            http_probe_external(&url, timeout, Some("sk-local")).await,
            HealthStatus::Ok
        );
        assert!(seen_rx
            .recv()
            .await
            .unwrap()
            .contains("authorization: bearer sk-local"));
        assert_eq!(
            http_probe_external(&url, timeout, None).await,
            HealthStatus::Ok
        );
        assert!(!seen_rx.recv().await.unwrap().contains("authorization:"));
    }

    #[tokio::test]
    async fn http_probe_failed_on_unreachable() {
        // Bind a port then drop the listener to ensure the address is closed.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let url = format!("http://{}", addr);
        let h = http_probe(&url, Duration::from_millis(500), None).await;
        assert!(matches!(h, HealthStatus::Failed(_)), "got {:?}", h);
    }

    #[test]
    fn restart_state_backoff_doubles() {
        let mut s = RestartState::new(Duration::from_secs(1));
        let cap = Duration::from_secs(60);
        s.record_attempt(cap);
        assert_eq!(s.next_backoff, Duration::from_secs(2));
        s.record_attempt(cap);
        assert_eq!(s.next_backoff, Duration::from_secs(4));
        s.record_attempt(cap);
        assert_eq!(s.next_backoff, Duration::from_secs(8));
        assert_eq!(s.attempts, 3);
    }

    #[test]
    fn restart_state_caps_at_max() {
        let mut s = RestartState::new(Duration::from_secs(1));
        let cap = Duration::from_secs(60);
        for _ in 0..20 {
            s.record_attempt(cap);
        }
        assert_eq!(s.next_backoff, cap);
    }

    #[tokio::test]
    async fn permanent_failure_after_max_attempts() {
        let db = open_db();
        let ports = ports_for_test(50_500, 50_510);
        let conf = cfg(1_000, 2, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        // Insert a row that will never come back: an http_direct entry pointed
        // at a closed port, so respawn() will also fail because the manifest
        // is not in the global registry.
        let id = {
            let conn = db.write().unwrap();
            services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "supervisor-bogus".into(),
                    category: "llm".into(),
                    display_name: "supervisor-bogus".into(),
                    deploy_method: DeployMethod::Docker,
                    transport: Transport::HttpDirect,
                    status: ServiceStatus::Running,
                    pinned: false,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: Some(1),
                    sidecar_quic_port: None,
                    endpoint_url: Some("http://127.0.0.1:1".into()),
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap()
        };

        // Drive the supervisor manually. With HEALTH_FAILURE_THRESHOLD=3 and
        // max_restart_attempts=2, the sequence is: calls 1-2 only bump
        // consecutive_failures (no restart yet), call 3 fires restart attempt
        // #1, call 4 fires restart attempt #2, call 5 finds attempts >= max
        // and marks the row permanently `failed` without a further respawn.
        for _ in 0..5 {
            let svc = {
                let conn = db.read().unwrap();
                services_repo::get(&conn, id).unwrap().unwrap()
            };
            sup.apply_health(&svc, HealthStatus::Failed("test".into()), true)
                .await;
            // Bypass backoff timing: force-reset last_attempt so the next call
            // proceeds immediately.
            {
                let mut g = sup.restart_state.lock().await;
                if let Some(s) = g.get_mut(&id) {
                    s.last_attempt = Some(Instant::now() - Duration::from_secs(3_600));
                }
            }
        }

        let final_status = {
            let conn = db.read().unwrap();
            services_repo::get(&conn, id).unwrap().unwrap().status
        };
        assert_eq!(final_status, ServiceStatus::Failed);

        // Every respawn attempt must leave an audit trail (`service.restart_attempted`,
        // one row per attempt) and the permanent-failure transition must leave
        // exactly one `service.restart_failed` row referencing the same service.
        let resource = format!("service:{}", id);
        let attempted = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("service.restart_attempted".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .unwrap()
        .into_iter()
        .filter(|e| e.resource.as_deref() == Some(resource.as_str()))
        .collect::<Vec<_>>();
        assert_eq!(
            attempted.len(),
            2,
            "expected one service.restart_attempted row per respawn attempt, got {:?}",
            attempted
        );
        // `list_audit_logs` orders newest-first; sort ascending by id so
        // `attempt_number` can be checked against arrival order.
        let mut attempted = attempted;
        attempted.sort_by_key(|e| e.id);
        for (idx, entry) in attempted.iter().enumerate() {
            assert_eq!(entry.node_id.as_deref(), Some("test-node"));
            let details: serde_json::Value =
                serde_json::from_str(entry.details.as_deref().unwrap_or("{}")).unwrap();
            assert_eq!(
                details["attempt_number"].as_u64(),
                Some((idx + 1) as u64),
                "attempt_number must reflect the ordinal of this restart attempt"
            );
            assert!(
                details["backoff_ms"].as_u64().is_some(),
                "backoff_ms must be recorded"
            );
        }

        let failed = repository::list_audit_logs(
            &db,
            &AuditLogFilters {
                action: Some("service.restart_failed".to_string()),
                ..Default::default()
            },
            0,
            100,
        )
        .unwrap()
        .into_iter()
        .filter(|e| e.resource.as_deref() == Some(resource.as_str()))
        .collect::<Vec<_>>();
        assert_eq!(
            failed.len(),
            1,
            "permanent failure must leave exactly one service.restart_failed row, got {:?}",
            failed
        );
        let failed_details: serde_json::Value =
            serde_json::from_str(failed[0].details.as_deref().unwrap_or("{}")).unwrap();
        assert_eq!(failed_details["attempts_made"].as_u64(), Some(2));
        assert_eq!(failed_details["max_restart_attempts"].as_u64(), Some(2));
        assert_eq!(failed[0].node_id.as_deref(), Some("test-node"));
    }

    /// A row left in `deploying` by a Core restart is invisible to every later
    /// supervisor pass, so the boot tick has to close it. Rows the supervisor
    /// does watch must not be touched.
    #[tokio::test]
    async fn boot_fails_rows_stuck_in_deploying() {
        let db = open_db();
        let (sup, _rx) = Supervisor::new(
            &cfg(1_000, 5, 60_000),
            db.clone(),
            ports_for_test(50_700, 50_710),
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        let mut row = NewService::minimal("stuck", DeployMethod::Docker, Transport::HttpDirect);
        row.status = ServiceStatus::Deploying;
        let (stuck, running) = {
            let conn = db.write().unwrap();
            let stuck = services_repo::insert(&conn, &row).unwrap();
            let mut ok = NewService::minimal("ok", DeployMethod::Docker, Transport::HttpDirect);
            ok.status = ServiceStatus::Running;
            let running = services_repo::insert(&conn, &ok).unwrap();
            (stuck, running)
        };

        sup.fail_interrupted_deploys().await.unwrap();

        let conn = db.read().unwrap();
        assert_eq!(
            services_repo::get(&conn, stuck).unwrap().unwrap().status,
            ServiceStatus::Failed
        );
        assert_eq!(
            services_repo::get(&conn, running).unwrap().unwrap().status,
            ServiceStatus::Running
        );
    }

    #[tokio::test]
    async fn snapshot_includes_alive_only() {
        let db = open_db();
        let ports = ports_for_test(50_600, 50_610);
        let conf = cfg(1_000, 5, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        let (alive, stopped) = {
            let conn = db.write().unwrap();
            let a = services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "alive".into(),
                    category: "llm".into(),
                    display_name: "alive".into(),
                    deploy_method: DeployMethod::NativeEmbedded,
                    transport: Transport::Embedded,
                    status: ServiceStatus::Running,
                    pinned: false,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap();
            let s = services_repo::insert(
                &conn,
                &NewService::minimal("stopped", DeployMethod::NativeEmbedded, Transport::Embedded),
            )
            .unwrap();
            services_repo::update_status(&conn, s, ServiceStatus::Stopped).unwrap();
            (a, s)
        };

        let snap = sup.build_snapshot().await.unwrap();
        let ids: Vec<i64> = snap.services.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![alive]);
        assert!(!ids.contains(&stopped));
    }

    #[tokio::test]
    async fn a_snapshot_rebuild_applies_max_concurrent_to_the_limiter() {
        let db = open_db();
        let conf = cfg(1_000, 5, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports_for_test(50_620, 50_630),
            cipher_for_test(),
            "limiter-snapshot-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );
        let id = {
            let conn = db.write().unwrap();
            let mut svc =
                NewService::minimal("limited", DeployMethod::NativeEmbedded, Transport::Embedded);
            svc.status = ServiceStatus::Running;
            svc.config_json = r#"{"max_concurrent":3,"timeout_ms":1500}"#.into();
            services_repo::insert(&conn, &svc).unwrap()
        };

        sup.build_snapshot().await.unwrap();
        let limiter = crate::services::limiter::limiter_for("limiter-snapshot-node", id);
        assert_eq!(limiter.limit(), Some(3));

        // A changed config resizes the same limiter in place.
        {
            let conn = db.write().unwrap();
            conn.execute(
                "UPDATE services SET config_json = ?1 WHERE id = ?2",
                rusqlite::params![r#"{"max_concurrent":5}"#, id],
            )
            .unwrap();
        }
        sup.build_snapshot().await.unwrap();
        assert_eq!(limiter.limit(), Some(5));

        // Removing the key lifts the limit: a missing `max_concurrent` means
        // no limit, as it did before the limit existed.
        {
            let conn = db.write().unwrap();
            conn.execute(
                "UPDATE services SET config_json = '{}' WHERE id = ?1",
                rusqlite::params![id],
            )
            .unwrap();
        }
        sup.build_snapshot().await.unwrap();
        assert_eq!(limiter.limit(), None);
    }

    #[test]
    fn a_zero_max_concurrent_reads_as_not_set() {
        assert_eq!(
            parse_backend_meta(r#"{"max_concurrent":0}"#).max_concurrent,
            None
        );
    }

    #[tokio::test]
    async fn clear_restart_state_on_recovery() {
        let db = open_db();
        let ports = ports_for_test(50_700, 50_710);
        let conf = cfg(1_000, 5, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        let id = {
            let conn = db.write().unwrap();
            services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "recover".into(),
                    category: "llm".into(),
                    display_name: "recover".into(),
                    deploy_method: DeployMethod::NativeEmbedded,
                    transport: Transport::Embedded,
                    status: ServiceStatus::Running,
                    pinned: false,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap()
        };

        let svc = {
            let conn = db.read().unwrap();
            services_repo::get(&conn, id).unwrap().unwrap()
        };
        sup.apply_health(&svc, HealthStatus::Failed("blip".into()), false)
            .await;
        // Force-insert restart state to verify recovery clears it.
        {
            let mut g = sup.restart_state.lock().await;
            g.insert(id, RestartState::new(Duration::from_secs(1)));
        }
        sup.apply_health(&svc, HealthStatus::Ok, true).await;
        let g = sup.restart_state.lock().await;
        assert!(!g.contains_key(&id), "state must be cleared after recovery");
    }

    #[test]
    fn parse_backend_meta_returns_defaults_for_empty_object() {
        let meta = parse_backend_meta("{}");
        assert_eq!(meta.timeout_ms, 30_000);
        assert_eq!(meta.max_concurrent, None, "a missing key means no limit");
        assert_eq!(meta.weight, 100);
        assert!(meta.model_name_override.is_none());
        assert!(meta.extra_config.is_empty());
    }

    #[test]
    fn parse_backend_meta_reads_overrides() {
        let json = r#"{"timeout_ms":60000,"max_concurrent":4,"weight":50,"model_name_override":"alias-x"}"#;
        let meta = parse_backend_meta(json);
        assert_eq!(meta.timeout_ms, 60_000);
        assert_eq!(meta.max_concurrent, Some(4));
        assert_eq!(meta.weight, 50);
        assert_eq!(meta.model_name_override.as_deref(), Some("alias-x"));
        // model_name_override is consumed into the typed field; it must not
        // also leak into extra_config.
        assert!(!meta.extra_config.contains_key("model_name_override"));
    }

    #[test]
    fn parse_backend_meta_tolerates_invalid_json() {
        let meta = parse_backend_meta("not-json");
        assert_eq!(meta.timeout_ms, 30_000);
        assert_eq!(meta.max_concurrent, None, "a missing key means no limit");
        assert_eq!(meta.weight, 100);
        assert!(meta.model_name_override.is_none());
        assert!(meta.extra_config.is_empty());
    }

    #[test]
    fn parse_backend_meta_extracts_string_values() {
        let json = r#"{
            "api_key": "sk-xxx",
            "custom_endpoint": "/v1",
            "request_format": "openai",
            "timeout_ms": 5000,
            "max_concurrent": 8
        }"#;
        let meta = parse_backend_meta(json);
        assert_eq!(meta.timeout_ms, 5_000);
        assert_eq!(meta.max_concurrent, Some(8));
        assert_eq!(
            meta.extra_config.get("api_key").map(String::as_str),
            Some("sk-xxx")
        );
        assert_eq!(
            meta.extra_config.get("custom_endpoint").map(String::as_str),
            Some("/v1")
        );
        assert_eq!(
            meta.extra_config.get("request_format").map(String::as_str),
            Some("openai")
        );
        // Numeric fields must not appear in extra_config.
        assert!(!meta.extra_config.contains_key("timeout_ms"));
        assert!(!meta.extra_config.contains_key("max_concurrent"));
    }

    #[tokio::test]
    async fn snapshot_find_service_for_model_resolves_via_models_index() {
        let db = open_db();
        let ports = ports_for_test(50_800, 50_810);
        let conf = cfg(1_000, 5, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        let svc_id = {
            let conn = db.write().unwrap();
            let id = services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "llama-cpp".into(),
                    category: "llm".into(),
                    display_name: "llama-cpp".into(),
                    deploy_method: DeployMethod::NativeEmbedded,
                    transport: Transport::Embedded,
                    status: ServiceStatus::Running,
                    pinned: false,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: r#"{"timeout_ms":45000,"weight":75}"#.into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap();
            crate::services_repo::models::insert(
                &conn,
                &crate::services_repo::models::NewModel {
                    service_id: id,
                    model_name: "qwen3-0_8b".into(),
                    display_name: Some("Qwen 3 0.8B".into()),
                    capabilities: "[]".into(),
                    context_length: None,
                    quantization: None,
                    is_default: true,
                },
            )
            .unwrap();
            id
        };

        let snap = sup.build_snapshot().await.unwrap();
        let entry = snap
            .find_service_for_model("qwen3-0_8b")
            .expect("snapshot must resolve known model");
        assert_eq!(entry.id, svc_id);
        assert_eq!(entry.timeout_ms, 45_000);
        assert_eq!(entry.weight, 75);
        assert_eq!(entry.max_concurrent, None);
        assert!(snap.find_service_for_model("nope").is_none());
    }

    // ---- N4: pinned auto-start at boot --------------------------------------

    #[tokio::test]
    async fn auto_start_pinned_service_at_boot() {
        let db = open_db();
        let ports = ports_for_test(50_900, 50_910);
        let conf = cfg(60_000, 1, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        // Insert a pinned, stopped service with an engine_id absent from the
        // global manifest registry. respawn() will fail, but auto_start_pinned
        // must still try (and flip the row to Failed) - proving the pinned
        // path was exercised.
        let id = {
            let conn = db.write().unwrap();
            let id = services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "supervisor-pinned-bogus".into(),
                    category: "llm".into(),
                    display_name: "supervisor-pinned-bogus".into(),
                    deploy_method: DeployMethod::Docker,
                    transport: Transport::HttpDirect,
                    status: ServiceStatus::Stopped,
                    pinned: true,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap();
            id
        };

        sup.auto_start_pinned().await.unwrap();

        // Detached deploy task pisze końcowy status async - test pollu z
        // krótkim timeoutem żeby się dowiedzieć kiedy task dobiegnie.
        // respawn() na bogus engine_id padnie szybko (zanim się dotknie
        // Docker/python), więc 2s timeout z marżą wystarcza.
        let final_status = poll_until_terminal(&db, id, Duration::from_secs(2)).await;
        // respawn() on an unknown engine flips the row to Failed; the key
        // assertion is that status moved away from Stopped - the pinned
        // path ran.
        assert_eq!(final_status, ServiceStatus::Failed);
    }

    async fn poll_until_terminal(db: &DbPool, id: i64, timeout: Duration) -> ServiceStatus {
        let deadline = Instant::now() + timeout;
        loop {
            let status = {
                let conn = db.read().unwrap();
                services_repo::get(&conn, id).unwrap().unwrap().status
            };
            if matches!(status, ServiceStatus::Running | ServiceStatus::Failed) {
                return status;
            }
            if Instant::now() >= deadline {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn auto_start_skips_paused_pinned() {
        let db = open_db();
        let ports = ports_for_test(50_920, 50_930);
        let conf = cfg(60_000, 1, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        let id = {
            let conn = db.write().unwrap();
            services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "supervisor-pinned-paused".into(),
                    category: "llm".into(),
                    display_name: "supervisor-pinned-paused".into(),
                    deploy_method: DeployMethod::Docker,
                    transport: Transport::HttpDirect,
                    status: ServiceStatus::Stopped,
                    pinned: true,
                    paused: true,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap()
        };

        sup.auto_start_pinned().await.unwrap();

        // Paused pinned must NOT have been touched - status stays Stopped.
        let row = {
            let conn = db.read().unwrap();
            services_repo::get(&conn, id).unwrap().unwrap()
        };
        assert_eq!(row.status, ServiceStatus::Stopped);
        assert!(row.paused);
    }

    #[tokio::test]
    async fn auto_start_skips_running_pinned() {
        let db = open_db();
        let ports = ports_for_test(50_940, 50_950);
        let conf = cfg(60_000, 1, 60_000);
        let (sup, _rx) = Supervisor::new(
            &conf,
            db.clone(),
            ports,
            cipher_for_test(),
            "test-node".to_string(),
            Arc::new(MeshServicesRegistry::new()),
            Arc::new(LiveHandlesCache::new()),
        );

        let id = {
            let conn = db.write().unwrap();
            services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "supervisor-pinned-running".into(),
                    category: "llm".into(),
                    display_name: "supervisor-pinned-running".into(),
                    deploy_method: DeployMethod::Docker,
                    transport: Transport::HttpDirect,
                    status: ServiceStatus::Running,
                    pinned: true,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap()
        };

        sup.auto_start_pinned().await.unwrap();

        // Already-Running pinned must be left alone - no respawn attempt.
        let final_status = {
            let conn = db.read().unwrap();
            services_repo::get(&conn, id).unwrap().unwrap().status
        };
        assert_eq!(final_status, ServiceStatus::Running);
    }

    // ---- N7.2: live-handles reconcile ----------------------------------------

    fn build_supervisor_with_registry(
        db: DbPool,
    ) -> (Supervisor, Arc<MeshServicesRegistry>, Arc<LiveHandlesCache>) {
        let ports = ports_for_test(51_000, 51_010);
        let conf = cfg(60_000, 1, 60_000);
        let registry = Arc::new(MeshServicesRegistry::new());
        let cache = Arc::new(LiveHandlesCache::new());
        let (sup, _rx) = Supervisor::new(
            &conf,
            db,
            ports,
            cipher_for_test(),
            "local-node".to_string(),
            registry.clone(),
            cache.clone(),
        );
        (sup, registry, cache)
    }

    #[tokio::test]
    async fn reconcile_inserts_handle_for_new_local_service() {
        let db = open_db();
        let (sup, registry, cache) = build_supervisor_with_registry(db.clone());

        let svc_id = {
            let conn = db.write().unwrap();
            services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "llama-cpp".into(),
                    category: "llm".into(),
                    display_name: "llama-local".into(),
                    deploy_method: DeployMethod::NativeEmbedded,
                    transport: Transport::Embedded,
                    status: ServiceStatus::Running,
                    pinned: false,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap()
        };

        sup.reconcile_handles().await;

        // Local snapshot was republished.
        assert_eq!(registry.local().services.len(), 1);
        // Handle was built and inserted under the local node id.
        assert_eq!(cache.len(), 1);
        assert!(cache.get("local-node", svc_id).is_some());
    }

    #[tokio::test]
    async fn a_new_handle_is_limited_before_the_first_snapshot_rebuild() {
        let db = open_db();
        let (sup, _registry, cache) = build_supervisor_with_registry(db.clone());
        let svc_id = {
            let conn = db.write().unwrap();
            let mut svc = NewService::minimal(
                "llama-cpp",
                DeployMethod::NativeEmbedded,
                Transport::Embedded,
            );
            svc.status = ServiceStatus::Running;
            svc.config_json = r#"{"max_concurrent":2,"timeout_ms":4000}"#.into();
            services_repo::insert(&conn, &svc).unwrap()
        };

        sup.reconcile_handles().await;

        assert!(cache.get("local-node", svc_id).is_some());
        let limiter = crate::services::limiter::limiter_for("local-node", svc_id);
        assert_eq!(limiter.limit(), Some(2), "no snapshot was built yet");
    }

    #[tokio::test]
    async fn reconcile_drops_handle_for_removed_service() {
        let db = open_db();
        let (sup, _registry, cache) = build_supervisor_with_registry(db.clone());

        let svc_id = {
            let conn = db.write().unwrap();
            services_repo::insert(
                &conn,
                &NewService {
                    engine_id: "llama-cpp".into(),
                    category: "llm".into(),
                    display_name: "llama-local".into(),
                    deploy_method: DeployMethod::NativeEmbedded,
                    transport: Transport::Embedded,
                    status: ServiceStatus::Running,
                    pinned: false,
                    paused: false,
                    runtime_pid: None,
                    runtime_port: None,
                    sidecar_quic_port: None,
                    endpoint_url: None,
                    config_json: "{}".into(),
                    active_deploy_id: String::new(),
                    last_deploy_id: String::new(),
                    deployment_progress_pct: 0,
                    deployed_source_hash: String::new(),
                },
            )
            .unwrap()
        };

        sup.reconcile_handles().await;
        assert_eq!(cache.len(), 1);

        // Delete the row and reconcile again - handle must be dropped.
        {
            let conn = db.write().unwrap();
            services_repo::delete(&conn, svc_id).unwrap();
        }
        sup.reconcile_handles().await;

        assert_eq!(cache.len(), 0);
        assert!(cache.get("local-node", svc_id).is_none());
    }

    #[tokio::test]
    async fn reconcile_inserts_handle_for_remote_service_in_registry() {
        let db = open_db();
        let (sup, registry, cache) = build_supervisor_with_registry(db.clone());

        // Inject a remote node's snapshot directly - the supervisor must pick
        // it up from the registry and build a handle on next reconcile. The
        // transport must be `sidecar_quic` (or `external_http`) for a remote
        // row: embedded / http_direct are local-only and the reconcile filter
        // skips them on remote nodes.
        let remote_svc = tentaflow_protocol::ServiceInfo {
            id: 42,
            node_id: "peerB".to_string(),
            engine_id: "vllm".to_string(),
            category: "llm".to_string(),
            display_name: "peer-vllm".to_string(),
            deploy_method: "native_python_bundle".to_string(),
            transport: "sidecar_quic".to_string(),
            status: "running".to_string(),
            pinned: false,
            paused: false,
            runtime_pid: None,
            runtime_port: Some(9100),
            sidecar_quic_port: Some(9101),
            endpoint_url: None,
            restart_count: 0,
            health_last_err: None,
            active_deploy_id: String::new(),
            last_deploy_id: String::new(),
            deployment_progress_pct: 0,
            progress_message: None,
            usage_json: None,
            usage_updated_at: None,
            models: vec![tentaflow_protocol::ServiceModelEntry {
                model_name: "qwen-tiny".into(),
                display_name: None,
                capabilities: Vec::new(),
                context_length: None,
                quantization: None,
                is_default: true,
                service_surfaces: Vec::new(),
            }],
            update_available: false,
            created_at: "2026-01-01 00:00:00".into(),
            updated_at: "2026-01-01 00:00:00".into(),
            request_time_parameters: Default::default(),
            gpu_selection: String::new(),
            limits_editable: false,
            max_concurrent: None,
            timeout_ms: None,
            cluster_deployment_id: String::new(),
            cluster_coordinator_node_id: String::new(),
        };
        registry.replace_node("peerB".into(), vec![remote_svc]);

        sup.reconcile_handles().await;

        assert!(cache.get("peerB", 42).is_some());
    }
}
