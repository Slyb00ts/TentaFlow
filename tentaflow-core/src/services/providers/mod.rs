// =============================================================================
// File: services/providers/mod.rs
// Opis: Pobieranie zywej listy modeli z zewnetrznych providerow chmurowych
//       (OpenAI-compatible, Anthropic, Azure, ElevenLabs, Soniox, Ollama).
//       Jedno wejscie `list_models` rozgaleziajace per `ApiKind`.
// =============================================================================

use crate::services::manifest::ApiKind;
use anyhow::{Context, Result};
use std::time::Duration;

/// Timeout for a single provider model-list request. Cloud APIs answer fast;
/// 15 s is generous enough to ride out a slow TLS handshake without hanging
/// the admin UI when a provider is unreachable.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// One model entry as advertised by an external provider.
#[derive(Debug, Clone)]
pub struct ProviderModel {
    pub id: String,
    pub display_name: Option<String>,
    /// "chat" | "embedding" | "tts" | "stt" | "image" | "rerank" | "unknown"
    pub modality: String,
    pub context_length: Option<u32>,
}

/// What calling an external provider's model list needs, read from its
/// service row on the owning node. The key is DECRYPTED here and never leaves
/// the node.
#[derive(Debug, Clone)]
pub struct ListingRequest {
    pub api: ApiKind,
    pub base_url: String,
    pub api_key: String,
    pub api_version: Option<String>,
    /// An OpenAI ChatGPT-plan login: the standard `/v1/models` rejects its
    /// token, the Codex backend lists the models instead.
    pub subscription: bool,
}

impl ListingRequest {
    pub fn for_service(
        row: &crate::services_repo::services::ServiceRow,
        cipher: &crate::crypto::SettingsCipher,
    ) -> std::result::Result<Self, String> {
        if row.deploy_method != crate::services_repo::services::DeployMethod::External {
            return Err("service is not an external provider".to_string());
        }
        let manifest = crate::services::manifest::registry()
            .by_id(&row.engine_id)
            .ok_or_else(|| format!("engine '{}' not found in manifest", row.engine_id))?;
        let base_url = row
            .endpoint_url
            .clone()
            .ok_or_else(|| "service has no endpoint_url".to_string())?;
        let cfg: serde_json::Value =
            serde_json::from_str(&row.config_json).unwrap_or(serde_json::Value::Null);
        let api_version = cfg
            .get("api_version")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let api_key = cfg
            .get("api_key")
            .and_then(|v| v.as_str())
            .map(|raw| cipher.decrypt(raw).unwrap_or_default())
            .unwrap_or_default();
        let subscription = row.engine_id.eq_ignore_ascii_case("openai")
            && cfg
                .get("auth_mode")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m.eq_ignore_ascii_case("subscription"));
        Ok(Self {
            api: manifest.engine.api,
            base_url,
            api_key,
            api_version,
            subscription,
        })
    }

    /// The provider's live model list.
    pub async fn list(&self) -> Result<Vec<ProviderModel>> {
        if self.subscription {
            crate::services::backend::codex::list_models(&self.api_key).await
        } else {
            list_models(
                self.api,
                &self.base_url,
                &self.api_key,
                self.api_version.as_deref(),
            )
            .await
        }
    }
}

/// Stores the context window the provider's model list states for every model
/// registered under `service_id`. A model the list omits, or lists without a
/// window, keeps what its row held: a provider that stopped reporting a value
/// has not made the window unknown. Returns how many rows changed.
pub async fn refresh_context_lengths(
    db: &crate::db::DbPool,
    cipher: &crate::crypto::SettingsCipher,
    service_id: i64,
) -> Result<usize> {
    let row = {
        let conn = db.read().map_err(|e| anyhow::anyhow!("db read: {e}"))?;
        crate::services_repo::services::get(&conn, service_id)?
    };
    let Some(row) = row else {
        return Ok(0);
    };
    let request = ListingRequest::for_service(&row, cipher).map_err(anyhow::Error::msg)?;
    let listed = request.list().await?;
    let conn = db.write().map_err(|e| anyhow::anyhow!("db write: {e}"))?;
    store_listed_windows(&conn, service_id, &listed)
}

fn store_listed_windows(
    conn: &rusqlite::Connection,
    service_id: i64,
    listed: &[ProviderModel],
) -> Result<usize> {
    let mut changed = 0;
    for model in listed {
        let Some(window) = model.context_length else {
            continue;
        };
        changed += conn.execute(
            "UPDATE model_registry SET context_length = ?1 \
             WHERE service_id = ?2 AND model_name = ?3 AND context_length IS NOT ?1",
            rusqlite::params![window, service_id, model.id],
        )?;
    }
    Ok(changed)
}

