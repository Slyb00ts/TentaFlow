// =============================================================================
// Plik: addons/embeddings-chunker/src/lib.rs
// Opis: Addon proxy do embeddingów - dzieli tekst na chunki, generuje wektory
//       przez host function llm_generate z modelem Jina Embeddings v5.
// =============================================================================

use tentaflow_addon_sdk::prelude::*;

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

    let chunk_size = params
        .get("chunk_size")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(config.chunk_size);

    let chunk_overlap = params
        .get("chunk_overlap")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(config.chunk_overlap);

    let chunks = split_into_chunks(text, chunk_size, chunk_overlap);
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
// Algorytm chunkowania tekstu
// =============================================================================

/// Dzieli tekst na chunki po zdaniach z overlap.
/// Przyblizona tokenizacja: 1 token ~ 4 znaki.
fn split_into_chunks(text: &str, chunk_size_tokens: usize, overlap_tokens: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }

    // Zamien rozmiary tokenowe na przyblizone znakowe (1 token ~ 4 znaki)
    let chunk_size_chars = chunk_size_tokens * 4;
    let overlap_chars = overlap_tokens * 4;

    // Rozdziel tekst na zdania
    let sentences = split_into_sentences(text);

    if sentences.is_empty() {
        return vec![text.to_string()];
    }

    let mut chunks: Vec<String> = Vec::new();
    let mut current_chunk = String::new();
    let mut sentence_index = 0;

    while sentence_index < sentences.len() {
        let sentence = &sentences[sentence_index];

        // Jesli dodanie zdania nie przekroczy limitu - dodaj
        if current_chunk.len() + sentence.len() <= chunk_size_chars || current_chunk.is_empty() {
            if !current_chunk.is_empty() && !current_chunk.ends_with(' ') {
                current_chunk.push(' ');
            }
            current_chunk.push_str(sentence);
            sentence_index += 1;
        } else {
            // Chunk pelny - zapisz i zacznij nowy z overlap
            chunks.push(current_chunk.trim().to_string());

            // Overlap: wez koniec poprzedniego chunka
            let prev_chunk = chunks.last().unwrap();
            if overlap_chars > 0 && prev_chunk.len() > overlap_chars {
                let overlap_start = prev_chunk.len() - overlap_chars;
                // Zacznij od granicy slowa
                let adjusted_start = prev_chunk[overlap_start..]
                    .find(' ')
                    .map(|pos| overlap_start + pos + 1)
                    .unwrap_or(overlap_start);
                current_chunk = prev_chunk[adjusted_start..].to_string();
            } else {
                current_chunk = String::new();
            }
        }
    }

    // Ostatni chunk
    let trimmed = current_chunk.trim().to_string();
    if !trimmed.is_empty() {
        chunks.push(trimmed);
    }

    // Jesli nie udalo sie podzielic - zwroc calosc
    if chunks.is_empty() {
        chunks.push(text.to_string());
    }

    chunks
}

/// Rozdziela tekst na zdania po znakach konca zdania (. ! ? \n\n)
fn split_into_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();

    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        let ch = chars[i];

        // Podwojny newline - granica akapitu
        if ch == '\n' && i + 1 < len && chars[i + 1] == '\n' {
            if !current.trim().is_empty() {
                current.push(ch);
                current.push(chars[i + 1]);
                sentences.push(current.trim().to_string());
                current = String::new();
            }
            i += 2;
            continue;
        }

        current.push(ch);

        // Koniec zdania: . ! ? po ktorych jest spacja lub koniec tekstu
        if (ch == '.' || ch == '!' || ch == '?')
            && (i + 1 >= len || chars[i + 1] == ' ' || chars[i + 1] == '\n')
        {
            let trimmed = current.trim().to_string();
            if !trimmed.is_empty() {
                sentences.push(trimmed);
                current = String::new();
            }
        }

        i += 1;
    }

    // Reszta tekstu
    let trimmed = current.trim().to_string();
    if !trimmed.is_empty() {
        sentences.push(trimmed);
    }

    sentences
}
