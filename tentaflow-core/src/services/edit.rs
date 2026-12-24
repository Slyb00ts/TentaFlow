//! One service edit, shared by the local `service_update` handler and the mesh
//! `ServiceUpdateRemote` executor: the read, the merge and the write happen in
//! one immediate transaction, so two concurrent saves cannot overwrite each
//! other's keys, and whether the edit needs a restart is decided in one place.

use serde_json::{Map, Value};

use crate::db::DbPool;
use crate::deploy::launch_dialect::{apply_service_tuning, ServiceTuningPatch};
use crate::model_history::By;
use crate::services::cpu_limit;
use crate::services_repo::services::{self, ServiceRow, ServiceStatus};

/// Config keys that apply without a restart.
const LIMIT_KEYS: [&str; 2] = ["max_concurrent", "timeout_ms"];

#[derive(Debug, Clone, Default)]
pub struct ServiceEdit {
    pub model_repo: Option<String>,
    pub model_preset_id: Option<String>,
    pub tuning: ServiceTuningPatch,
    pub pinned: Option<bool>,
    pub paused: Option<bool>,
    /// `Some(0)` clears the limit.
    pub max_concurrent: Option<u32>,
    pub timeout_ms: Option<u32>,
    /// `Some(0)` leaves the processor cores to the engine again.
    pub cpu_cores: Option<u32>,
}

impl ServiceEdit {
    fn has_limits(&self) -> bool {
        self.max_concurrent.is_some() || self.timeout_ms.is_some()
    }
}

#[derive(Debug)]
pub enum EditError {
    NotFound(String),
    Invalid(String),
    Db(String),
}

impl EditError {
    fn db(e: impl std::fmt::Display) -> Self {
        Self::Db(e.to_string())
    }
}

#[derive(Debug)]
pub struct EditApplied {
    /// The row as it was before the edit.
    pub before: ServiceRow,
    /// The config as stored.
    pub config_json: String,
    /// Something other than the two limit keys changed (config with the
    /// processor cores, pinned or paused). Only such an edit can ask for a restart.
    pub changed_beyond_limits: bool,
}

impl EditApplied {
    /// The service is stopped and respawned only when the caller asked for it,
    /// something other than the limits actually changed, and it was running.
    pub fn restart_wanted(&self, restart_after_save: bool) -> bool {
        restart_after_save
            && self.changed_beyond_limits
            && matches!(
                self.before.status,
                ServiceStatus::Running | ServiceStatus::Degraded | ServiceStatus::Starting
            )
    }
}

/// The config without the limit keys and without null entries (absent and
/// null read the same), for the before/after comparison.
fn comparable(cfg: &Map<String, Value>) -> Map<String, Value> {
    cfg.iter()
        .filter(|(k, v)| !LIMIT_KEYS.contains(&k.as_str()) && !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Validates and applies `edit`, then puts the stored limits in force on this
/// node's limiter. Nothing is written when validation fails.
pub fn apply_edit(
    db: &DbPool,
    by: &By,
    service_id: i64,
    edit: &ServiceEdit,
) -> Result<EditApplied, EditError> {
    services::validate_service_limits(edit.max_concurrent, edit.timeout_ms)
        .map_err(EditError::Invalid)?;

    let applied = {
        let mut conn = db
            .write()
            .map_err(|_| EditError::Db("db pool poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(EditError::db)?;
        let before = services::get(&tx, service_id)
            .map_err(EditError::db)?
            .ok_or_else(|| EditError::NotFound(format!("service id={service_id} not found")))?;

        let mut cfg: Value =
            serde_json::from_str(&before.config_json).unwrap_or_else(|_| serde_json::json!({}));
        let cfg_obj = cfg
            .as_object_mut()
            .ok_or_else(|| EditError::Invalid("service config_json is not an object".into()))?;
        let config_before = comparable(cfg_obj);

        // Another model than the one of the node's own disk: its place goes with it.
        let model_stays = edit.model_preset_id.is_none()
            && edit.model_repo.as_deref().is_none_or(|repo| cfg_obj.get("model_repo").and_then(Value::as_str) == Some(repo));
        if !model_stays {
            cfg_obj.remove(crate::services::local_model::CONFIG_KEY);
        }
        if let Some(repo) = edit.model_repo.as_ref() {
            cfg_obj.insert("model_repo".into(), Value::String(repo.clone()));
            cfg_obj.insert("model_preset_id".into(), Value::Null);
        }
        if let Some(preset_id) = edit.model_preset_id.as_ref() {
            cfg_obj.insert("model_preset_id".into(), Value::String(preset_id.clone()));
            cfg_obj.insert("model_repo".into(), Value::Null);
        }
        // Scalar keys plus the matching flags inside `vllm_args`: the runtime
        // builds argv from that string, so scalar-only edits would be inert.
        apply_service_tuning(&before.engine_id, cfg_obj, &edit.tuning);
        services::merge_service_limits(cfg_obj, edit.max_concurrent, edit.timeout_ms);
        if let Some(cores) = edit.cpu_cores {
            cpu_limit::set(&before.engine_id, before.deploy_method, &mut cfg, cores)
                .map_err(EditError::Invalid)?;
        }

        let changed_beyond_limits = cfg.as_object().map(comparable) != Some(config_before)
            || edit.pinned.is_some_and(|p| p != before.pinned)
            || edit.paused.is_some_and(|p| p != before.paused);

        let config_json = serde_json::to_string(&cfg)
            .map_err(|e| EditError::Db(format!("serialize config: {e}")))?;
        services::update_config_json(&tx, service_id, &config_json).map_err(EditError::db)?;
        if let Some(p) = edit.pinned {
            services::set_pinned(&tx, service_id, p).map_err(EditError::db)?;
        }
        if let Some(p) = edit.paused {
            services::set_paused(&tx, service_id, p).map_err(EditError::db)?;
        }
        crate::model_history::places::service_changed(&tx, service_id, by)
            .map_err(EditError::db)?;
        tx.commit().map_err(EditError::db)?;
        EditApplied {
            before,
            config_json,
            changed_beyond_limits,
        }
    };

    if edit.has_limits() {
        crate::services::supervisor::apply_limits_from_row(db, &by.node_id, service_id);
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processor_cores_ask_for_a_restart_and_a_refused_edit_writes_nothing() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        db.write()
            .unwrap()
            .execute_batch(
                r#"INSERT INTO services (id, engine_id, category, display_name, deploy_method, transport, status, config_json)
                VALUES (1, 'llama-cpp', 'llm', 'a', 'native_embedded', 'embedded', 'running', '{}'),
                       (2, 'vllm', 'llm', 'b', 'native_python_bundle', 'http_direct', 'running', '{}');"#,
            )
            .unwrap();
        let cores = |service, cores| {
            let edit = ServiceEdit {
                cpu_cores: Some(cores),
                ..Default::default()
            };
            apply_edit(&db, &By::program("node"), service, &edit)
        };
        assert!(!cores(1, 0).unwrap().restart_wanted(true));
        let applied = cores(1, 1).unwrap();
        assert!(applied.restart_wanted(true) && !applied.restart_wanted(false));
        assert_eq!(applied.config_json, r#"{"parameters":{"threads":1}}"#);
        assert_eq!(cpu_limit::of_service(&db, 1), Some(1));

        assert!(matches!(cores(1, u32::MAX), Err(EditError::Invalid(_))));
        assert!(matches!(cores(2, 1), Err(EditError::Invalid(_))));
        assert_eq!(cpu_limit::of_service(&db, 1), Some(1));
    }
}
