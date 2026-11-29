// ============ File: services/deploy/python_bundle.rs — python-bundle deploy strategy ============
//
// Thin adapter over `crate::deploy::python_venv`: that module owns the full
// "bundle.toml → venv → wheels → spawn" flow (pypi / git / vllm-metal /
// install_variants per backend, ${PORT} substitution, FlashInfer/CUDA env
// wiring, engine.log redirection). This strategy only handles the service-
// layer concerns: manifest+platform checks, port allocation, log forwarding,
// HTTP health probe, and the commit/rollback contract.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::Transaction;

use super::{
    auto_gpu_memory_utilization, build_endpoint_url, build_new_service, category_tag,
    host_os_supported, models_from_manifest, parse_gpu_memory_utilization_arg,
    query_cuda0_vram_mib, resolve_display_name, smart_health_probe, strip_gpu_memory_utilization,
    DeployError, DeployResult, DeployStrategy, LogSink, PreparedDeploy, RuntimeHandle,
    SmartProbeConfig, SmartProbeOutcome,
};
use crate::deploy::process_ctl;
use crate::deploy::python_venv::{self, NativeDeployRequest};
use crate::services::manifest::{NativeRuntime, ServiceManifest};
use crate::services::ports::PortAllocator;
use crate::services::transport::Transport;
use crate::services_repo::services::{self as services_repo, DeployMethod, ServiceStatus};

/// Wstrzykuje `HF_TOKEN` do env procesu silnika z tokenu rozwiazanego per-node
/// w `deploy()` (secure setting), NIGDY z `user_config` — sekret nie moze trafic
/// do config_json. Symetria z docker (`vllm_deploy_env`): native bez tego leci do
/// HF nieuwierzytelniony, a gated/throttled repo (Bielik NVFP4) wisi przy
/// pobieraniu wag. Sekret idzie ENV procesu, NIGDY przez argv
/// (`/proc/<pid>/cmdline` jest world-readable). Pusty/biały token pomijamy,
/// zeby nie nadpisac HF_TOKEN ustawionego gdzie indziej pusta wartoscia.
fn apply_hf_token_env(hf_token: Option<&str>, env: &mut HashMap<String, String>) {
    if let Some(token) = hf_token.map(str::trim).filter(|s| !s.is_empty()) {
        env.insert("HF_TOKEN".into(), token.to_string());
    }
}

/// Strojone argi z wizarda (pole `vllm_args`, niezaleznie od silnika) trafiaja
/// do env-key w NATYWNYM dialekcie silnika: vLLM→`VLLM_ARGS`, sglang→`SGLANG_ARGS`.
/// `build_engine_args` shlex-splituje ten klucz do argv. Silniki bez strojonych
/// flag (llama.cpp / mlx / tts / stt) maja wlasny runner i sa pomijane.
fn apply_engine_user_args(
    engine_id: &str,
    user_config: &serde_json::Value,
    env: &mut HashMap<String, String>,
) {
    let raw_args = match user_config
        .get("vllm_args")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(r) => r,
        None => return,
    };
    use crate::deploy::launch_dialect::{dialect_for, Dialect};
    let key = match dialect_for(engine_id) {
        Dialect::Vllm => "VLLM_ARGS",
        Dialect::Sglang => "SGLANG_ARGS",
        _ => return,
    };
    env.insert(key.into(), raw_args.to_string());
}

/// Tracked state for rollback: the spawned engine's PID. The venv dir is
/// captured by the prepare flow and reused via `RuntimeHandle.instance_dir`
/// for the dashboard / debug log path.
struct RunningState {
    pid: u32,
}

