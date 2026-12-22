// =============================================================================
// Plik: addons/embeddings-chunker/src/lib.rs
// Opis: Addon proxy do embeddingów - dzieli tekst na chunki, generuje wektory
//       przez host function llm_generate z modelem Jina Embeddings v5.
// =============================================================================

use tentaflow_addon_sdk::prelude::*;

// Core cuts documents with the same file, so both cut a text in the same places.
#[path = "../../../src/services/document/chunks.rs"]
mod chunks;

// =============================================================================
// Konfiguracja addonu
// =============================================================================

/// Konfiguracja embeddingów ladowana z addon storage
#[derive(Debug, Clone, Serialize, Deserialize)]
struct EmbeddingConfig {
    embedding_model: String,
    chunk_size: usize,
    chunk_overlap: usize,
    embedding_dimensions: usize,
    task_adapter: String,
    batch_size: usize,
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            embedding_model: "jina-embeddings-v5-text-small".to_string(),
            chunk_size: 512,
            chunk_overlap: 50,
            embedding_dimensions: 1024,
            task_adapter: "retrieval".to_string(),
            batch_size: 32,
        }
    }
}

/// Laduje konfiguracje z addon storage, fallback na domyslne wartosci
fn load_config() -> EmbeddingConfig {
    let mut config = EmbeddingConfig::default();

    if let Ok(Some(val)) = store_get("embedding_model") {
        if !val.is_empty() {
            config.embedding_model = val;
        }
    }
    if let Ok(Some(val)) = store_get("chunk_size") {
        if let Ok(n) = val.parse::<usize>() {
            config.chunk_size = n;
        }
    }
    if let Ok(Some(val)) = store_get("chunk_overlap") {
        if let Ok(n) = val.parse::<usize>() {
            config.chunk_overlap = n;
        }
    }
    if let Ok(Some(val)) = store_get("embedding_dimensions") {
        if let Ok(n) = val.parse::<usize>() {
            config.embedding_dimensions = n;
        }
    }
    if let Ok(Some(val)) = store_get("task_adapter") {
        if !val.is_empty() {
            config.task_adapter = val;
        }
    }
    if let Ok(Some(val)) = store_get("batch_size") {
        if let Ok(n) = val.parse::<usize>() {
            config.batch_size = n;
        }
    }

    config
}

// =============================================================================
// Lifecycle hooks
// =============================================================================

/// Instalacja - loguje informacje
#[no_mangle]
pub extern "C" fn on_install() -> i32 {
    log::info("embeddings-chunker zainstalowany");
    0
}

/// Uruchomienie - laduje konfiguracje z storage i loguje parametry
#[no_mangle]
pub extern "C" fn on_start() -> i32 {
    let config = load_config();
    log::info(&format!(
        "embeddings-chunker uruchomiony: model={}, chunk_size={}, overlap={}, dims={}, adapter={}",
        config.embedding_model,
        config.chunk_size,
        config.chunk_overlap,
        config.embedding_dimensions,
        config.task_adapter
    ));
    0
}

/// Zatrzymanie addonu
#[no_mangle]
pub extern "C" fn on_stop() -> i32 {
    log::info("embeddings-chunker zatrzymany");
    0
}

/// Obsluga eventow - ignorowana
#[no_mangle]
pub extern "C" fn on_event(_event_ptr: i32, _event_len: i32) -> i32 {
    0
}

// =============================================================================
// Dispatcher narzedzi - on_request
// =============================================================================

/// Glowny punkt wejscia dla wywolan narzedzi.
/// ABI: (input_ptr, input_len, out_ptr, out_cap, out_len_ptr) -> i32
/// Input: CBOR `ToolRequest` (tool, params, user_id).
#[no_mangle]
pub extern "C" fn on_request(
    input_ptr: i32,
    input_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let request = match read_json_tool_request(input_ptr, input_len) {
        Ok(request) => request,
        Err(e) => {
            let error = json!({"ok": false, "error": format!("Błąd parsowania requestu: {}", e)});
            return write_json_response(out_ptr, out_cap, out_len_ptr, &error);
        }
    };

    let tool_name = request.tool.as_str();
    let params = request.params;
    let config = load_config();

    let result = match tool_name {
        "embed_text" => handle_embed_text(&params, &config),
        "embed_chunks" => handle_embed_chunks(&params, &config),
        "embed_batch" => handle_embed_batch(&params, &config),
        _ => json!({"ok": false, "error": format!("Nieznane narzędzie: {}", tool_name)}),
    };

    write_json_response(out_ptr, out_cap, out_len_ptr, &result)
}

// =============================================================================
// Handlery narzedzi
// =============================================================================

