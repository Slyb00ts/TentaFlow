// ===== File: services/cpu_limit.rs - how many processor cores one AI service may use =====
//
// Only a service this node can really hold to the number has such a limit: a
// container, whose cgroup counts its processor time, and an engine inside Core
// whose library takes a thread count. A program started next to Core, a cloud
// service and an engine that computes on the graphics card have none, so the
// console shows no field for them.

use serde_json::{Map, Value};

use super::deploy::docker::DISTRIBUTED_CONFIG_KEY;
use super::manifest::registry;
use crate::db::DbPool;
use crate::services_repo::services::{self, DeployMethod};

const KEY: &str = "cpu_cores";
/// The deploy parameter that already carries the thread count of an engine.
const PARAMETER: &str = "threads";

/// Where the config of a service keeps its limit.
#[derive(Clone, Copy)]
enum Place {
    Config,
    /// `parameters.threads`, which the deploy screen also sets: one number, one place.
    Parameter,
}

fn place(engine_id: &str, method: DeployMethod, config: &Value) -> Option<Place> {
    let manifest = registry().by_id(engine_id)?;
    match method {
        DeployMethod::Docker => {
            let one_container = manifest
                .deploy
                .docker
                .as_ref()
                .is_some_and(|docker| docker.context_path.is_some());
            // The runner of test scripts has a limit of its own, and the parts of a model
            // spread over nodes are set up together by the cluster.
            let set_elsewhere = engine_id == crate::project_studio::auto_runs::RUNNER_ENGINE_ID
                || config.get(DISTRIBUTED_CONFIG_KEY).is_some();
            (one_container && !manifest.engine.is_on_demand() && !set_elsewhere)
                .then_some(Place::Config)
        }
        DeployMethod::NativeEmbedded => {
            let native = manifest.deploy.native.as_ref()?;
            let counts_threads = native.feature_flag.as_deref() == Some("inference-llamacpp")
                || matches!(engine_id, "whisper" | "sherpa-onnx");
            let parameter = manifest.parameters.iter().any(|p| p.key == PARAMETER);
            counts_threads.then_some(if parameter {
                Place::Parameter
            } else {
                Place::Config
            })
        }
        _ => None,
    }
}

/// The processor cores of this node.
fn host_cores() -> u32 {
    u32::try_from(num_cpus::get()).unwrap_or(u32::MAX).max(1)
}

/// The most cores the service can be given here; `None` when nothing would hold it to a number.
pub fn most(engine_id: &str, method: DeployMethod, config: &Value) -> Option<u32> {
    place(engine_id, method, config).map(|_| host_cores())
}

/// The cores the service is held to; `None` when it decides itself. A number larger than this
/// node has, from a config made on a larger one, means all of them.
pub fn configured(engine_id: &str, method: DeployMethod, config: &Value) -> Option<u32> {
    let stored = match place(engine_id, method, config)? {
        Place::Config => config.get(KEY),
        Place::Parameter => config.get("parameters").and_then(|p| p.get(PARAMETER)),
    };
    let cores = stored?.as_u64().filter(|cores| *cores > 0)?;
    Some(u32::try_from(cores).unwrap_or(u32::MAX).min(host_cores()))
}

/// The same for a stored service of this node.
pub fn of_service(db: &DbPool, service_id: i64) -> Option<u32> {
    let row = services::get(&*db.read().ok()?, service_id).ok()??;
    let config = serde_json::from_str(&row.config_json).ok()?;
    configured(&row.engine_id, row.deploy_method, &config)
}

/// Writes the limit into the config; 0 takes it away.
pub fn set(
    engine_id: &str,
    method: DeployMethod,
    config: &mut Value,
    cores: u32,
) -> Result<(), String> {
    let place = place(engine_id, method, config)
        .ok_or("this service cannot be held to a number of processor cores")?;
    let most = host_cores();
    if cores > most {
        return Err(format!(
            "cpu_cores must be from 1 to {most} (0 = no limit), got {cores}"
        ));
    }
    let (holder, key) = match place {
        Place::Config => (Some(config), KEY),
        Place::Parameter => {
            if cores > 0 && config.get("parameters").is_none_or(Value::is_null) {
                config["parameters"] = Value::Object(Map::new());
            }
            (config.get_mut("parameters"), PARAMETER)
        }
    };
    let holder = holder.and_then(Value::as_object_mut);
    if cores == 0 {
        if let Some(holder) = holder {
            holder.remove(key);
        }
    } else {
        holder
            .ok_or("the settings of this service are not readable")?
            .insert(key.into(), cores.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_service_that_can_be_held_has_the_limit() {
        use DeployMethod::*;
        let most = |engine, method| most(engine, method, &json!({}));
        assert_eq!(most("vllm", Docker), Some(host_cores()));
        assert_eq!(most("llama-cpp", NativeEmbedded), Some(host_cores()));
        assert_eq!(most("sherpa-onnx", NativeEmbedded), Some(host_cores()));
        // Compose stack, an image without a container, and the runner with its own limit.
        for engine in ["milvus", "teams-bot", "test-runner"] {
            assert!(registry().by_id(engine).is_some(), "{engine}");
            assert_eq!(most(engine, Docker), None, "{engine}");
        }
        assert_eq!(most("kokoro", NativeEmbedded), None);
        assert_eq!(most("vllm", NativePythonBundle), None);
        let part = json!({ DISTRIBUTED_CONFIG_KEY: { "role": "head" } });
        assert_eq!(super::most("vllm", Docker, &part), None);
    }

    #[test]
    fn the_limit_is_written_where_its_engine_reads_it() {
        let docker = DeployMethod::Docker;
        let mut config = json!({ "port": 8000 });
        set("vllm", docker, &mut config, 1).unwrap();
        assert_eq!(config, json!({ "port": 8000, "cpu_cores": 1 }));
        assert_eq!(configured("vllm", docker, &config), Some(1));
        assert!(set("vllm", docker, &mut config, host_cores() + 1).is_err());
        set("vllm", docker, &mut config, 0).unwrap();
        assert_eq!(config, json!({ "port": 8000 }));

        // The number the deploy screen wrote is the same limit, not a second one.
        let embedded = DeployMethod::NativeEmbedded;
        let mut config = json!({ "parameters": { "threads": 1, "ctx_size": 4096 } });
        assert_eq!(configured("llama-cpp", embedded, &config), Some(1));
        set("llama-cpp", embedded, &mut config, 0).unwrap();
        assert_eq!(config, json!({ "parameters": { "ctx_size": 4096 } }));
        let larger = json!({ "parameters": { "threads": 100_000 } });
        assert_eq!(
            configured("llama-cpp", embedded, &larger),
            Some(host_cores())
        );
    }
}