pub struct PythonBundleDeploy {
    manifest: ServiceManifest,
    user_config: serde_json::Value,
    ports: Arc<PortAllocator>,
    /// Token HF rozwiazany per-node w `deploy()` z secure setting. Idzie tylko
    /// do ENV procesu silnika, NIGDY do `user_config`/config_json. `None` = brak
    /// tokenu (publiczne repo).
    hf_token: Option<String>,
    log_sink: Option<LogSink>,
    running: Mutex<Option<RunningState>>,
    /// Port zapisany w `services.runtime_port` (gdy respawn istniejącego
    /// serwisu). `None` = świeży deploy, `acquire()` wybierze nowy z puli.
    /// `Some(p)` = `acquire_or_specific(p)` próbuje wziąć dokładnie ten
    /// port, fail gdy zajęty (zamiast cicho zmieniać).
    preserved_port: Option<u16>,
}

impl PythonBundleDeploy {
    pub fn new(
        manifest: ServiceManifest,
        user_config: serde_json::Value,
        ports: Arc<PortAllocator>,
        hf_token: Option<String>,
        log_sink: Option<LogSink>,
    ) -> Self {
        Self::new_with_port(manifest, user_config, ports, hf_token, log_sink, None)
    }

    pub fn new_with_port(
        manifest: ServiceManifest,
        user_config: serde_json::Value,
        ports: Arc<PortAllocator>,
        hf_token: Option<String>,
        log_sink: Option<LogSink>,
        preserved_port: Option<u16>,
    ) -> Self {
        Self {
            manifest,
            user_config,
            ports,
            hf_token,
            log_sink,
            running: Mutex::new(None),
            preserved_port,
        }
    }

    /// Builds a `python_venv::LogSink` callback that forwards every line
    /// into the service-layer `LogSink` (broadcaster + DB log_tail).
    fn build_venv_log(&self) -> python_venv::LogSink {
        let outer = self.log_sink.clone();
        Arc::new(move |line: &str| {
            if let Some(sink) = &outer {
                sink.emit("log", line);
            }
        })
    }
}

