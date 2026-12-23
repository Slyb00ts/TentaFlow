// ===== File: ml_studio/export_llm.rs - async LLM export-to-GGUF background task =====
//
// Asynchroniczny eksport wytrenowanego modelu FT do GGUF. Merge adaptera i
// konwersja do GGUF trwają (q8_0 ~ pół minuty+, f16 więcej), więc NIE mogą
// blokować RPC: handler ustawia na modelu `export_status="running"`, woła
// `spawn_ft_export` i wraca natychmiast; cała robota (start jobu w serwisie
// ml-training, polling, zapis ścieżki GGUF) dzieje się w `tokio::spawn`.
//
// Stan eksportu trzymamy w `models.metrics_json` (NIE osobna tabela): parsujemy
// istniejący obiekt JSON i wmergowujemy pola `export_status`, `gguf_path`,
// `gguf_size_bytes`, `export_error`. UI odpytuje je przez
// `MlStudioFtExportStatusRequest`.
//
// Źródła danych w tasku: task NIE ma `HandlerContext`, więc service discovery
// idzie przez `crate::db::global_pool()`, a dane ML Studio przez `repository::*`.
// HTTP: `ureq` jest BLOKUJĄCY - każde żądanie opakowane w `spawn_blocking`,
// między pollami `tokio::time::sleep`.

use std::time::Duration;

use serde_json::{json, Value};

use crate::ml_studio::{
    repository,
    train_llm::{CONTRACT, ENGINE},
    trainer::{Failure, Service},
};
use crate::model_history::{trained, By};

/// Odstęp między kolejnymi odpytaniami `GET /export_status/{id}` serwisu.
const POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Twardy limit całego eksportu (merge + konwersja GGUF). Po przekroczeniu task
/// przerywa polling i oznacza eksport jako `failed`, żeby „wiszący" job nie
/// został na zawsze w `running` na modelu.
const JOB_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Startuje eksport GGUF w tle. Model musi już mieć ustawione
/// `export_status="running"` w `metrics_json` (robi to handler). Funkcja wraca
/// natychmiast - błędy lądują w stanie eksportu na modelu (`failed` +
/// `export_error`), nie są propagowane.
pub fn spawn_ft_export(
    by: By,
    model_id: String,
    base_model: String,
    base_revision: String,
    adapter_path: String,
    outtype: String,
    current_metrics_json: String,
) {
    tokio::spawn(async move {
        let exported = run_export(
            &model_id,
            &base_model,
            &base_revision,
            &adapter_path,
            &outtype,
            &current_metrics_json,
        )
        .await;
        match exported {
            Ok(file) => note(model_id, &file, &outtype, &by),
            Err(err) => {
                tracing::warn!(model_id = %model_id, error = %err, "GGUF export failed");
                // Zapisz stan błędu na modelu, żeby UI zobaczyło `failed` + komunikat.
                let merged = merge_export_state(
                    &current_metrics_json,
                    "failed",
                    None,
                    None,
                    Some(&err.to_string()),
                );
                let _ = repository::update_model_metrics(&model_id, &merged);
            }
        }
    });
}

async fn run_export(
    model_id: &str,
    base_model: &str,
    base_revision: &str,
    adapter_path: &str,
    outtype: &str,
    current_metrics_json: &str,
) -> anyhow::Result<String> {
    let export = order(base_model, base_revision, adapter_path, outtype, None).await?;

    // Pętla pollingu, sleep w async między odpytaniami.
    let deadline = tokio::time::Instant::now() + JOB_TIMEOUT;
    loop {
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("GGUF export timed out after {}s", JOB_TIMEOUT.as_secs());
        }
        tokio::time::sleep(POLL_INTERVAL).await;

        let st = export.poll().await?;

        match st.status.as_str() {
            "running" => continue,
            "succeeded" => {
                let gguf_path = st.gguf_path.ok_or_else(|| {
                    anyhow::anyhow!("ml-training reported success without gguf_path")
                })?;
                let merged = merge_export_state(
                    current_metrics_json,
                    "succeeded",
                    Some(&gguf_path),
                    st.size_bytes,
                    None,
                );
                repository::update_model_metrics(model_id, &merged)?;
                return Ok(gguf_path);
            }
            "failed" => {
                let msg = st
                    .error
                    .unwrap_or_else(|| "ml-training reported failure without detail".to_string());
                anyhow::bail!("GGUF export failed: {}", msg);
            }
            other => anyhow::bail!("ml-training returned unknown export status '{}'", other),
        }
    }
}

/// Adds a finished export to the history of the model. `file` is a GGUF file or, on Apple, a
/// directory of MLX.
fn note(model_id: String, file: &str, outtype: &str, by: &By) {
    let format = if file.to_ascii_lowercase().ends_with(".gguf") {
        format!("GGUF {}", outtype.to_uppercase())
    } else {
        "MLX".to_string()
    };
    if let Some(db) = crate::db::global_pool() {
        trained::exported(&db, &[model_id], &format, by);
    }
}

