// ============ File: services/handles_cache.rs — Live runtime handles derived from snapshot ============
//
// Skeleton wprowadzony w kroku N7.1c. Ten moduł trzyma jeden lock-free DashMap
// `(node_id, service_id) -> BackendHandle`, ktory jest derived state z
// `ServicesSnapshot`. Lifecycle (insert/drop diff) bedzie spawnowany przez
// supervisor w kroku N7.2; routing call sites migruja na `get_for_model`
// w kroku N7.3. W N7.1 nikt jeszcze nie inserts/lookupuje — pusty cache.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use dashmap::DashMap;
use tentaflow_protocol::ServiceInfo;
use tokio::task::JoinHandle;

use crate::config::ConnectionType;
use crate::services::backend::client::BackendClient;
use crate::services::limiter::limiter_for;
use crate::services::mesh_registry::MeshServicesRegistry;
use crate::services::runtime::quic_handle::{QuicServiceHandle, QuicServiceState};
use crate::services::runtime::CircuitBreakerConfig;
use crate::services::transport::Transport;

/// Timeout pojedynczego requestu inferencyjnego (chat/embeddings/rerank/transcription)
/// do backendu LLM. Budżet jest PER-CALL: jeden chat/extraction może trwać do 600 s,
/// a w pętli RAG każda iteracja to osobny request z własnym, świeżym budżetem — nie
/// istnieje globalna ściana czasu, w którą musi zmieścić się suma wszystkich wywołań.
const INFERENCE_TIMEOUT_MS: u64 = 600_000;

/// Live runtime handle dla pojedynczej (node_id, service_id) pary. Jednolity
/// enum nad trzema kanalami transportu uzywanymi przez routing path.
#[derive(Clone)]
pub enum BackendHandle {
    /// HTTP backend (vLLM, ollama, OpenAI-compatible). Stan trzyma
    /// `BackendClient` (circuit breaker + reqwest pool).
    Http(Arc<BackendClient>),
    /// QUIC sidecar backend (Python bundles za rust sidecarem). Stan
    /// (connecting/connected/disconnected) trzyma `QuicServiceHandle`;
    /// reconnect loop spawnowany przez supervisor (krok N7.2).
    Quic(Arc<QuicServiceHandle>),
    /// In-process embedded engine (llama.cpp, MLX, sherpa-onnx itp.). Brak
    /// kanalu sieciowego — dispatch idzie bezposrednio do silnika
    /// po `model_name` (LLM/embeddings → `LocalInferenceManager`,
    /// STT → `SttManager`) lub po `engine_id` (TTS → `TtsManager` keys
    /// engines pod manifestowym `engine.id`, np. "apple-tts").
    Embedded {
        model_name: String,
        node_id: String,
        engine_id: String,
    },
}

impl BackendHandle {
    /// Czy handle jest gotowy do obsługi requestu w tej chwili.
    /// HTTP/Embedded są zawsze "alive" (stan polaczenia trzymamy w Quic).
    /// Dla QUIC sprawdzamy czy `client` jest ustawiony przez reconnect loop.
    pub fn is_alive(&self) -> bool {
        match self {
            BackendHandle::Http(_) => true,
            BackendHandle::Embedded { .. } => true,
            BackendHandle::Quic(handle) => {
                // `client` siedzi pod async RwLock; tu tylko fast-path. Kiedy
                // reconnect loop jeszcze nie ustawil clienta, traktujemy jako
                // not-alive bez blokowania na await.
                handle
                    .client
                    .try_read()
                    .map(|c| c.is_some())
                    .unwrap_or(false)
            }
        }
    }

    /// Sygnal shutdown. Dla QUIC propaguje do reconnect loop'u; dla pozostalych
    /// jest no-op (HTTP nie ma loop'u, embedded zatrzymuje sie wraz z procesem).
    pub fn shutdown(&self) {
        if let BackendHandle::Quic(handle) = self {
            handle.shutdown();
        }
    }