/// Fetch the live model list for an external provider.
/// `base_url` = the service endpoint_url (already includes /v1 for openai-compatible).
/// `api_key` = already DECRYPTED. `api_version` = Azure only (may be None).
pub async fn list_models(
    api: ApiKind,
    base_url: &str,
    api_key: &str,
    api_version: Option<&str>,
) -> Result<Vec<ProviderModel>> {
    // Azure deployments are not enumerable from the data plane; the
    // `api_version` argument only matters for actual inference calls.
    let _ = api_version;

    let base = base_url.trim_end_matches('/');
    let client = build_client()?;

    match api {
        ApiKind::OpenaiCompatible | ApiKind::Custom => {
            list_openai_compatible(&client, base, api_key).await
        }
        ApiKind::Anthropic => list_anthropic(&client, base, api_key).await,
        // Azure OpenAI cannot enumerate deployments over the data plane; the
        // admin types deployment names manually. Empty list, not an error.
        ApiKind::AzureOpenai => Ok(Vec::new()),
        ApiKind::Elevenlabs => list_elevenlabs(&client, base, api_key).await,
        ApiKind::Soniox => list_soniox(&client, base, api_key).await,
        ApiKind::OllamaNative => list_ollama(&client, base, api_key).await,
        // Local/self-hosted engines, not external cloud providers.
        ApiKind::SherpaTts | ApiKind::SherpaStt | ApiKind::Comfyui => Ok(Vec::new()),
    }
}

fn build_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .context("failed to build reqwest client for provider model listing")
}

/// OpenAI-compatible `GET {base}/models`. Handles the OpenRouter
/// `architecture` modality hints when present, otherwise classifies by id.
async fn list_openai_compatible(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
) -> Result<Vec<ProviderModel>> {
    let url = format!("{base}/models");
    let mut req = client.get(&url);
    if !api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {api_key}"));
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("openai-compatible model list request to {url} failed"))?;
    ensure_success(resp.status(), "openai-compatible")?;

    let body: serde_json::Value = resp
        .json()
        .await
        .context("failed to parse openai-compatible model list response")?;

    let Some(models) = body.get("data").and_then(|d| d.as_array()) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models.len());
    for model in models {
        let Some(id) = model.get("id").and_then(|v| v.as_str()) else {
            continue;
        };

        let context_length = crate::services::model_window::from_listed_model(model);

        let modality = openai_modality(id, model);

        out.push(ProviderModel {
            id: id.to_string(),
            display_name: None,
            modality,
            context_length,
        });
    }

    Ok(out)
}

/// Resolve modality for an OpenAI-compatible entry. Prefers OpenRouter's
/// `architecture` modality lists, falling back to id-based classification.
fn openai_modality(id: &str, model: &serde_json::Value) -> String {
    if let Some(arch) = model.get("architecture") {
        let out_mods = string_array(arch.get("output_modalities"));
        let in_mods = string_array(arch.get("input_modalities"));

        if !out_mods.is_empty() {
            let has_text_out = out_mods.iter().any(|m| m == "text");
            if out_mods.iter().any(|m| m == "audio") {
                // Audio out + audio in = speech recognition style; audio out
                // from text = synthesis.
                return if in_mods.iter().any(|m| m == "audio") {
                    "stt".to_string()
                } else {
                    "tts".to_string()
                };
            }
            if out_mods.iter().any(|m| m == "image") && !has_text_out {
                return "image".to_string();
            }
            // Audio-only input with text output is transcription.
            if has_text_out
                && in_mods.iter().any(|m| m == "audio")
                && !in_mods.iter().any(|m| m == "text")
            {
                return "stt".to_string();
            }
        }
    }

    classify_openai_model_id(id).to_string()
}

/// Anthropic `GET {base}/models` with `x-api-key` + `anthropic-version`.
/// All entries are chat models.
async fn list_anthropic(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
) -> Result<Vec<ProviderModel>> {
    let url = format!("{base}/models");
    let mut req = client.get(&url).header("anthropic-version", "2023-06-01");
    if !api_key.is_empty() {
        req = req.header("x-api-key", api_key);
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("anthropic model list request to {url} failed"))?;
    ensure_success(resp.status(), "anthropic")?;

    let body: serde_json::Value = resp
        .json()
        .await
        .context("failed to parse anthropic model list response")?;

    let Some(models) = body.get("data").and_then(|d| d.as_array()) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models.len());
    for model in models {
        let Some(id) = model.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let display_name = model
            .get("display_name")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        out.push(ProviderModel {
            id: id.to_string(),
            display_name,
            modality: "chat".to_string(),
            context_length: None,
        });
    }

    Ok(out)
}

/// ElevenLabs `GET {base}/v1/models` with `xi-api-key`. The base is the API
/// root (no `/v1`); guard against a base that already ends in `/v1`. Response
/// is a JSON array of speech models.
async fn list_elevenlabs(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
) -> Result<Vec<ProviderModel>> {
    let url = if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    };

    let mut req = client.get(&url);
    if !api_key.is_empty() {
        req = req.header("xi-api-key", api_key);
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("elevenlabs model list request to {url} failed"))?;
    ensure_success(resp.status(), "elevenlabs")?;

    let body: serde_json::Value = resp
        .json()
        .await
        .context("failed to parse elevenlabs model list response")?;

    let Some(models) = body.as_array() else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models.len());
    for model in models {
        let Some(id) = model.get("model_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let display_name = model
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        out.push(ProviderModel {
            id: id.to_string(),
            display_name,
            modality: "tts".to_string(),
            context_length: None,
        });
    }

    Ok(out)
}

