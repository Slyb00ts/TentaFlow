// =============================================================================
// File: prompts/mod.rs - the prompt library
// Purpose: prompts written once and used in many flows. `store` keeps them and
//          every version of them, `usage` finds the flows that point at one,
//          `fields` fills in the `{name}` places of a text.
// =============================================================================

pub mod fields;
pub mod store;
#[cfg(test)]
pub(crate) mod tests;
pub mod usage;

/// What a block says instead of a version id when it follows the newest one.
pub const LATEST: &str = "latest";

/// Prompt the meeting assistant writes its notes with, shipped by TentaFlow in
/// five languages. Meetings read it by this key, so it cannot be deleted.
pub const MEETING_NOTES: &str = "transcription_summarization";