    /// Stabilny opis "gdzie ten handle wskazuje" dla wykrywania zmian
    /// adresu po stronie supervisor reconcile_handles. Gdy serwis padl
    /// i respawn dostal nowy port z alokatora, signature nowego desired
    /// stanu rozni sie od cached → reconcile rebuild. Bez tego routing
    /// trafial na zwolniony port (zombie z poprzedniego attempta).
    pub fn endpoint_signature(&self) -> String {
        match self {
            BackendHandle::Http(client) => {
                format!("http:{}{}", client.url(), client.auth_marker())
            }
            BackendHandle::Quic(h) => format!("quic:{}", h.config.url),
            BackendHandle::Embedded {
                engine_id,
                model_name,
                ..
            } => {
                format!("embedded:{engine_id}:{model_name}")
            }
        }
    }
}

/// Lock-free cache live handlow keyed by `(node_id, service_id)`. Lokalne i
/// zdalne serwisy zywą w jednej mapie — supervisor rozne nie rozdziela
/// klucza, decyduje wlasciciel snapshotu.
pub struct LiveHandlesCache {
    handles: Arc<DashMap<(String, i64), BackendHandle>>,
}

impl Default for LiveHandlesCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveHandlesCache {
    pub fn new() -> Self {
        Self {
            handles: Arc::new(DashMap::new()),
        }
    }

    pub fn insert(&self, node_id: String, service_id: i64, handle: BackendHandle) {
        if let Some(prev) = self.handles.insert((node_id, service_id), handle) {
            // Stara wersja (np. po endpoint flip) powinna zostac zatrzymana
            // zanim ten Arc upadnie — tu mamy ostatni moment zeby wyslac
            // shutdown signal do QUIC reconnect loop'u poprzedniego handle.
            prev.shutdown();
        }
    }

    pub fn upsert_service_info(
        &self,
        svc: &ServiceInfo,
        creds: Option<ExternalProviderCreds>,
    ) -> Result<()> {
        // Snapshot-driven inserts (mesh sync) pass `creds = None` — the
        // broadcast `ServiceInfo` carries no secrets. The owning node's deploy
        // handler resolves the decrypted external-provider creds itself;
        // without them the seeded handle would dispatch unauthenticated until
        // (and past) the next supervisor reconcile, whose endpoint-signature
        // compare cannot repair a same-URL creds-less handle.
        let handle = build_handle(svc, creds)?;
        let quic_inner = match &handle {
            BackendHandle::Quic(h) => Some(h.clone()),
            _ => None,
        };
        self.insert(svc.node_id.clone(), svc.id, handle);
        if let Some(qh) = quic_inner {
            spawn_quic_reconnect_loop(qh);
        }
        Ok(())
    }

    pub fn get(&self, node_id: &str, service_id: i64) -> Option<BackendHandle> {
        self.handles
            .get(&(node_id.to_string(), service_id))
            .map(|e| e.value().clone())
    }

    pub fn remove(&self, node_id: &str, service_id: i64) -> Option<BackendHandle> {
        self.handles
            .remove(&(node_id.to_string(), service_id))
            .map(|(_, v)| v)
    }

    /// Find handle for `model_name` across local + remote nodes by walking
    /// `registry.unique_models()` first match. Returns `None` jezeli model
    /// nie wystepuje w zadnym snapshocie albo handle jeszcze nie zostal
    /// zarejestrowany w cache (race window startup-time).
    pub fn get_for_model(
        &self,
        model_name: &str,
        registry: &MeshServicesRegistry,
    ) -> Option<BackendHandle> {
        let owner = registry.find_node_for_model(model_name)?;
        // Per (node_id, service_id) — szukamy w services tego node'a service
        // ktory eksponuje ten model_name.
        let svc_id = registry
            .visible_services()
            .into_iter()
            .find(|s| s.node_id == owner && s.models.iter().any(|m| m.model_name == model_name))
            .map(|s| s.id)?;
        self.get(&owner, svc_id)
    }