#[async_trait]
impl DeployStrategy for PythonBundleDeploy {
    async fn prepare(&mut self) -> DeployResult<PreparedDeploy> {
        let native = self.manifest.deploy.native.as_ref().ok_or_else(|| {
            DeployError::Manifest(format!(
                "engine '{}' missing [deploy.native]",
                self.manifest.engine.id
            ))
        })?;
        if native.runtime != NativeRuntime::PythonBundle {
            return Err(DeployError::Manifest(format!(
                "engine '{}' is not a python-bundle runtime ({:?})",
                self.manifest.engine.id, native.runtime
            )));
        }
        if !host_os_supported(&native.platforms) {
            return Err(DeployError::Manifest(format!(
                "engine '{}' not supported on host OS",
                self.manifest.engine.id
            )));
        }
        let bundle_path = native
            .bundle_path
            .as_deref()
            .ok_or_else(|| DeployError::Manifest("python-bundle requires bundle_path".into()))?;
        // Manifest paths are relative to the extracted `tentaflow-containers/`
        // tree, which `paths::ensure_app_dirs` guarantees lives under
        // `<tentaflow_home>/containers/`.
        let bundle = crate::paths::containers_root().join(bundle_path);
        if !bundle.exists() {
            return Err(DeployError::Manifest(format!(
                "bundle_path does not exist: {}",
                bundle.display()
            )));
        }

        // Resolve model PRZED acquire portu — inaczej kazda nieudana proba
        // (wizard bez modelu, API call z pustym configiem) leasuje port ktory
        // dispatcher.rs nie zwalnia w sciezce bledu. Kilka takich w petli
        // wyczerpuje pule 5000-6000.
        let model_repo = super::resolve_model_repo(&self.manifest, &self.user_config);
        if model_repo.is_none() && self.manifest.engine.requires_model.unwrap_or(true) {
            return Err(DeployError::Manifest(format!(
                "engine '{}' requires a model — wizard must send `model_repo` or `model_preset_id`, or the manifest must declare at least one [[model_preset]]",
                self.manifest.engine.id
            )));
        }

        // Typed parametry schema → env + request_time params. apply_parameters_deploy
        // waliduje wartosci wzgledem range/options/kind ZANIM port jest zaalokowany
        // (out-of-range gpu_memory_utilization=2.0 → DeployError przed acquire).
        // DeployTarget::NativePythonBundle wybiera bindings gdzie `when = "native_python_bundle"`.
        let (param_app, request_time) = super::apply_parameters_deploy(
            &self.manifest,
            &self.user_config,
            super::DeployTarget::NativePythonBundle,
        )
        .map_err(|e| DeployError::Manifest(format!("apply parameters: {}", e)))?;

        // Respawn istniejącego serwisu zachowuje port z DB (`preserved_port`);
        // świeży deploy → acquire z puli. Bez tego allocator dawał kolejny
        // port z cursora przy każdym respawn → DB miało :5002 ale cache
        // BackendClient :5001 (poprzednia próba) → routing 404.
        let port = self
            .ports
            .acquire_or_specific(self.preserved_port)
            .map_err(|e| DeployError::PortAlloc(e.to_string()))?;
        let allocated_ports = vec![port];

        // Native deploys ignore any user-provided port — PortAllocator owns
        // the truth. Surface that loudly when the wizard or external caller
        // sent one, so debugging logs don't show "I asked for 8000, got
        // 5001" mystery.
        if let Some(requested) = self.user_config.get("port").and_then(|v| v.as_u64()) {
            if requested as u16 != port {
                if let Some(s) = &self.log_sink {
                    s.info(&format!(
                        "[python-bundle] ignoring user-provided port={} — native deploys always allocate from the pool; using {}",
                        requested, port
                    ));
                }
            }
        }

        let engine_id = self.manifest.engine.id.clone();
        let instance_name = format!("{}-{}", engine_id, port);

        // PORT goes into the engine env so `${PORT}` / `${PORT:-8000}` in
        // bundle.toml `[launch] args` resolves to the allocated port.
        // MODEL z `resolve_model_repo` (model_repo z wizarda lub
        // recommended preset). `param_app.env` z `apply_parameters_deploy`
        // niesie typed schema parametry jako env vars zgodnie z bindingami
        // `when = "native_python_bundle"`.
        let mut env: HashMap<String, String> = param_app.env;
        env.insert("PORT".into(), port.to_string());
        if let Some(model) = model_repo {
            env.insert("MODEL".into(), model);
        }
        // OpenAI-compatible backends serve the model under `--served-model-name`
        // (falling back to `--model` = repo path). The executor rewrites
        // `request.model` to the advertised slug from `models_from_manifest`, so
        // the served name MUST equal that slug or every dispatch 404s when the
        // preset id differs from its repo. bundle.toml `[launch] args` reference
        // it via `${SERVED_MODEL_NAME}`; non-vllm engines simply ignore the var.
        if let Some(served) = super::resolve_served_model_name(&self.manifest, &self.user_config) {
            env.insert("SERVED_MODEL_NAME".into(), served);
        }
        let is_cuda_vllm = self.manifest.engine.is_cuda_vllm();
        // Pooling engines (embeddings / reranker) get a tight gpu_memory_utilization
        // cap — they have no KV-cache pool to fill, so the generative-sized budget
        // would starve a shared GPU and make vLLM refuse to start.
        let is_pooling = matches!(
            self.manifest.engine.category,
            crate::services::manifest::Category::Embeddings
                | crate::services::manifest::Category::Reranker
        );
        // HF_TOKEN tylko dla bundli, ktore realnie pobieraja model z HF —
        // searxng/browser-renderer (python-bundle bez modelu) nie moga dziedziczyc
        // sekretu. Single source: `engine_uses_hf_model` (jak docker w P2.1).
        let hf_token_for_env = if super::engine_uses_hf_model(&self.manifest, &self.user_config) {
            self.hf_token.as_deref()
        } else {
            None
        };
        apply_hf_token_env(hf_token_for_env, &mut env);
        apply_engine_user_args(&engine_id, &self.user_config, &mut env);
        // Edytowalna komenda z wizarda (Override): spawn_engine wykrywa
        // ENGINE_LAUNCH_CMD i odpala je verbatim przez `sh -c` (placeholdery
        // $MODEL/$PORT rozwija powloka z env), pomijajac komende bundle.toml.
        if let Some(cmd) = self
            .user_config
            .get("launch_command_override")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            env.insert("ENGINE_LAUNCH_CMD".into(), cmd.to_string());
        }
        super::apply_engine_env(&self.user_config, &mut env);
        super::apply_gpu_selection_env(&self.user_config, &mut env);
        if let Some(scope) = super::gpu_topology::wizard_gpu_scope(&self.user_config) {
            super::gpu_topology::apply_nccl_p2p_level_env(
                &engine_id,
                &self.user_config,
                scope,
                super::gpu_topology::host_topology(),
                &mut env,
                self.log_sink.as_ref(),
            );
        }

