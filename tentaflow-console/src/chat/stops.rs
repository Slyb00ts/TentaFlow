// =============================================================================
// File: tentaflow-console/src/chat/stops.rs
// Purpose: What a person reads when a question got no answer. The server says why
//          in English and for its own log; the ways it says it are the ones of
//          `flow_engine/chat_turn.rs`, `dispatch/picture.rs` and the layer that
//          protects data.
// =============================================================================

use tentaflow_view::Locale;

use super::files::{file_refused, picture_refused};
use super::kept::Kind;

/// The codes of the layer that protects data, by what a person can do about them.
const PROTECTED: [(&str, &str); 15] = [
    ("stop.text", "unreadable_text unsupported_encoding lossy_text empty_document pdf_unreadable office_unreadable office_xml image_unreadable invalid_blob binary_record"),
    ("stop.format", "unsupported_format binary_input unapproved_binary unsupported_payload unsupported_training_format"),
    ("stop.size", "file_size_limit text_size_limit office_size_limit marker_limit too_many_inputs training_size"),
    ("stop.check", "classifier_unavailable detector_unavailable evidence_unavailable answer_unavailable speech_model_unavailable speech_rules_unavailable inspection_unavailable"),
    ("stop.review", "schema_mismatch missing_private_field residual_data expected_object missing_records unsafe_field numeric_identifier secret marker_conflict unexpected_marker unhandled_refusal"),
    ("stop.public_field", "personal_data_in_public_field"),
    ("stop.address", "personal_data_in_address"),
    ("stop.marker", "malformed_marker"),
    ("stop.recipient", "invalid_or_expired_marker"),
    ("stop.destination", "release_target_mismatch"),
    ("stop.not_approved", "release_not_approved"),
    ("stop.model", "unbound_service ambiguous_model model_changed model_version_conflict unverified_peer local_only uncontrolled_provider"),
    ("stop.version", "model_version_required"),
    ("stop.changed", "version_mismatch evidence_conflict index_version_conflict index_version_unknown"),
    ("stop.access", "access_denied tenant_mismatch"),
];

/// The word that begins right after `before`.
fn word_after<'a>(says: &'a str, before: &str) -> Option<&'a str> {
    let rest = &says[says.find(before)? + before.len()..];
    let end = rest.find(|letter: char| !letter.is_ascii_lowercase() && letter != '_').unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// Why the protection of data stopped it.
fn protected(locale: &Locale, says: &str) -> Option<String> {
    let code = ["data protection blocked the operation (", "privacy review required (", "data_protection."].iter().find_map(|before| word_after(says, before))?;
    let key = PROTECTED.iter().find(|(_, codes)| codes.split(' ').any(|own| own == code)).map_or("stop.other", |(key, _)| key);
    Some(locale.t(key).into())
}

/// Why nothing came of a question.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub kind: Kind,
    pub reason: Option<String>,
    /// The same files would be refused again, and so would the same picture.
    pub last: bool,
    /// The question cannot be executed once more.
    pub past: bool,
}

/// `names` are the files that were sent, in the order they stood.
pub fn stop(locale: &Locale, says: &str, names: &[String]) -> Stop {
    let files = refused_files(locale, says, names);
    let picture = word_after(says, "chat picture refused (").filter(|why| ["gone", "message", "size", "pixels", "format", "model"].contains(why));
    let repeat = word_after(says, "chat repeat refused (");
    let reason = protected(locale, says)
        .or_else(|| files.clone())
        .or_else(|| picture.map(|why| picture_refused(locale, why)))
        .or_else(|| match repeat? {
            "unavailable" => Some(locale.t("chat.repeat.unavailable").into()),
            "changed" => Some(locale.t("chat.repeat.changed").into()),
            "running" => Some(locale.t("chat.repeat.running").into()),
            _ => None,
        })
        .or_else(|| says.contains("stt adapter: no model").then(|| locale.t("phone.off").into()))
        .or_else(|| says.contains("no right to use").then(|| locale.t("chat.right").into()));
    Stop {
        kind: if says.to_ascii_lowercase().contains("no model") { Kind::Unavailable } else { Kind::Fault },
        reason,
        last: files.is_some() || picture.is_some_and(|why| why != "gone"),
        past: matches!(repeat, Some("unavailable" | "changed")),
    }
}

/// `chat attachment 2 refused (binary)`: the file by its place, because the log
/// of the server must not hold what it is called.
fn refused_files(locale: &Locale, says: &str, names: &[String]) -> Option<String> {
    let rest = says.split("chat attachment").nth(1)?;
    let rest = rest.strip_prefix('s').unwrap_or(rest).strip_prefix(' ')?;
    let digits = rest.find(|letter: char| !letter.is_ascii_digit()).unwrap_or(0);
    let place: Option<usize> = rest[..digits].parse().ok();
    let why = word_after(rest[digits..].trim_start().strip_prefix("refused")?, " (")?;
    let name = place.and_then(|nth| names.get(nth.checked_sub(1)?)).map_or("", String::as_str);
    file_refused(locale, why, name)
}

/// The two ways a stream begins that carries an error instead of an answer. An
/// answer that only looks a little like it stays an answer.
pub fn is_fault(delta: &str) -> bool {
    let delta = delta.trim_start();
    ["[routing error]", "[stream error]"].iter().any(|tag| delta.strip_prefix(tag).is_some_and(|rest| rest.starts_with(char::is_whitespace)))
}
