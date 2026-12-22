// =============================================================================
// Plik: metrics/token_counter.rs
// Opis: Szybka estymacja liczby tokenow na podstawie dlugosci tekstu (chars/4).
// =============================================================================

/// Szybka estymacja liczby tokenow dla dowolnego tekstu.
///
/// Uzywa heurystyki chars / 4 (zaokraglenie w gore).
/// Dokladnosc ~80% dla tekstu angielskiego, ~60% dla polskiego.
pub fn estimate_tokens(text: &str) -> u64 {
    let len = text.len() as u64;
    // Zaokraglenie w gore: (len + 3) / 4
    (len + 3) / 4
}

/// Zlicza estymowane tokeny wejsciowe z tablicy wiadomosci chat.
///
/// Iteruje po polach "content" kazdej wiadomosci i sumuje estymacje.
pub fn count_request_tokens(messages: &[serde_json::Value]) -> u64 {
    messages
        .iter()
        .filter_map(|msg| msg.get("content"))
        .map(|content| match content {
            serde_json::Value::String(s) => estimate_tokens(s),
            // Multimodal content (tablica z czesciami text/image)
            serde_json::Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                .map(estimate_tokens)
                .sum(),
            _ => 0,
        })
        .sum()
}

/// Zlicza estymowane tokeny wyjsciowe z tekstu odpowiedzi.
pub fn count_response_tokens(text: &str) -> u64 {
    estimate_tokens(text)
}