/// Soniox `GET {base}/models` with `Authorization: Bearer`. The response wraps
/// the list under either `models` or `data`, and entries key the name as `id`
/// or `name`; handle both defensively.
async fn list_soniox(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
) -> Result<Vec<ProviderModel>> {
    let url = format!("{base}/models");
    let mut req = client.get(&url);
    if !api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {api_key}"));
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("soniox model list request to {url} failed"))?;
    ensure_success(resp.status(), "soniox")?;

    let body: serde_json::Value = resp
        .json()
        .await
        .context("failed to parse soniox model list response")?;

    let models = body
        .get("models")
        .and_then(|v| v.as_array())
        .or_else(|| body.get("data").and_then(|v| v.as_array()));

    let Some(models) = models else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models.len());
    for model in models {
        let id = model
            .get("id")
            .and_then(|v| v.as_str())
            .or_else(|| model.get("name").and_then(|v| v.as_str()));
        let Some(id) = id else {
            continue;
        };

        out.push(ProviderModel {
            id: id.to_string(),
            display_name: None,
            modality: "stt".to_string(),
            context_length: None,
        });
    }

    Ok(out)
}

/// Ollama daemon `GET {base}/api/tags`. The base is the daemon root. Auth is
/// only sent when an api_key is present (remote/proxied Ollama).
async fn list_ollama(
    client: &reqwest::Client,
    base: &str,
    api_key: &str,
) -> Result<Vec<ProviderModel>> {
    let url = format!("{base}/api/tags");
    let mut req = client.get(&url);
    if !api_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {api_key}"));
    }

    let resp = req
        .send()
        .await
        .with_context(|| format!("ollama model list request to {url} failed"))?;
    ensure_success(resp.status(), "ollama")?;

    let body: serde_json::Value = resp
        .json()
        .await
        .context("failed to parse ollama model list response")?;

    let Some(models) = body.get("models").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(models.len());
    for model in models {
        let Some(name) = model.get("name").and_then(|v| v.as_str()) else {
            continue;
        };

        out.push(ProviderModel {
            id: name.to_string(),
            display_name: None,
            modality: "chat".to_string(),
            context_length: None,
        });
    }

    Ok(out)
}

/// Best-effort modality classification from an OpenAI-style model id.
pub fn classify_openai_model_id(id: &str) -> &'static str {
    let id = id.to_lowercase();

    if id.contains("embedding") {
        return "embedding";
    }
    if id.contains("tts") {
        return "tts";
    }
    if id.contains("whisper") || id.contains("transcribe") {
        return "stt";
    }
    if id.contains("dall-e") || id.contains("gpt-image") || id.contains("image-gen") {
        return "image";
    }
    if id.contains("rerank") {
        return "rerank";
    }
    "chat"
}

/// Collect the string values of a JSON array field, ignoring non-string and
/// missing entries.
fn string_array(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Map a non-2xx provider response to a typed error naming the provider so the
/// caller can surface it to the admin.
fn ensure_success(status: reqwest::StatusCode, provider: &str) -> Result<()> {
    if !status.is_success() {
        anyhow::bail!("{provider} model list returned HTTP {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::transport::Transport;
    use crate::services_repo::services::{self, DeployMethod, NewService};

    /// A vLLM server started with `--max-model-len 32768` lists that window;
    /// the registry row of the selected model takes it, an unselected model
    /// and an entry without a window change nothing.
    #[tokio::test]
    async fn an_endpoint_listed_window_is_stored_for_the_selected_model() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let body = serde_json::json!({
                    "object": "list",
                    "data": [
                        {"id": "gemma-4-31b-it", "object": "model", "owned_by": "vllm",
                         "root": "google/gemma-4-31b-it", "max_model_len": 32768},
                        {"id": "other", "object": "model", "max_model_len": 4096},
                        {"id": "no-window", "object": "model"}
                    ]
                })
                .to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db: crate::db::DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
        let cipher = crate::crypto::SettingsCipher::new(&[0u8; 32]);
        let service_id = {
            let conn = db.write().unwrap();
            let mut row = NewService::minimal(
                "openai-compatible",
                DeployMethod::External,
                Transport::ExternalHttp,
            );
            row.endpoint_url = Some(format!("http://{addr}/v1"));
            let id = services::insert(&conn, &row).unwrap();
            for name in ["gemma-4-31b-it", "no-window"] {
                conn.execute(
                    "INSERT INTO model_registry (service_id, model_name, context_length) \
                     VALUES (?1, ?2, NULL)",
                    rusqlite::params![id, name],
                )
                .unwrap();
            }
            id
        };

        assert_eq!(
            refresh_context_lengths(&db, &cipher, service_id)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            crate::db::repository::model_context_tokens(&db, "gemma-4-31b-it").unwrap(),
            Some(32_768)
        );
        assert_eq!(
            crate::db::repository::model_context_tokens(&db, "no-window").unwrap(),
            None
        );
        // Nothing changed, nothing rewritten.
        assert_eq!(
            refresh_context_lengths(&db, &cipher, service_id)
                .await
                .unwrap(),
            0
        );
    }
}
