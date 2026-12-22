// =============================================================================
// File: text_rules/stt.rs - STT corrections applied to every transcription
// Purpose: keeps the compiled `stt_corrections` in memory (reloaded after every
//          change, local or replicated) and rewrites a finished transcription:
//          its text, segments and speaker turns. Usage counters are written off
//          the request path.
// =============================================================================

use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;

use super::{CompiledRule, MatchMode};
use crate::api::openai::types::TranscriptionResponse;
use crate::db::{models::DbSttCorrection, repository, DbPool};

struct Correction {
    rule: CompiledRule,
    language: String,
}

type Cache = RwLock<Option<Arc<Vec<Correction>>>>;

static CACHE: OnceLock<Cache> = OnceLock::new();

fn cache() -> &'static Cache {
    CACHE.get_or_init(|| RwLock::new(None))
}

/// Compiles one stored correction; the error names what is wrong with it.
pub fn compile(row: &DbSttCorrection) -> Result<CompiledRule, String> {
    let mode = MatchMode::parse(&row.match_mode)
        .filter(|m| *m != MatchMode::AfterNumber)
        .ok_or_else(|| format!("unknown match mode '{}'", row.match_mode))?;
    CompiledRule::compile(
        row.id.clone(),
        &row.heard,
        &row.replacement,
        mode,
        row.case_insensitive,
    )
}

/// Drops the compiled corrections after any write to `stt_corrections`, local
/// or replicated; the next transcription reloads them.
pub fn invalidate() {
    *cache().write() = None;
}

fn refresh(db: &DbPool) {
    match repository::list_stt_corrections(db) {
        Ok(rows) => {
            let compiled = rows
                .iter()
                .filter(|row| row.is_active)
                .filter_map(|row| match compile(row) {
                    Ok(rule) => Some(Correction {
                        rule,
                        language: row.language.clone(),
                    }),
                    Err(error) => {
                        tracing::warn!(rule_id = %row.id, %error, "STT correction skipped");
                        None
                    }
                })
                .collect();
            *cache().write() = Some(Arc::new(compiled));
        }
        Err(error) => tracing::warn!(%error, "STT corrections not reloaded"),
    }
}

fn active(db: &DbPool) -> Arc<Vec<Correction>> {
    if let Some(loaded) = cache().read().as_ref() {
        return loaded.clone();
    }
    refresh(db);
    cache().read().clone().unwrap_or_default()
}

/// The active corrections that apply to text in `language`.
pub fn rules_for(db: &DbPool, language: Option<&str>) -> Vec<CompiledRule> {
    active(db)
        .iter()
        .filter(|c| super::language_matches(&c.language, language))
        .map(|c| c.rule.clone())
        .collect()
}

/// Rewrites a finished transcription with the active corrections. The
/// language the engine detected wins over the one the caller asked for.
pub fn correct_transcription(
    db: &DbPool,
    requested_language: Option<&str>,
    response: &mut TranscriptionResponse,
) {
    let language = response.language.as_deref().or(requested_language);
    let rules = rules_for(db, language);
    if rules.is_empty() {
        return;
    }
    let segments = super::rewrite(&rules, &response.text);
    let hits = super::hit_counts(&segments);
    if hits.is_empty() {
        return;
    }
    response.text = super::join(&segments);
    for segment in response.segments.iter_mut().flatten() {
        segment.text = super::apply(&rules, &segment.text);
    }
    for turn in response.speakers.iter_mut().flatten() {
        turn.text = super::apply(&rules, &turn.text);
    }
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(error) = repository::record_stt_correction_hits(&db, &hits) {
            tracing::warn!(%error, "STT correction usage not recorded");
        }
    });
}
