// ===== File: dispatch/text_rules.rs - handlers of the Rules screen =====
//
// STT corrections, TTS reading rules and PII masking rules: list, save,
// delete, preview with an unsaved draft, the STT tester (raw transcription
// beside the corrected one) and speech playback. Previews run the same engine
// (`text_rules`) the live paths use.

use std::time::Instant;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    MessageBody, PiiMaskRule, ProtocolError, RewriteSegment, RuleDraft, RuleSet, RulesPayload,
    SttCorrection, TtsReadingRule,
};

use super::{read_rights, HandlerContext};
use crate::auth::ready_roles::right;
use crate::db::models::{
    DbPiiRule, DbSttCorrection, DbTtsCleaningRule, NewPiiRule, SttCorrectionWrite,
    TtsCleaningRuleWrite, UpdatePiiRule,
};
use crate::db::repository::{self, RuleUpdate};
use crate::db::DbPool;
use crate::services::org::DEFAULT_ORG_ID;
use crate::text_rules::{self, CompiledRule, MatchMode};

const STT_MODES: &[&str] = &["words", "fragment", "regex"];
const TTS_MODES: &[&str] = &["words", "fragment", "after_number", "regex"];
const TTS_TYPES: &[&str] = &["abbreviation", "phonetic", "regex_remove", "emoji_range"];
/// Id of a draft that has not been saved yet, as segments report it.
const DRAFT_ID: &str = "draft";

fn payload(req: &MessageBody) -> Result<&RulesPayload, ProtocolError> {
    match req {
        MessageBody::RulesBody(p) => Ok(p),
        _ => Err(ProtocolError::bad_request("expected RulesBody")),
    }
}

fn reply(payload: RulesPayload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::RulesBody(payload))
}

fn db_err(e: impl std::fmt::Display) -> ProtocolError {
    let message = e.to_string();
    if message.contains("UNIQUE constraint failed") {
        return ProtocolError::bad_request("a rule with this pattern already exists");
    }
    ProtocolError::internal(format!("database error: {message}"))
}

fn stt_wire(row: DbSttCorrection) -> SttCorrection {
    SttCorrection {
        id: row.id,
        heard: row.heard,
        replacement: row.replacement,
        match_mode: row.match_mode,
        case_insensitive: row.case_insensitive,
        language: row.language,
        description: row.description.unwrap_or_default(),
        priority: row.priority as i32,
        is_active: row.is_active,
        use_count: row.use_count.max(0) as u64,
        last_used_at: row.last_used_at,
    }
}

fn tts_wire(row: DbTtsCleaningRule) -> TtsReadingRule {
    TtsReadingRule {
        id: row.id.to_string(),
        pattern: row.pattern,
        replacement: row.replacement.unwrap_or_default(),
        rule_type: row.rule_type,
        match_mode: row.match_mode,
        case_insensitive: row.case_insensitive,
        language: row.language,
        description: row.description.unwrap_or_default(),
        priority: row.priority as i32,
        is_active: row.is_active,
    }
}

fn pii_wire(row: DbPiiRule) -> PiiMaskRule {
    PiiMaskRule {
        id: row.id,
        name: row.name,
        category: row.category,
        pattern: row.pattern,
        replacement: row.replacement,
        description: row.description.unwrap_or_default(),
        priority: row.priority as i32,
        is_active: row.is_active,
    }
}

fn mode_of(value: &str, allowed: &[&str]) -> Result<MatchMode, ProtocolError> {
    allowed
        .contains(&value)
        .then(|| MatchMode::parse(value))
        .flatten()
        .ok_or_else(|| ProtocolError::bad_request(format!("unknown match mode '{value}'")))
}

fn language_of(value: &str) -> Result<&str, ProtocolError> {
    let value = value.trim();
    if value == "*" || (value.len() == 2 && value.chars().all(|c| c.is_ascii_lowercase())) {
        Ok(value)
    } else {
        Err(ProtocolError::bad_request(format!(
            "unknown language '{value}'"
        )))
    }
}

fn non_empty<'a>(value: &'a str, field: &str) -> Result<&'a str, ProtocolError> {
    if value.trim().is_empty() {
        Err(ProtocolError::bad_request(format!("{field} is required")))
    } else {
        Ok(value)
    }
}