        // Strukturalne argi CLI budowane przez Rust (speculative, gpu-memory).
        // Plyna do silnika jako osobne elementy argv przez
        // `NativeDeployRequest.extra_args` — NIE przez stringowy VLLM_ARGS.
        // Stary round-trip przez VLLM_ARGS + shlex zjadal cudzyslowy w JSON
        // `--speculative-config`, a doklejanie tych samych flag co bundle.toml
        // dawalo duplikaty. Dedup last-wins w build_engine_args zalatwia kolizje.
        let mut extra_args: Vec<String> = Vec::new();

        // vLLM featured presets (Bielik draft, Qwen MTP): `--speculative-config`
        // <json> jako dwa osobne elementy argv. (NVFP4 self-quant dla native
        // nadal serwuje niequantyzowane HF repo — quantize prelaunch jest na
        // razie tylko docker.)
        if let Some(spec_args) =
            super::vllm_native_speculative_arg(&self.manifest, &self.user_config)
        {
            extra_args.extend(spec_args);
        }

        // Chat template gemma-4 (tool-calling) — absolutna sciezka do
        // zbundlowanego szablonu; recepta vLLM podawala repo-relative
        // `examples/...`, ktorego pip-owy vLLM nie ma. `.exists()` guard w
        // helperze chroni deploy przed crashem gdy pliku brak.
        if let Some(ct) = super::resolve_model_repo(&self.manifest, &self.user_config)
            .and_then(|repo| super::vllm_native_chat_template_arg(&repo))
        {
            extra_args.extend(ct);
        }

        // DGX Spark (vllm-spark, sm_121a): eager + Marlin dla NVFP4. Bezwarunkowo
        // dla tego silnika (env marlin no-op dla nie-fp4). Single-node native.
        extra_args.extend(super::spark_engine_args(&engine_id));
        for (k, v) in super::spark_engine_env(&engine_id) {
            env.insert(k, v);
        }