    /// Wszystkie aktualne klucze cache. Uzywane przez supervisor w kroku N7.2
    /// do diff'a snapshot'u (insert nowe, remove znikniete).
    pub fn keys(&self) -> Vec<(String, i64)> {
        self.handles.iter().map(|e| e.key().clone()).collect()
    }

    pub fn len(&self) -> usize {
        self.handles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }
}

/// Buduje `BackendHandle` dla `ServiceInfo`. **Nie spawnuje reconnect loop'u**
/// dla QUIC — supervisor robi to osobnym taskiem w kroku N7.2 zaraz po
/// `insert`. Embedded nie wymaga zadnej infrastruktury sieciowej.
/// Node-local materialisation extras for an external cloud provider, resolved by
/// the supervisor from the local `services.config_json`. They never travel on the
/// broadcast `ServiceInfo`, so only the owning node holds them. `api_key` is the
/// DECRYPTED key (or the pasted subscription auth blob); `request_format` +
/// `endpoint_override` redirect subscription providers (e.g. OpenAI ChatGPT plan
/// → Codex Responses backend) to their non-standard endpoint.
#[derive(Debug, Clone, Default)]
pub struct ExternalProviderCreds {
    pub api_key: String,
    pub request_format: Option<String>,
    pub endpoint_override: Option<String>,
}

/// Buduje `BackendHandle` dla `ServiceInfo`. **Nie spawnuje reconnect loop'u**
/// dla QUIC — supervisor robi to osobnym taskiem w kroku N7.2 zaraz po
/// `insert`. Embedded nie wymaga zadnej infrastruktury sieciowej.
/// `creds` carries the decrypted key / subscription routing for external cloud
/// providers; `None` for local engines that need no key (vllm/ollama) and for
/// remote services reached over the mesh.
pub fn build_handle(
    svc: &ServiceInfo,
    creds: Option<ExternalProviderCreds>,
) -> Result<BackendHandle> {
    let transport = Transport::from_db_tag(&svc.transport)?;
    match transport {
        Transport::Embedded => {
            let model_name = svc
                .models
                .first()
                .map(|m| m.model_name.clone())
                .unwrap_or_default();
            Ok(BackendHandle::Embedded {
                model_name,
                node_id: svc.node_id.clone(),
                engine_id: svc.engine_id.clone(),
            })
        }
        Transport::HttpDirect | Transport::ExternalHttp => {
            let endpoint = svc
                .endpoint_url
                .clone()
                .ok_or_else(|| anyhow!("endpoint_url missing for HTTP transport"))?;
            // Local engines (ollama / vllm) are anonymous, so an empty key is
            // fine and keeps `BackendClient::new` from erroring. External cloud
            // providers get their DECRYPTED key (and, for subscription auth, the
            // request format + endpoint override) injected here by the supervisor.
            let (api_key, request_format, url) = match creds {
                Some(c) => (
                    c.api_key,
                    c.request_format,
                    c.endpoint_override.unwrap_or(endpoint),
                ),
                None => (String::new(), None, endpoint),
            };
            let backend = crate::config::ServiceBackend {
                connection: ConnectionType::OpenAIApi {
                    url,
                    api_key: Some(api_key),
                    api_key_env: None,
                    extra_headers: Vec::new(),
                    custom_endpoint: None,
                    request_format,
                    tts_config: None,
                },
                // Pool size only; the in-flight limit is the service's limiter.
                max_concurrent: 8,
                timeout_ms: INFERENCE_TIMEOUT_MS,
                weight: 1,
                model_name_override: None,
                health_check_path: None,
            };
            // Typed request-time overrides z services.config_json
            // propagowane do BackendClient zeby kazdy chat/transcription
            // /tts request je materializowal.
            let client = BackendClient::with_overrides(
                backend,
                None::<CircuitBreakerConfig>,
                svc.request_time_parameters.clone(),
            )
            .map_err(|e| anyhow!("BackendClient init failed: {}", e))?
            .for_engine(
                crate::services::manifest::registry()
                    .by_id(&svc.engine_id)
                    .map(|manifest| &manifest.engine),
            )
            .with_limiter(limiter_for(&svc.node_id, svc.id));
            Ok(BackendHandle::Http(Arc::new(client)))
        }
        Transport::SidecarQuic => {
            let port = svc
                .sidecar_quic_port
                .ok_or_else(|| anyhow!("sidecar_quic_port missing for SidecarQuic"))?;
            let quic_config = crate::net::quic::QuicConfig {
                name: svc.engine_id.clone(),
                url: format!("quic://127.0.0.1:{}", port),
                tls_ca: None,
                server_name: None,
                alpn: "tentaflow-service/v1".to_string(),
                timeout_ms: INFERENCE_TIMEOUT_MS,
                auto_reconnect: true,
                reconnect_interval_ms: 1_000,
                keepalive_interval_ms: 5_000,
                skip_tls_verify: true,
                direct_addrs: Vec::new(),
            };
            Ok(BackendHandle::Quic(Arc::new(
                QuicServiceHandle::new(quic_config).with_limiter(limiter_for(&svc.node_id, svc.id)),
            )))
        }
    }
}