fn optional(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn id_or(draft_id: &str) -> String {
    if draft_id.is_empty() {
        DRAFT_ID.to_string()
    } else {
        draft_id.to_string()
    }
}

fn compile_stt(rule: &SttCorrection) -> Result<CompiledRule, ProtocolError> {
    non_empty(&rule.heard, "heard")?;
    language_of(&rule.language)?;
    let mode = mode_of(&rule.match_mode, STT_MODES)?;
    CompiledRule::compile(
        id_or(&rule.id),
        &rule.heard,
        &rule.replacement,
        mode,
        rule.case_insensitive,
    )
    .map_err(ProtocolError::bad_request)
}

fn compile_tts(rule: &TtsReadingRule) -> Result<CompiledRule, ProtocolError> {
    non_empty(&rule.pattern, "pattern")?;
    language_of(&rule.language)?;
    if !TTS_TYPES.contains(&rule.rule_type.as_str()) {
        return Err(ProtocolError::bad_request(format!(
            "unknown rule type '{}'",
            rule.rule_type
        )));
    }
    let mode = mode_of(&rule.match_mode, TTS_MODES)?;
    CompiledRule::compile(
        id_or(&rule.id),
        &rule.pattern,
        &rule.replacement,
        mode,
        rule.case_insensitive,
    )
    .map_err(ProtocolError::bad_request)
}

fn compile_pii(rule: &PiiMaskRule) -> Result<CompiledRule, ProtocolError> {
    non_empty(&rule.name, "name")?;
    non_empty(&rule.pattern, "pattern")?;
    CompiledRule::compile(
        id_or(&rule.id),
        &rule.pattern,
        &rule.replacement,
        MatchMode::Regex,
        false,
    )
    .map_err(ProtocolError::bad_request)
}

#[handler(variant = "RulesListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn rules_list(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::SYSTEM_READ)?;
    payload(req)?;
    let db = &ctx.state.db;
    let stt = repository::list_stt_corrections(db).map_err(db_err)?;
    let tts = repository::list_tts_cleaning_rules(db).map_err(db_err)?;
    let pii = repository::list_pii_rules(db, DEFAULT_ORG_ID, 0, 1000).map_err(db_err)?;
    reply(RulesPayload::ListResponse {
        stt: stt.into_iter().map(stt_wire).collect(),
        tts: tts.into_iter().map(tts_wire).collect(),
        pii: pii.into_iter().map(pii_wire).collect(),
    })
}

#[handler(variant = "RulesSaveRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn rules_save(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let RulesPayload::SaveRequest { rule } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected SaveRequest"));
    };
    let db = &ctx.state.db;
    let id = match rule {
        RuleDraft::Stt(rule) => save_stt(db, rule)?,
        RuleDraft::Tts(rule) => save_tts(db, rule)?,
        RuleDraft::Pii(rule) => save_pii(db, rule)?,
    };
    reply(RulesPayload::SaveResponse { id })
}

fn save_stt(db: &DbPool, rule: &SttCorrection) -> Result<String, ProtocolError> {
    compile_stt(rule)?;
    let write = SttCorrectionWrite {
        heard: rule.heard.trim(),
        replacement: &rule.replacement,
        match_mode: &rule.match_mode,
        case_insensitive: rule.case_insensitive,
        language: rule.language.trim(),
        description: optional(&rule.description),
        priority: rule.priority as i64,
        is_active: rule.is_active,
    };
    let id = if rule.id.is_empty() {
        repository::create_stt_correction(db, &write).map_err(db_err)?
    } else if repository::update_stt_correction(db, &rule.id, &write).map_err(db_err)? {
        rule.id.clone()
    } else {
        return Err(ProtocolError::not_found("STT correction not found"));
    };
    text_rules::stt::invalidate();
    Ok(id)
}

fn save_tts(db: &DbPool, rule: &TtsReadingRule) -> Result<String, ProtocolError> {
    compile_tts(rule)?;
    let write = TtsCleaningRuleWrite {
        rule_type: &rule.rule_type,
        pattern: rule.pattern.trim(),
        replacement: &rule.replacement,
        match_mode: &rule.match_mode,
        case_insensitive: rule.case_insensitive,
        language: rule.language.trim(),
        description: optional(&rule.description),
        priority: rule.priority as i64,
        is_active: rule.is_active,
    };
    let duplicate = || ProtocolError::bad_request("a rule of this type already reads this text");
    let id = if rule.id.is_empty() {
        repository::create_tts_cleaning_rule(db, &write)
            .map_err(db_err)?
            .ok_or_else(duplicate)?
    } else {
        match repository::update_tts_cleaning_rule(db, &rule.id, &write).map_err(db_err)? {
            RuleUpdate::Saved => rule.id.clone(),
            RuleUpdate::NotFound => return Err(ProtocolError::not_found("TTS rule not found")),
            RuleUpdate::Duplicate => return Err(duplicate()),
        }
    };
    crate::tts::clean_cache::invalidate();
    Ok(id)
}