        // gpu_memory_utilization jest pojeciem specyficznym dla vllm. Inne
        // python-bundle silniki (qwen-asr, parakeet, xtts itd.) odpalaja przez
        // uvicorn / wlasny entrypoint ktore nie znaja `--gpu-memory-utilization`,
        // wiec liczymy ja tylko dla CUDA vllm.
        // Single source of truth dla --gpu-memory-utilization:
        //   - Manual mode: wizard wysyla user's value (top-level
        //     `gpu_memory_utilization` lub w `vllm_args`). Honorujemy ją 1:1.
        //   - Auto mode: brak osobnego pola → auto-clamp z aktualnego free VRAM.
        // Finalna flaga ląduje w extra_args; ewentualny duplikat z user
        // VLLM_ARGS wycina dedup last-wins (extra_args jest ostatnie → wygrywa).
        let user_explicit_ratio = if !is_cuda_vllm {
            None
        } else {
            env.get("GPU_MEMORY_UTILIZATION")
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| {
                    self.user_config
                        .get("gpu_memory_utilization")
                        .and_then(|v| v.as_f64())
                })
        };
        let from_vllm_args = if !is_cuda_vllm {
            None
        } else {
            env.get("VLLM_ARGS")
                .and_then(|raw| parse_gpu_memory_utilization_arg(raw))
        };
        // Wybor finalnej wartosci:
        //   1. user explicit (osobne pole) — zawsze wygrywa, manual mode
        //   2. wartosc w vllm_args (gdy wizard manual jeszcze nie laduje
        //      do osobnego pola) — manual mode legacy
        //   3. auto-safe z aktualnego free VRAM — auto mode / no-input
        let final_ratio: Option<f64> = if !is_cuda_vllm {
            None
        } else {
            user_explicit_ratio
                .or(from_vllm_args)
                .or_else(|| auto_gpu_memory_utilization(is_pooling))
        };
        if let Some(ratio) = final_ratio {
            // Stare wystapienia flagi w user VLLM_ARGS wytnij — dedup last-wins
            // i tak by je usunal, ale czyszczenie tu trzyma VLLM_ARGS w czystym
            // stanie i upraszcza detekcje `--enforce-eager` ponizej.
            let cleaned = match env.get("VLLM_ARGS") {
                Some(raw) => strip_gpu_memory_utilization(raw),
                None => String::new(),
            };
            if cleaned.trim().is_empty() {
                env.remove("VLLM_ARGS");
            } else {
                env.insert("VLLM_ARGS".into(), cleaned.clone());
            }
            extra_args.push("--gpu-memory-utilization".to_string());
            extra_args.push(format!("{:.2}", ratio));

            // CUDA graph capture (default mode w vllm) potrafi zaalokowac
            // 1.5-3 GiB ponad `gpu_memory_utilization` budget przy
            // pierwszym profile run. Gdy user swiadomie ogranicza VRAM
            // (ratio nizsze niz auto-safe), enforce_eager wylacza graph
            // capture i utrzymuje peak alloc w budgecie kosztem ~5-10%
            // throughput. Skip gdy user explicit dal `--enforce-eager`
            // albo `--no-enforce-eager` w vllm_args (nie nadpisujemy).
            let auto_safe = auto_gpu_memory_utilization(is_pooling);
            let user_capped = (user_explicit_ratio.is_some() || from_vllm_args.is_some())
                && match auto_safe {
                    Some(safe) => ratio + 0.001 < safe,
                    None => ratio < 0.85,
                };
            let already_has_eager = cleaned
                .split_whitespace()
                .any(|t| t == "--enforce-eager" || t == "--no-enforce-eager");
            if user_capped && !already_has_eager {
                extra_args.push("--enforce-eager".to_string());
                if let Some(s) = &self.log_sink {
                    s.info(
                        "[python-bundle] dolepiono --enforce-eager (user_ratio<auto_safe) — wylacza CUDA graph capture, peak alloc w budgecie",
                    );
                }
            }
            env.insert("GPU_MEMORY_UTILIZATION".into(), format!("{:.2}", ratio));
            if let Some(s) = &self.log_sink {
                let (free_mib, total_mib) = query_cuda0_vram_mib().unwrap_or((0, 0));
                if user_explicit_ratio.is_some() || from_vllm_args.is_some() {
                    let auto_ratio = auto_gpu_memory_utilization(is_pooling);
                    let warn = match auto_ratio {
                        Some(safe) if ratio > safe => format!(
                            " — UWAGA: przekracza bezpieczna wartosc {:.2} (free={}/total={} MiB), vllm moze paść przy starcie",
                            safe, free_mib, total_mib
                        ),
                        _ => String::new(),
                    };
                    s.info(&format!(
                        "[python-bundle] gpu_memory_utilization={:.2} (manual){}",
                        ratio, warn
                    ));
                } else {
                    s.info(&format!(
                        "[python-bundle] gpu_memory_utilization={:.2} (auto z free VRAM, free={}/total={} MiB)",
                        ratio, free_mib, total_mib
                    ));
                }
            }
        }
        if engine_id == "vllm-spark" {
            // Spark wymaga `--no-enable-flashinfer-autotune`. Dolepiamy do
            // extra_args; dedup last-wins skasuje ewentualny `--enable-...`
            // z bundle.toml / user args.
            extra_args.push("--no-enable-flashinfer-autotune".to_string());
        }

        let req = NativeDeployRequest {
            engine: engine_id.clone(),
            instance_name: Some(instance_name.clone()),
            env,
            extra_args,
            // Bundle wspoldzielony (np. nemotron-yolox dla 3 silnikow) ma engine_id
            // rozny od nazwy katalogu — przekazujemy jawny bundle_path z manifestu.
            bundle_subpath: native.bundle_path.clone(),
        };
        let log = self.build_venv_log();

        if let Some(s) = &self.log_sink {
            s.info(&format!(
                "[python-bundle] bootstrap+spawn engine={} port={}",
                engine_id, port
            ));
        }

        // bootstrap (Python + uv + venv + wheels + git/pypi/vllm-metal install)
        // and engine spawn are blocking; offload onto the blocking pool so we
        // don't stall the runtime while pip/uv compile flashinfer for minutes.
        let running =
            tokio::task::spawn_blocking(move || python_venv::deploy_with_logs(&req, &log))
                .await
                .map_err(|e| DeployError::Spawn(format!("join python_venv: {}", e)))?
                .map_err(|e| DeployError::Spawn(format!("python_venv deploy: {:#}", e)))?;

        let pid = running.child.id();
        let venv_dir = running.venv_dir.clone();

        // `std::process::Child` does NOT kill the process on drop (unlike
        // `tokio::process::Child` with kill_on_drop). Letting it drop here
        // detaches the engine; we track it by PID for rollback / stop.
        drop(running);

        if let Ok(mut slot) = self.running.lock() {
            *slot = Some(RunningState { pid });
        }

        // Smart probe: race readiness URLs forever, bail only on process
        // exit. vllm, sglang, qwen-asr, parakeet expose /v1/models;
        // xtts/voxcpm wrappers expose /health.
        let probe_cfg = SmartProbeConfig {
            readiness_urls: vec![
                format!("http://127.0.0.1:{}/v1/models", port),
                format!("http://127.0.0.1:{}/health", port),
                // SearXNG i inne aplikacje webowe wystawiaja /healthz (konwencja
                // k8s) zamiast /health — pierwszy 2xx wygrywa, reszta ignorowana.
                format!("http://127.0.0.1:{}/healthz", port),
                // ComfyUI nie ma /health ani /v1/models — gotowosc po /system_stats.
                format!("http://127.0.0.1:{}/system_stats", port),
            ],
            status_report_interval: Duration::from_secs(30),
            log_sink: self.log_sink.clone(),
            bearer: None,
            // Brak hard timeoutu (None) — duze modele (70B+, 100GB load
            // z dysku, HF download multi-GB) moga sie ladowac 10-30 min.
            // Probe konczy sie tylko gdy proces zginie (CUDA OOM crash
            // → ProcessExited) albo readiness URL odpowie 2xx (Ready).
            // User widzi PROGRES przez `progress_message` heartbeat
            // ("alive Xs, waiting for ready") i sam decyduje czy
            // anulowac deploy w GUI gdy uzna ze cos wisi.
            max_wait: None,
        };
        let outcome = smart_health_probe(probe_cfg, move || async move {
            // None = still alive; Some(_) = exited (we cannot recover the
            // exit code via kill(pid, 0), only liveness — that's fine).
            if process_ctl::is_alive(pid) {
                None
            } else {
                Some(None)
            }
        })
        .await;

        match outcome {
            SmartProbeOutcome::Ready => {}
            SmartProbeOutcome::ProcessExited(code) => {
                if let Some(s) = &self.log_sink {
                    s.info(&format!(
                        "[python-bundle] engine process exited{} — see {}/engine.log",
                        code.map(|c| format!(" with code {}", c))
                            .unwrap_or_default(),
                        venv_dir.display()
                    ));
                }
                self.kill_running().await;
                let _ = self.ports.release(port);
                return Err(DeployError::Spawn(format!(
                    "engine process exited before becoming ready (see {}/engine.log)",
                    venv_dir.display()
                )));
            }
        }

        let runtime = RuntimeHandle {
            pid: Some(pid as i64),
            port: Some(port),
            sidecar_port: None,
            endpoint_url: Some(build_endpoint_url(
                "127.0.0.1",
                port,
                self.manifest.engine.api,
            )),
            container_id: None,
            instance_dir: Some(venv_dir),
        };
        let models = models_from_manifest(&self.manifest, &self.user_config);
        // Merge typed `request_time_parameters` do config_json — bez tego
        // snapshot_builder.parse_request_time_parameters dostaje pusta mape
        // i BackendClient nigdy nie materializuje overrides do request body.
        let config_json = super::merge_config_json(&self.user_config, &request_time)
            .map_err(|e| DeployError::Other(format!("serialize config: {}", e)))?;

        Ok(PreparedDeploy {
            engine_id,
            category: category_tag(&self.manifest).to_string(),
            display_name: resolve_display_name(&self.manifest),
            deploy_method: DeployMethod::NativePythonBundle,
            transport: Transport::HttpDirect,
            runtime,
            models,
            config_json,
            allocated_ports,
        })
    }

    fn commit(
        &self,
        tx: &Transaction<'_>,
        service_id: i64,
        prepared: &PreparedDeploy,
    ) -> DeployResult<()> {
        let new = build_new_service(prepared, ServiceStatus::Running);
        Ok(services_repo::finish_deploy_in_tx(
            tx,
            service_id,
            &new,
            ServiceStatus::Running,
        )?)
    }

    async fn rollback(&self, prepared: PreparedDeploy) -> DeployResult<()> {
        self.kill_running().await;
        for p in &prepared.allocated_ports {
            let _ = self.ports.release(*p);
        }
        // Intentionally keep instance_dir (engine.log + venv) for debug;
        // cleanup happens on explicit DELETE service in a later phase.
        Ok(())
    }
}