/// Spawn a per-handle reconnect loop for a `QuicServiceHandle`. The supervisor
/// (krok N7.2) calls this immediately after `LiveHandlesCache::insert` for any
/// handle whose transport is `SidecarQuic`. The loop:
///   - attempts `QuicClient::connect` while the state is not `Connected`,
///   - flips the handle to `Connected` on success / `Disconnected` on failure,
///   - exits when `handle.shutdown()` flips the per-service watch channel.
/// The returned `JoinHandle` is owned by the supervisor's per-key task map so
/// it can be aborted on `disconnect_peer` / shutdown.
pub fn spawn_quic_reconnect_loop(handle: Arc<QuicServiceHandle>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let reconnect_interval =
            Duration::from_millis(handle.config.reconnect_interval_ms.max(500));
        let mut shutdown_rx = handle.shutdown_rx.clone();
        // Reverse listener bound to the CURRENT client; a new client (after a
        // reconnect) gets a new listener, the old one is aborted so it never
        // keeps polling a closed endpoint.
        let mut reverse_task: Option<JoinHandle<()>> = None;

        loop {
            if *shutdown_rx.borrow() {
                if let Some(task) = reverse_task.take() {
                    task.abort();
                }
                handle
                    .shutdown_client_and_mark_disconnected("shutdown")
                    .await;
                return;
            }

            // Snapshot the current state without holding the lock across awaits
            // that mutate it (set_connected/set_disconnected take the same
            // RwLock).
            let state = handle.state.read().await.clone();
            match state {
                QuicServiceState::ConfigError { .. } => {
                    // Permanent failure — supervisor must replace the handle
                    // explicitly via `cache.insert(...)` after fixing the
                    // config; the loop simply exits here. The reverse listener
                    // belongs to this loop's client, so it dies with it.
                    if let Some(task) = reverse_task.take() {
                        task.abort();
                    }
                    return;
                }
                QuicServiceState::Connected => {
                    // Park until either a shutdown signal arrives or the
                    // connection is reported lost by an external caller (e.g.
                    // request path observed a closed stream and called
                    // `set_disconnected`).
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                if let Some(task) = reverse_task.take() {
                                    task.abort();
                                }
                                handle.shutdown_client_and_mark_disconnected("shutdown").await;
                                return;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {
                            if !handle.is_available().await {
                                if let Some(task) = reverse_task.take() {
                                    task.abort();
                                }
                                continue;
                            }
                        }
                    }
                }
                QuicServiceState::Connecting | QuicServiceState::Disconnected { .. } => {
                    let cfg = handle.config.clone();
                    let inner_shutdown = shutdown_rx.clone();
                    match crate::net::quic::QuicClient::connect(cfg, inner_shutdown).await {
                        Ok(client) => {
                            let client = Arc::new(client);
                            if let Some(limiter) = handle.limiter() {
                                client.set_limiter(limiter);
                            }
                            handle.set_connected(client.clone()).await;
                            if let Some(task) = reverse_task.take() {
                                task.abort();
                            }
                            if let Some(wiring) = handle.reverse_wiring() {
                                reverse_task = Some(
                                    crate::services::runtime::reverse_listener::spawn_reverse_listener(
                                        client,
                                        wiring,
                                        handle.shutdown_rx.clone(),
                                    ),
                                );
                            }
                        }
                        Err(e) => {
                            handle
                                .set_disconnected(format!("connect failed: {}", e))
                                .await;
                            tokio::select! {
                                _ = shutdown_rx.changed() => {
                                    if *shutdown_rx.borrow() {
                                        return;
                                    }
                                }
                                _ = tokio::time::sleep(reconnect_interval) => {}
                            }
                        }
                    }
                }
            }
        }
    })
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::{ServiceInfo, ServiceModelEntry};

    fn embedded_svc(id: i64, node: &str, model: &str) -> ServiceInfo {
        ServiceInfo {
            id,
            node_id: node.to_string(),
            engine_id: "llama-cpp".to_string(),
            category: "llm".to_string(),
            display_name: model.to_string(),
            deploy_method: "native_embedded".to_string(),
            transport: "embedded".to_string(),
            status: "running".to_string(),
            pinned: false,
            paused: false,
            runtime_pid: None,
            runtime_port: None,
            sidecar_quic_port: None,
            endpoint_url: None,
            restart_count: 0,
            health_last_err: None,
            active_deploy_id: String::new(),
            last_deploy_id: String::new(),
            deployment_progress_pct: 0,
            progress_message: None,
            usage_json: None,
            usage_updated_at: None,
            models: vec![ServiceModelEntry {
                model_name: model.to_string(),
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
        }
    }

    /// An engine respawned on its port answers a new bearer, so the handle
    /// built with the old one must read as another handle to the supervisor's
    /// reconcile, which rebuilds only on a signature that differs.
    #[test]
    fn a_handle_built_with_another_key_has_another_signature() {
        let mut svc = embedded_svc(7, "nodeA", "served-model");
        svc.deploy_method = "native_binary".to_string();
        svc.transport = "http_direct".to_string();
        svc.endpoint_url = Some("http://127.0.0.1:9".to_string());
        let creds = |key: &str| ExternalProviderCreds {
            api_key: key.to_string(),
            request_format: None,
            endpoint_override: None,
        };
        let desired = |key: &str| {
            crate::services::supervisor::handle_endpoint_signature(&svc, Some(&creds(key)))
        };

        let cache = LiveHandlesCache::new();
        cache
            .upsert_service_info(&svc, Some(creds("first-bearer")))
            .unwrap();
        let built = cache.get("nodeA", 7).expect("seeded").endpoint_signature();
        assert_eq!(built, desired("first-bearer"));
        assert_ne!(built, desired("second-bearer"));
        assert!(!built.contains("first-bearer"), "{built}");
    }

    #[test]
    fn insert_get_remove_roundtrip() {
        let cache = LiveHandlesCache::new();
        assert!(cache.is_empty());

        let h = BackendHandle::Embedded {
            model_name: "qwen3-0.8b".into(),
            node_id: "nodeA".into(),
            engine_id: "test-engine".into(),
        };
        cache.insert("nodeA".into(), 42, h);
        assert_eq!(cache.len(), 1);

        let got = cache.get("nodeA", 42).expect("present");
        assert!(matches!(got, BackendHandle::Embedded { .. }));

        let removed = cache.remove("nodeA", 42).expect("removed");
        assert!(matches!(removed, BackendHandle::Embedded { .. }));
        assert!(cache.is_empty());
    }

    #[test]
    fn keys_lists_all_pairs() {
        let cache = LiveHandlesCache::new();
        cache.insert(
            "nodeA".into(),
            1,
            BackendHandle::Embedded {
                model_name: "m1".into(),
                node_id: "nodeA".into(),
                engine_id: "test-engine".into(),
            },
        );
        cache.insert(
            "nodeB".into(),
            2,
            BackendHandle::Embedded {
                model_name: "m2".into(),
                node_id: "nodeB".into(),
                engine_id: "test-engine".into(),
            },
        );
        let mut keys = cache.keys();
        keys.sort();
        assert_eq!(keys, vec![("nodeA".into(), 1), ("nodeB".into(), 2)]);
    }

    #[test]
    fn get_for_model_resolves_via_registry() {
        let registry = MeshServicesRegistry::new();
        registry.replace_local("local".into(), vec![embedded_svc(7, "local", "qwen-0.8b")]);
        registry.replace_node(
            "remote".into(),
            vec![embedded_svc(11, "remote", "phi-3-mini")],
        );

        let cache = LiveHandlesCache::new();
        cache.insert(
            "local".into(),
            7,
            BackendHandle::Embedded {
                model_name: "qwen-0.8b".into(),
                node_id: "local".into(),
                engine_id: "test-engine".into(),
            },
        );
        cache.insert(
            "remote".into(),
            11,
            BackendHandle::Embedded {
                model_name: "phi-3-mini".into(),
                node_id: "remote".into(),
                engine_id: "test-engine".into(),
            },
        );

        let h_local = cache
            .get_for_model("qwen-0.8b", &registry)
            .expect("local present");
        assert!(matches!(
            h_local,
            BackendHandle::Embedded { ref node_id, .. } if node_id == "local"
        ));

        let h_remote = cache
            .get_for_model("phi-3-mini", &registry)
            .expect("remote present");
        assert!(matches!(
            h_remote,
            BackendHandle::Embedded { ref node_id, .. } if node_id == "remote"
        ));

        assert!(cache
            .get_for_model("nonexistent-model", &registry)
            .is_none());
    }

    #[tokio::test]
    async fn quic_reconnect_loop_shutdown_terminates_loop() {
        // Spawn a reconnect loop pointing at an obviously-unroutable endpoint.
        // The loop must not connect; calling `handle.shutdown()` must wake the
        // task and let it terminate within a reasonable budget.
        let cfg = crate::net::quic::QuicConfig {
            name: "test".to_string(),
            // Random fake endpoint id — connect will keep failing.
            url: "iroh://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_string(),
            tls_ca: None,
            server_name: None,
            alpn: "tentaflow-service/v1".to_string(),
            timeout_ms: 1_000,
            auto_reconnect: true,
            reconnect_interval_ms: 200,
            keepalive_interval_ms: 5_000,
            skip_tls_verify: true,
            direct_addrs: Vec::new(),
        };
        let handle = Arc::new(QuicServiceHandle::new(cfg));
        let task = spawn_quic_reconnect_loop(handle.clone());

        // Let the loop attempt at least one connect cycle.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        handle.shutdown();

        // Wait at most 30 seconds for the task to wind down. The current
        // shutdown path is passive: `tentaflow-transport::ServiceClient::connect`
        // forwards `shutdown_rx` but still awaits `endpoint.connect(...)` to
        // completion or failure (tentaflow-transport/src/client.rs:93-108).
        // For an unreachable fake endpoint iroh DNS discovery can take a few
        // to ~10 seconds before returning, after which the reconnect loop
        // observes shutdown_rx and exits. timeout_ms=1000 in QuicConfig
        // covers the request after a successful connect, not connect itself.
        // Responsive cancellation through endpoint.connect is upstream work.
        let res = tokio::time::timeout(std::time::Duration::from_secs(30), task).await;
        assert!(
            res.is_ok(),
            "reconnect loop did not terminate after shutdown"
        );
    }

    #[test]
    fn build_handle_embedded_uses_first_model_name() {
        let svc = embedded_svc(1, "n", "qwen-tiny");
        let h = build_handle(&svc, None).expect("build embedded");
        match h {
            BackendHandle::Embedded {
                model_name,
                node_id,
                engine_id: _,
            } => {
                assert_eq!(model_name, "qwen-tiny");
                assert_eq!(node_id, "n");
            }
            _ => panic!("expected Embedded variant"),
        }
    }
}
