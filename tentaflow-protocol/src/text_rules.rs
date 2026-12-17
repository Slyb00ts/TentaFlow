// =============================================================================
// File: text_rules.rs - wire of the Rules screen
// Purpose: one `MessageBody::RulesBody` slot for the three places where the
//          node rewrites text: STT corrections (what speech recognition heard),
//          TTS reading rules (what the voice reads) and PII masking (what a
//          flow's PII filter hides from a model). Testers return the rewrite as
//          segments, so the screen can show which rule produced which part.
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum RuleSet {
    Stt,
    Tts,
    Pii,
}

/// A correction applied to every transcription. `match_mode` is `words`,
/// `fragment` or `regex`; `language` is an ISO-639-1 code or `*`.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct SttCorrection {
    /// Empty when creating.
    pub id: String,
    pub heard: String,
    pub replacement: String,
    pub match_mode: String,
    pub case_insensitive: bool,
    pub language: String,
    pub description: String,
    pub priority: i32,
    pub is_active: bool,
    pub use_count: u64,
    pub last_used_at: Option<String>,
}

/// A rule applied to text before speech synthesis. `rule_type` is
/// `abbreviation`, `phonetic` or `regex_remove`; `match_mode` is `words`,
/// `fragment`, `after_number` or `regex`.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TtsReadingRule {
    /// Empty when creating.
    pub id: String,
    pub pattern: String,
    pub replacement: String,
    pub rule_type: String,
    pub match_mode: String,
    pub case_insensitive: bool,
    pub language: String,
    pub description: String,
    pub priority: i32,
    pub is_active: bool,
}

/// A regular expression masked by the flow block "PII filter".
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PiiMaskRule {
    /// Empty when creating.
    pub id: String,
    pub name: String,
    pub category: String,
    pub pattern: String,
    pub replacement: String,
    pub description: String,
    pub priority: i32,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum RuleDraft {
    Stt(SttCorrection),
    Tts(TtsReadingRule),
    Pii(PiiMaskRule),
}

/// One piece of rewritten text: `original` and `rule_id` are set only for a
/// piece a rule produced (an empty `text` means the rule removed it).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct RewriteSegment {
    pub text: String,
    pub original: Option<String>,
    pub rule_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum RulesPayload {
    ListRequest,
    ListResponse {
        stt: Vec<SttCorrection>,
        tts: Vec<TtsReadingRule>,
        pii: Vec<PiiMaskRule>,
    },
    SaveRequest {
        rule: RuleDraft,
    },
    SaveResponse {
        id: String,
    },
    DeleteRequest {
        set: RuleSet,
        id: String,
    },
    DeleteResponse {
        deleted: bool,
    },
    /// Rewrites `text` with the active rules of `set`; a `draft` replaces the
    /// stored rule with its id (or joins the set when new), so an edit dialog
    /// shows its effect before saving.
    PreviewRequest {
        set: RuleSet,
        text: String,
        language: Option<String>,
        draft: Option<RuleDraft>,
    },
    PreviewResponse {
        segments: Vec<RewriteSegment>,
        /// The draft does not compile (e.g. an invalid regular expression).
        error: Option<String>,
    },
    /// Transcribes `audio` with `model` WITHOUT corrections and returns the
    /// raw text beside the corrected one.
    SttTestRequest {
        #[serde(with = "serde_bytes")]
        audio: Vec<u8>,
        filename: String,
        model: String,
        language: Option<String>,
    },
    SttTestResponse {
        raw: String,
        segments: Vec<RewriteSegment>,
        language: Option<String>,
        stt_ms: u64,
        rules_us: u64,
        audio_ms: Option<u64>,
    },
    /// Synthesizes `text` the way every TTS call does (reading rules applied).
    SpeakRequest {
        text: String,
        model: String,
        voice: String,
    },
    SpeakResponse {
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
        format: String,
    },
}
