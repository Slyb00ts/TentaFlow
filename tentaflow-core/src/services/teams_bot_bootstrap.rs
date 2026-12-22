// =============================================================================
// Plik: teams_bot_bootstrap.rs
// Opis: Idempotentna inicjalizacja domyślnych aliasów modeli dla teams-bota.
// =============================================================================

use anyhow::Result;

use crate::db::{repository, DbPool};

/// Nazwy aliasów używanych przez teams-bota - pusty `target_model` sygnalizuje
/// że user powinien przypisać konkretny model w UI. `teams-llm` jest LLM
/// generujacy odpowiedzi bota w real-time, oddzielny od `teams-summarization`
/// ktory robi okresowe podsumowania.
const TEAMS_ALIASES: &[&str] = &["teams-stt", "teams-summarization", "teams-tts", "teams-llm"];

/// Tworzy (jeśli brak) domyślne aliasy dla teams-bota. Bezpieczna do
/// wywołania wielokrotnie - istniejące wpisy nie są modyfikowane, żeby nie
/// nadpisać ustawień użytkownika. Flow orchestratora nie jest seedowany -
/// default to "Default Chat", a konkretny flow przypisuje user w ustawieniach
/// Meeting Bota (`flow_id`).
pub async fn ensure_teams_bot_defaults(pool: &DbPool) -> Result<()> {
    for alias in TEAMS_ALIASES {
        ensure_alias(pool, alias)?;
    }
    Ok(())
}

fn ensure_alias(pool: &DbPool, alias: &str) -> Result<()> {
    // R7.P2: musimy obsluzyc rowniez wpisy *nieaktywne* - `resolve_model_alias`
    // zwraca tylko aktywne, wiec wczesniejszy `is_some()` + INSERT walil sie
    // o `alias TEXT UNIQUE` przy reaktywacji bota po deaktywacji.
    // `create_or_reactivate_model_alias` robi atomicznie: jak istnieje (active
    // lub inactive) → reactivate (z chain-checkiem); inaczej → INSERT.
    // `target_model` zostaje pusty - zostanie uzupelniony recznie w UI.
    repository::create_or_reactivate_model_alias(
        pool,
        alias,
        "",
        "first_available",
        "addon",
        Some("teams-bot"),
    )?;
    Ok(())
}