impl PythonBundleDeploy {
    async fn kill_running(&self) {
        let state = self.running.lock().ok().and_then(|mut slot| slot.take());
        let Some(state) = state else { return };
        // Grupa, nie sam lider: vLLM zostawia `EngineCore`/`WorkerProc`, ktore
        // po smierci rodzica trzymaja VRAM jeszcze sekundy (albo w nieskonczonosc,
        // gdy zawisna na NCCL). Osierocone workery obnizaly wolna pamiec na
        // kartach i KOLEJNY deploy padal na „Free memory ... less than desired".
        let pid = state.pid;
        let _ =
            tokio::task::spawn_blocking(move || crate::deploy::process_ctl::terminate_group(pid))
                .await;
        // Krotka pauza przed ewentualnym czyszczeniem venva przez callera.
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn strip_removes_space_separated_flag_and_value() {
        let raw = "--dtype auto --gpu-memory-utilization 0.6 --max-model-len 8192";
        assert_eq!(
            strip_gpu_memory_utilization(raw),
            "--dtype auto --max-model-len 8192"
        );
    }

    #[test]
    fn strip_removes_equals_form() {
        let raw = "--dtype auto --gpu-memory-utilization=0.6 --max-model-len 8192";
        assert_eq!(
            strip_gpu_memory_utilization(raw),
            "--dtype auto --max-model-len 8192"
        );
    }

    #[test]
    fn strip_removes_multiple_occurrences() {
        let raw = "--gpu-memory-utilization 0.9 --max-model-len 4096 --gpu-memory-utilization 0.6";
        assert_eq!(strip_gpu_memory_utilization(raw), "--max-model-len 4096");
    }

    #[test]
    fn strip_no_op_when_flag_absent() {
        let raw = "--dtype auto --max-model-len 8192";
        assert_eq!(strip_gpu_memory_utilization(raw), raw);
    }

    #[test]
    fn apply_hf_token_env_sets_token_when_present() {
        let mut env = HashMap::new();
        apply_hf_token_env(Some("hf_abc123"), &mut env);
        assert_eq!(env.get("HF_TOKEN").map(String::as_str), Some("hf_abc123"));
    }

    #[test]
    fn apply_hf_token_env_trims_token() {
        let mut env = HashMap::new();
        apply_hf_token_env(Some("  hf_abc123  "), &mut env);
        assert_eq!(env.get("HF_TOKEN").map(String::as_str), Some("hf_abc123"));
    }

    #[test]
    fn apply_hf_token_env_skips_empty_token() {
        let mut env = HashMap::new();
        apply_hf_token_env(Some("   "), &mut env);
        assert!(!env.contains_key("HF_TOKEN"));
    }

    #[test]
    fn apply_hf_token_env_skips_missing_token() {
        let mut env = HashMap::new();
        apply_hf_token_env(None, &mut env);
        assert!(!env.contains_key("HF_TOKEN"));
    }

    #[test]
    fn apply_engine_user_args_sets_vllm_args_for_vllm_metal() {
        let mut env = HashMap::new();
        let config = serde_json::json!({
            "vllm_args": "--max-model-len 4096"
        });

        apply_engine_user_args("vllm-metal", &config, &mut env);

        assert_eq!(
            env.get("VLLM_ARGS").map(String::as_str),
            Some("--max-model-len 4096")
        );
    }

    #[test]
    fn apply_engine_user_args_sets_sglang_args_for_sglang() {
        let mut env = HashMap::new();
        let config = serde_json::json!({
            "vllm_args": "--context-length 8192 --mem-fraction-static 0.85"
        });

        apply_engine_user_args("sglang", &config, &mut env);

        assert_eq!(
            env.get("SGLANG_ARGS").map(String::as_str),
            Some("--context-length 8192 --mem-fraction-static 0.85")
        );
        assert!(!env.contains_key("VLLM_ARGS"));
    }

    #[test]
    fn apply_engine_user_args_ignores_non_dialect_engines() {
        let mut env = HashMap::new();
        let config = serde_json::json!({
            "vllm_args": "--gpu-memory-utilization 0.70"
        });

        apply_engine_user_args("qwen-asr", &config, &mut env);

        assert!(!env.contains_key("VLLM_ARGS"));
        assert!(!env.contains_key("SGLANG_ARGS"));
    }

    // Cover the missing-bundle-path failure path; doesn't need python.
    #[tokio::test]
    async fn prepare_fails_when_bundle_path_missing() {
        use crate::services::manifest::{
            ApiKind, Category, DeploySection, Engine, NativeDeploy, NativeRuntime, TargetOs,
        };
        let manifest = ServiceManifest {
            engine: Engine {
                reasoning_levels: None,
                id: "no-bundle".into(),
                backend: None,
                category: Category::Llm,
                name: "no-bundle".into(),
                description_pl: "".into(),
                description_en: "".into(),
                homepage: "".into(),
                license: "".into(),
                icon: None,
                provider: None,
                resource_kind: None,
                requires_model: None,
                gpu_supported: None,
                reverse_requests: false,
                default_port: 0,
                dgx_spark: None,
                cluster_capable: None,
                preset_only: None,
                local_bearer: false,
                accepted_request_fields: None,
                transcription_wav: false,
                cluster_launch: None,
                api: ApiKind::OpenaiCompatible,
                version: "0".into(),
                service_surfaces: None,
                input_modalities: None,
                output_modalities: None,
                lifecycle: None,
            },
            deploy: DeploySection {
                docker: None,
                native: Some(NativeDeploy {
                    platforms: vec![TargetOs::Linux, TargetOs::Macos, TargetOs::Windows],
                    runtime: NativeRuntime::PythonBundle,
                    feature_flag: None,
                    binary_path: None,
                    bundle_path: Some("/nonexistent/bundle/path".into()),
                }),
                external: None,
            },
            model_presets: vec![],
            parameters: vec![],
            docker_source_hash: String::new(),
            native_source_hash: String::new(),
            required_assets: Vec::new(),
        };
        let ports = Arc::new(PortAllocator::new((48_000, 48_010), HashSet::new()).unwrap());
        let mut s = PythonBundleDeploy::new(manifest, serde_json::json!({}), ports, None, None);
        let err = s.prepare().await.unwrap_err();
        assert!(matches!(err, DeployError::Manifest(_)));
    }
}