/// Wmergowuje stan eksportu w istniejący obiekt `metrics_json`. Parsuje bieżący
/// JSON (gdy niepoprawny lub nie-obiekt, startuje z pustego obiektu, żeby nie
/// zgubić zapisu stanu), dokłada pola eksportu i serializuje z powrotem.
fn merge_export_state(
    current_metrics_json: &str,
    status: &str,
    gguf_path: Option<&str>,
    size_bytes: Option<u64>,
    error: Option<&str>,
) -> String {
    let mut root = match serde_json::from_str::<Value>(current_metrics_json) {
        Ok(Value::Object(map)) => Value::Object(map),
        _ => json!({}),
    };
    let obj = root
        .as_object_mut()
        .expect("root is an object by construction");
    obj.insert("export_status".to_string(), json!(status));
    obj.insert("gguf_path".to_string(), json!(gguf_path));
    obj.insert("gguf_size_bytes".to_string(), json!(size_bytes));
    obj.insert("export_error".to_string(), json!(error));
    root.to_string()
}

/// Odpowiedź `POST /export`.
#[derive(serde::Deserialize)]
struct ExportResponse {
    export_id: String,
}

/// Odpowiedź `GET /export_status/{id}`, w tej samej postaci przekazywana przez mesh.
#[derive(serde::Serialize, serde::Deserialize)]
struct ExportStatusResponse {
    status: String,
    #[serde(default)]
    gguf_path: Option<String>,
    #[serde(default)]
    size_bytes: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

/// Hands an export to the service of this node. The service merges the adapter only with the
/// commit it was trained on, and refuses an adapter that does not name it.
async fn order(
    base_model: &str,
    base_revision: &str,
    adapter_path: &str,
    outtype: &str,
    export_id: Option<&str>,
) -> anyhow::Result<Export> {
    let body = json!({
        "adapter_path": adapter_path,
        "base_model": base_model,
        "base_revision": base_revision,
        "outtype": outtype,
        "export_id": export_id,
    })
    .to_string();
    tokio::task::spawn_blocking(move || {
        let service = Service::open(ENGINE, CONTRACT)?;
        let accepted: ExportResponse = service.post("/export", body.as_bytes())?;
        Ok(Export {
            service,
            id: accepted.export_id,
        })
    })
    .await?
    .map_err(Failure::into_error)
}

/// An export the service of this node took over.
#[derive(Clone)]
struct Export {
    service: Service,
    id: String,
}

impl Export {
    async fn poll(&self) -> anyhow::Result<ExportStatusResponse> {
        let export = self.clone();
        tokio::task::spawn_blocking(move || {
            export.service.get(&format!("/export_status/{}", export.id))
        })
        .await?
        .map_err(Failure::into_error)
    }
}

// =============================================================================
// Eksport GGUF przez mesh: model wytrenowany na B (adapter na B) eksportowany Z A.
// =============================================================================
static MESH_EXPORTS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, Export>>,
> = std::sync::OnceLock::new();

fn mesh_exports() -> &'static std::sync::Mutex<std::collections::HashMap<String, Export>> {
    MESH_EXPORTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// B-side: czy `export_id` to eksport zlecony tu przez mesh (router statusu).
pub fn is_mesh_export(export_id: &str) -> bool {
    mesh_exports()
        .lock()
        .map(|m| m.contains_key(export_id))
        .unwrap_or(false)
}

/// B-side (odbiorca `MlExport`): startuje eksport GGUF na LOKALNYM ml-training wg
/// `spec_json` (adapter_path/base_model/base_revision/outtype). Adapter MUSI być na
/// tym węźle (tu został wytrenowany). Inicjator (A) odpytuje przez `MlExportStatus`.
pub async fn mesh_export_start(export_id: &str, spec_json: &str) -> anyhow::Result<()> {
    // Fail-closed walidacja export_id (przychodzi od peera) - [A-Za-z0-9._-], ≤128.
    if export_id.is_empty()
        || export_id.len() > 128
        || !export_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        anyhow::bail!("invalid export_id");
    }
    let spec: Value =
        serde_json::from_str(spec_json).map_err(|e| anyhow::anyhow!("spec_json invalid: {}", e))?;
    let adapter_path = spec
        .get("adapter_path")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if adapter_path.is_empty() || !std::path::Path::new(adapter_path).is_dir() {
        anyhow::bail!(
            "adapter eksportu niedostępny na tym nodzie: {}",
            adapter_path
        );
    }
    let text = |key: &str| {
        spec[key]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("export spec without {key}"))
    };
    let export = order(
        text("base_model")?,
        text("base_revision")?,
        adapter_path,
        text("outtype")?,
        Some(export_id),
    )
    .await?;
    mesh_exports()
        .lock()
        .map_err(|_| anyhow::anyhow!("mesh_exports lock poisoned"))?
        .insert(export_id.to_string(), export);
    Ok(())
}

