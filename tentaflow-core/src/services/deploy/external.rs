// ============ File: services/deploy/external.rs - deploy strategy for externally-managed daemons (Ollama, ...) ============
//
// `runtime = "external"` means the daemon is owned by the user (installed and
// started outside tentaflow). Our job is to probe it, persist a `services` row
// pointing at its endpoint, and keep using it like any other engine. There is
// no process to spawn and no port to allocate - rollback is a no-op because we
// did not start the daemon and must not stop it.

use std::time::Duration;

use async_trait::async_trait;
use rusqlite::Transaction;

use super::{
    build_new_service, category_tag, host_os_supported, models_from_manifest, resolve_display_name,
    DeployError, DeployResult, DeployStrategy, LogSink, PreparedDeploy, RuntimeHandle,
};
use crate::services::manifest::ServiceManifest;
use crate::services::transport::Transport;
use crate::services_repo::services::{self as services_repo, DeployMethod, ServiceStatus};

pub struct ExternalDeploy {
    manifest: ServiceManifest,
    user_config: serde_json::Value,
    log_sink: Option<LogSink>,
}

impl ExternalDeploy {
    pub fn new(
        manifest: ServiceManifest,
        user_config: serde_json::Value,
        log_sink: Option<LogSink>,
    ) -> Self {
        Self {
            manifest,
            user_config,
            log_sink,
        }
    }
}

#[async_trait]
impl DeployStrategy for ExternalDeploy {
    async fn prepare(&mut self) -> DeployResult<PreparedDeploy> {
        let external = self.manifest.deploy.external.as_ref().ok_or_else(|| {
            DeployError::Manifest(format!(
                "engine '{}' has no [deploy.external] section",
                self.manifest.engine.id
            ))
        })?;

        if !host_os_supported(&external.platforms) {
            return Err(DeployError::Manifest(format!(
                "engine '{}' [deploy.external] is not supported on the host OS",
                self.manifest.engine.id
            )));
        }

        // Resolve daemon URL: explicit override from user_config wins so ops can
        // point at a non-default port. `base_url` is the cloud-provider override
        // (generic openai-compatible / Azure resource endpoint); `detected_url`
        // is the local-daemon auto-detect result. Fall back to the manifest's
        // declared endpoint.
        let endpoint_url = self
            .user_config
            .get("base_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.user_config
                    .get("detected_url")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
            })
            .map(str::to_string)
            .unwrap_or_else(|| external.detection_endpoint.clone());

        let health_url = format!(
            "{}{}",
            endpoint_url.trim_end_matches('/'),
            external.detection_health_path
        );

        if let Some(s) = &self.log_sink {
            s.info(&format!(
                "[external] probing daemon at {} (health={})",
                endpoint_url, health_url
            ));
        }

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|e| DeployError::Other(format!("reqwest builder: {}", e)))?;

        // Cloud API providers (requires_api_key) authenticate every request, so
        // an unauthenticated health probe legitimately returns 401/403/404. We
        // can't decrypt the per-service key here, so we only assert the base URL
        // is REACHABLE (any HTTP response counts); the key is validated later by
        // the model-catalog/inference paths that own the cipher. User-managed
        // daemons (Ollama) keep the strict 2xx contract.
        let lenient = external.requires_api_key;
        let mut last_err: Option<String> = None;
        for attempt in 1..=3u8 {
            match client.get(&health_url).send().await {
                Ok(resp) if lenient || resp.status().is_success() => {
                    last_err = None;
                    break;
                }
                Ok(resp) => last_err = Some(format!("status {}", resp.status())),
                Err(e) => last_err = Some(e.to_string()),
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
        if let Some(err) = last_err {
            return Err(DeployError::Other(format!(
                "external daemon unreachable at {}: {}",
                health_url, err
            )));
        }

        if let Some(s) = &self.log_sink {
            s.info("[external] daemon reachable, registering service row");
        }

        let models = models_from_manifest(&self.manifest, &self.user_config);
        // Typed schema params + request_time → config_json. Dla external
        // (Ollama) `apply_parameters_deploy` produkuje `req.ollama_options`
        // ktore BackendClient materializuje przy kazdym chat completion.
        let (_param_app, request_time) = super::apply_parameters_deploy(
            &self.manifest,
            &self.user_config,
            super::DeployTarget::External,
        )
        .map_err(|e| DeployError::Manifest(format!("apply parameters: {}", e)))?;
        let config_json = super::merge_config_json(&self.user_config, &request_time)
            .map_err(|e| DeployError::Other(format!("serialize config: {}", e)))?;

        let runtime = RuntimeHandle {
            endpoint_url: Some(endpoint_url),
            ..Default::default()
        };

        Ok(PreparedDeploy {
            engine_id: self.manifest.engine.id.clone(),
            category: category_tag(&self.manifest).to_string(),
            display_name: resolve_display_name(&self.manifest),
            deploy_method: DeployMethod::External,
            transport: Transport::ExternalHttp,
            runtime,
            models,
            config_json,
            allocated_ports: Vec::new(),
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

    async fn rollback(&self, _prepared: PreparedDeploy) -> DeployResult<()> {
        // Daemon is user-owned; never touch its lifecycle on rollback.
        Ok(())
    }
}