/// Generuje embedding dla pojedynczego tekstu
fn handle_embed_text(params: &Value, config: &EmbeddingConfig) -> Value {
    let text = match params.get("text").and_then(|v| v.as_str()) {
        Some(t) => t,
        None => return json!({"ok": false, "error": "Brak wymaganego parametru 'text'"}),
    };

    let mode = params
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("document");

    let task = params
        .get("task")
        .and_then(|v| v.as_str())
        .unwrap_or(&config.task_adapter);

    match generate_embedding(text, mode, config) {
        Ok(vector) => {
            json!({
                "ok": true,
                "data": {
                    "vector": vector,
                    "dimensions": config.embedding_dimensions,
                    "mode": mode,
                    "task": task
                }
            })
        }
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// Dzieli tekst na chunki i generuje embedding dla kazdego
fn handle_embed_chunks(params: &Value, config: &EmbeddingConfig) -> Value {
    let text = match params.get("text").and_then(|v| v.as_str()) {
        Some(t) => t,
        None => return json!({"ok": false, "error": "Brak wymaganego parametru 'text'"}),
    };

    let mode = params
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("document");

    let tokens = |name: &str, configured: usize| {
        params
            .get(name)
            .and_then(|v| v.as_u64())
            .map_or(configured, |n| usize::try_from(n).unwrap_or(usize::MAX))
    };
    let chunk_size = tokens("chunk_size", config.chunk_size);
    if chunk_size == 0 {
        return json!({"ok": false, "error": "Parametr 'chunk_size' musi być większy od 0"});
    }
    let chunk_overlap = tokens("chunk_overlap", config.chunk_overlap);

    let chunks = fragments(text, chunk_size, chunk_overlap);
    let total_chunks = chunks.len();
    let mut results = Vec::with_capacity(total_chunks);

    for (index, chunk_text) in chunks.iter().enumerate() {
        match generate_embedding(chunk_text, mode, config) {
            Ok(vector) => {
                results.push(json!({
                    "text": chunk_text,
                    "vector": vector,
                    "index": index
                }));
            }
            Err(e) => {
                return json!({
                    "ok": false,
                    "error": format!("Błąd generowania embeddingu dla chunka {}: {}", index, e),
                    "partial_chunks": results,
                    "failed_at_index": index
                });
            }
        }
    }

    json!({
        "ok": true,
        "data": {
            "chunks": results,
            "total_chunks": total_chunks
        }
    })
}

/// Generuje embeddingi dla tablicy tekstow (bez chunkowania)
fn handle_embed_batch(params: &Value, config: &EmbeddingConfig) -> Value {
    let texts = match params.get("texts").and_then(|v| v.as_array()) {
        Some(arr) => arr,
        None => return json!({"ok": false, "error": "Brak wymaganego parametru 'texts' (tablica)"}),
    };

    let mode = params
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("document");

    let mut embeddings = Vec::with_capacity(texts.len());

    for (index, text_val) in texts.iter().enumerate() {
        let text = match text_val.as_str() {
            Some(t) => t,
            None => {
                return json!({
                    "ok": false,
                    "error": format!("Element {} w tablicy 'texts' nie jest stringiem", index)
                });
            }
        };

        match generate_embedding(text, mode, config) {
            Ok(vector) => {
                embeddings.push(json!({
                    "text": text,
                    "vector": vector
                }));
            }
            Err(e) => {
                return json!({
                    "ok": false,
                    "error": format!("Błąd generowania embeddingu dla tekstu {}: {}", index, e),
                    "partial_embeddings": embeddings,
                    "failed_at_index": index
                });
            }
        }
    }

    let count = embeddings.len();
    json!({
        "ok": true,
        "data": {
            "embeddings": embeddings,
            "count": count
        }
    })
}

// =============================================================================
// Generowanie embeddingu
// =============================================================================

/// Embedding of `text` with the Query:/Document: prefix of asymmetric
/// retrieval. Core has no task-adapter option, so `task_adapter` only labels
/// the result.
fn generate_embedding(text: &str, mode: &str, config: &EmbeddingConfig) -> Result<Vec<f64>, String> {
    let prefixed_text = match mode {
        "query" => format!("Query: {}", text),
        _ => format!("Document: {}", text),
    };
    let dimensions = u32::try_from(config.embedding_dimensions).ok();
    let vector = embed(&prefixed_text, Some(&config.embedding_model), dimensions)
        .map_err(|e| format!("llm_generate zwrócił błąd: {}", e))?;
    Ok(vector.into_iter().map(f64::from).collect())
}

// =============================================================================
// Podział tekstu na fragmenty
// =============================================================================

/// The sizes of the configuration are in tokens, and a token is about this many characters.
const CHARS_PER_TOKEN: usize = 4;

/// Cuts `text` into fragments of `size` tokens, each repeating the last `overlap` tokens of the
/// one before. An overlap as long as a whole fragment has no room in it and is left out.
fn fragments(text: &str, size: usize, overlap: usize) -> Vec<String> {
    let [size, overlap] = [size, overlap].map(|tokens| tokens.saturating_mul(CHARS_PER_TOKEN));
    chunks::split_into_chunks(text, size, if overlap < size { overlap } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sizes used to be counted in bytes, so a Polish letter where the overlap began stopped the
    /// addon.
    #[test]
    fn sizes_are_counted_in_characters() {
        let text = "Żółć: ul. Łąkowa 7,\r\nGrażyna  Brzęczyszczykiewicz.\n".repeat(9);
        for (size, overlap) in [(30, 3), (30, 30), (1, usize::MAX)] {
            for fragment in fragments(&text, size, overlap) {
                assert!(fragment.chars().count() <= size * CHARS_PER_TOKEN);
                assert!(text.contains(&fragment), "changed {fragment:?}");
            }
        }
    }
}