/// B-side (odbiorca `MlExportStatus`): surowy JSON statusu eksportu z serwisu.
pub async fn mesh_export_status(export_id: &str) -> anyhow::Result<String> {
    let export = mesh_exports()
        .lock()
        .map_err(|_| anyhow::anyhow!("mesh_exports lock poisoned"))?
        .get(export_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("nieznany eksport mesh: {}", export_id))?;
    let status = export.poll().await?;
    let status_json = serde_json::to_string(&status)?;
    // Sprzątanie: po stanie terminalnym usuwamy wpis z mapy (bez wycieku na życie procesu).
    let terminal = matches!(status.status.as_str(), "succeeded" | "failed");
    if terminal {
        if let Ok(mut m) = mesh_exports().lock() {
            m.remove(export_id);
        }
    }
    Ok(status_json)
}

/// A-side: eksport GGUF modelu, którego adapter żyje na węźle `target` (mesh).
/// Wysyła `MlExport` do B, odpytuje `MlExportStatus`, merguje gguf_path do metryk
/// modelu w bazie A. GGUF ląduje NA B (gguf_path wskazuje ścieżkę na B).
#[allow(clippy::too_many_arguments)]
pub fn spawn_ft_export_mesh(
    by: By,
    iroh: std::sync::Arc<crate::mesh::iroh_manager::IrohMeshManager>,
    target: String,
    model_id: String,
    base_model: String,
    base_revision: String,
    adapter_path: String,
    outtype: String,
    current_metrics_json: String,
) {
    tokio::spawn(async move {
        let exported = run_export_mesh(
            &iroh,
            &target,
            &model_id,
            &base_model,
            &base_revision,
            &adapter_path,
            &outtype,
            &current_metrics_json,
        )
        .await;
        match exported {
            Ok(file) => note(model_id, &file, &outtype, &by),
            Err(err) => {
                tracing::warn!(model_id = %model_id, error = %err, "mesh GGUF export failed");
                let merged = merge_export_state(
                    &current_metrics_json,
                    "failed",
                    None,
                    None,
                    Some(&err.to_string()),
                );
                let _ = repository::update_model_metrics(&model_id, &merged);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_export_mesh(
    iroh: &crate::mesh::iroh_manager::IrohMeshManager,
    target: &str,
    model_id: &str,
    base_model: &str,
    base_revision: &str,
    adapter_path: &str,
    outtype: &str,
    current_metrics_json: &str,
) -> anyhow::Result<String> {
    use tentaflow_protocol::mesh::{MeshCommandResponsePayload, MeshCommandType};

    let export_id = uuid::Uuid::new_v4().to_string();
    let spec = json!({
        "adapter_path": adapter_path,
        "base_model": base_model,
        "base_revision": base_revision,
        "outtype": outtype,
    })
    .to_string();
    let start = iroh
        .send_command_and_wait(
            target,
            MeshCommandType::MlExport {
                export_id: export_id.clone(),
                spec_json: spec,
            },
            30,
        )
        .await?;
    if !start.ok {
        anyhow::bail!(start
            .error
            .unwrap_or_else(|| "remote export start failed".into()));
    }
    let deadline = tokio::time::Instant::now() + JOB_TIMEOUT;
    loop {
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "mesh GGUF export timed out after {}s",
                JOB_TIMEOUT.as_secs()
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
        let resp = iroh
            .send_command_and_wait(
                target,
                MeshCommandType::MlExportStatus {
                    export_id: export_id.clone(),
                },
                30,
            )
            .await?;
        let status_json = match resp.payload {
            MeshCommandResponsePayload::MlExportStatusResult { status_json } => status_json,
            _ => {
                if !resp.ok {
                    anyhow::bail!(resp
                        .error
                        .unwrap_or_else(|| "mesh export status failed".into()));
                }
                continue;
            }
        };
        let st: ExportStatusResponse = serde_json::from_str(&status_json)
            .map_err(|e| anyhow::anyhow!("parse export status: {}", e))?;
        match st.status.as_str() {
            "running" => continue,
            "succeeded" => {
                let gguf_path = st
                    .gguf_path
                    .ok_or_else(|| anyhow::anyhow!("export succeeded bez gguf_path"))?;
                let merged = merge_export_state(
                    current_metrics_json,
                    "succeeded",
                    Some(&gguf_path),
                    st.size_bytes,
                    None,
                );
                repository::update_model_metrics(model_id, &merged)?;
                return Ok(gguf_path);
            }
            "failed" => {
                anyhow::bail!(st.error.unwrap_or_else(|| "remote export failed".into()));
            }
            other => anyhow::bail!("unknown remote export status '{}'", other),
        }
    }
}