fn save_pii(db: &DbPool, rule: &PiiMaskRule) -> Result<String, ProtocolError> {
    compile_pii(rule)?;
    let name = rule.name.trim();
    let category = rule.category.trim();
    let description = optional(&rule.description);
    let id = if rule.id.is_empty() {
        repository::create_pii_rule(
            db,
            &NewPiiRule {
                org_id: DEFAULT_ORG_ID,
                name,
                category,
                pattern: &rule.pattern,
                replacement: &rule.replacement,
                priority: rule.priority as i64,
                description,
                test_examples: None,
            },
        )
        .map_err(db_err)?
    } else {
        rule.id.clone()
    };
    // A new row starts active; a draft saved disabled needs the update too.
    if !rule.id.is_empty() || !rule.is_active {
        let existing = repository::get_pii_rule(db, DEFAULT_ORG_ID, &id)
            .map_err(db_err)?
            .ok_or_else(|| ProtocolError::not_found("PII rule not found"))?;
        repository::update_pii_rule(
            db,
            &UpdatePiiRule {
                id: &id,
                org_id: DEFAULT_ORG_ID,
                name,
                category,
                pattern: &rule.pattern,
                replacement: &rule.replacement,
                is_active: rule.is_active,
                priority: rule.priority as i64,
                description,
                test_examples: existing.test_examples.as_deref(),
            },
        )
        .map_err(db_err)?;
    }
    Ok(id)
}

#[handler(variant = "RulesDeleteRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn rules_delete(req: &MessageBody, ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let RulesPayload::DeleteRequest { set, id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected DeleteRequest"));
    };
    let db = &ctx.state.db;
    let deleted = match set {
        RuleSet::Stt => {
            let deleted = repository::delete_stt_correction(db, id).map_err(db_err)?;
            text_rules::stt::invalidate();
            deleted
        }
        RuleSet::Tts => {
            let deleted = repository::delete_tts_cleaning_rule(db, id).map_err(db_err)?;
            crate::tts::clean_cache::invalidate();
            deleted
        }
        RuleSet::Pii => {
            let exists = repository::get_pii_rule(db, DEFAULT_ORG_ID, id)
                .map_err(db_err)?
                .is_some();
            repository::delete_pii_rule(db, DEFAULT_ORG_ID, id).map_err(db_err)?;
            exists
        }
    };
    reply(RulesPayload::DeleteResponse { deleted })
}

/// The active stored rules of `set` for `language`, in priority order, with
/// `draft` in place of the stored rule it edits (or added when new).
fn preview_rules(
    db: &DbPool,
    set: RuleSet,
    language: Option<&str>,
    draft: Option<&RuleDraft>,
) -> Result<Result<Vec<CompiledRule>, String>, ProtocolError> {
    // (id, priority, compiled) of every rule that takes part.
    let mut rules: Vec<(String, i64, CompiledRule)> = Vec::new();
    match set {
        RuleSet::Stt => {
            for row in repository::list_stt_corrections(db).map_err(db_err)? {
                if row.is_active && text_rules::language_matches(&row.language, language) {
                    if let Ok(rule) = text_rules::stt::compile(&row) {
                        rules.push((row.id.clone(), row.priority, rule));
                    }
                }
            }
        }
        RuleSet::Tts => {
            for row in repository::list_tts_cleaning_rules(db).map_err(db_err)? {
                if row.is_active && text_rules::language_matches(&row.language, language) {
                    if let Ok(rule) = crate::tts::clean_cache::compile(&row) {
                        rules.push((row.id.clone(), row.priority, rule));
                    }
                }
            }
        }
        RuleSet::Pii => {
            for row in repository::list_pii_rules_active(db, DEFAULT_ORG_ID).map_err(db_err)? {
                if let Ok(rule) = CompiledRule::compile(
                    row.id.clone(),
                    &row.pattern,
                    &row.replacement,
                    MatchMode::Regex,
                    false,
                ) {
                    rules.push((row.id.clone(), row.priority, rule));
                }
            }
        }
    }
    if let Some(draft) = draft {
        let (id, priority, compiled) = match (set, draft) {
            (RuleSet::Stt, RuleDraft::Stt(r)) => (&r.id, r.priority, compile_stt(r)),
            (RuleSet::Tts, RuleDraft::Tts(r)) => (&r.id, r.priority, compile_tts(r)),
            (RuleSet::Pii, RuleDraft::Pii(r)) => (&r.id, r.priority, compile_pii(r)),
            _ => {
                return Err(ProtocolError::bad_request(
                    "draft belongs to another rule set",
                ))
            }
        };
        let compiled = match compiled {
            Ok(rule) => rule,
            Err(error) => return Ok(Err(error.message)),
        };
        rules.retain(|(stored, _, _)| stored != id);
        let priority = priority as i64;
        let at = rules
            .iter()
            .position(|(_, p, _)| *p < priority)
            .unwrap_or(rules.len());
        rules.insert(at, (id_or(id), priority, compiled));
    }
    Ok(Ok(rules.into_iter().map(|(_, _, rule)| rule).collect()))
}

fn rewrite_for(set: RuleSet, rules: &[CompiledRule], text: &str) -> Vec<RewriteSegment> {
    match set {
        RuleSet::Tts => crate::tts::clean_cache::clean_segments(text, rules),
        RuleSet::Stt | RuleSet::Pii => text_rules::rewrite(rules, text),
    }
}

#[handler(variant = "RulesPreviewRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn rules_preview(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    read_rights::require(ctx, right::SYSTEM_READ)?;
    let RulesPayload::PreviewRequest {
        set,
        text,
        language,
        draft,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected PreviewRequest"));
    };
    let language = language.as_deref().filter(|l| *l != "*");
    match preview_rules(&ctx.state.db, *set, language, draft.as_ref())? {
        Ok(rules) => reply(RulesPayload::PreviewResponse {
            segments: rewrite_for(*set, &rules, text),
            error: None,
        }),
        Err(error) => reply(RulesPayload::PreviewResponse {
            segments: vec![RewriteSegment {
                text: text.clone(),
                original: None,
                rule_id: None,
            }],
            error: Some(error),
        }),
    }
}

/// Transcribes with the chosen model exactly as a live call would, minus the
/// corrections, then applies them here so the screen shows both texts.
#[handler(variant = "RulesSttTestRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn rules_stt_test(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let RulesPayload::SttTestRequest {
        audio,
        filename,
        model,
        language,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected SttTestRequest"));
    };
    if audio.is_empty() {
        return Err(ProtocolError::bad_request("audio is empty"));
    }
    let model = non_empty(model, "model")?.to_string();
    let language = language.clone().filter(|l| !l.is_empty() && l != "*");
    let executor = ctx
        .state
        .router
        .executor()
        .ok_or_else(|| ProtocolError::internal("STT executor is not running"))?;
    let request = crate::api::openai::types::TranscriptionRequest {
        file: std::sync::Arc::from(audio.clone().into_boxed_slice()),
        filename: if filename.is_empty() {
            "audio.wav".to_string()
        } else {
            filename.clone()
        },
        model,
        language: language.clone(),
        prompt: None,
        response_format: Some("verbose_json".to_string()),
        temperature: None,
        timestamp_granularities: None,
        no_speech_threshold: None,
        avg_logprob_threshold: None,
        compression_ratio_threshold: None,
        options: Default::default(),
    };
    let mut exec_ctx = crate::services::runtime::context::ExecutionContext::new(
        None,
        crate::flow_engine::dispatcher::FlowOrigin::Dashboard,
        super::handlers::handler_actor(ctx),
    );
    // The tester names its model: that model answers or the test fails.
    exec_ctx.exact_model = true;
    let started = Instant::now();
    let response = executor
        .transcribe_uncorrected(request, &mut exec_ctx)
        .await
        .map_err(|e| ProtocolError::internal(format!("STT: {e}")))?;
    let stt_ms = started.elapsed().as_millis() as u64;

    let detected = response.language.clone().or(language);
    let started = Instant::now();
    let rules = text_rules::stt::rules_for(&ctx.state.db, detected.as_deref());
    let segments = text_rules::rewrite(&rules, &response.text);
    let rules_us = started.elapsed().as_micros() as u64;
    reply(RulesPayload::SttTestResponse {
        raw: response.text,
        segments,
        language: detected,
        stt_ms,
        rules_us,
        audio_ms: response
            .duration
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|d| (d * 1000.0) as u64),
    })
}

/// Synthesizes like every TTS call does, reading rules included.
#[handler(variant = "RulesSpeakRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn rules_speak(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let RulesPayload::SpeakRequest { text, model, voice } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected SpeakRequest"));
    };
    non_empty(text, "text")?;
    let request = crate::api::openai::types::TTSRequest {
        model: non_empty(model, "model")?.to_string(),
        input: text.clone(),
        voice: voice.clone(),
        response_format: Some("wav".to_string()),
        speed: None,
        language: None,
    };
    let result = ctx
        .state
        .router
        .synthesize_speech(
            &request,
            None,
            crate::flow_engine::dispatcher::FlowOrigin::Dashboard,
            super::handlers::handler_actor(ctx),
        )
        .await
        .map_err(|e| ProtocolError::internal(format!("TTS: {e}")))?;
    reply(RulesPayload::SpeakResponse {
        bytes: result.response.bytes,
        format: result.response.format,
    })
}
