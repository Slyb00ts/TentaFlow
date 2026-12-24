// ===== File: flow_engine/node_adapters/settings.rs - why the settings of a block cannot be saved =====

/// `code` is for the editor, which words it in the author's language, `text` for a run.
/// `name` is the part of the settings it is about.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{text}")]
pub struct SettingsError {
    pub code: &'static str,
    pub name: String,
    text: String,
}

impl SettingsError {
    pub fn new(code: &'static str, text: impl Into<String>) -> Self {
        Self::about("", code, text)
    }

    pub fn about(name: impl Into<String>, code: &'static str, text: impl Into<String>) -> Self {
        Self {
            code,
            name: name.into(),
            text: text.into(),
        }
    }
}

pub fn require(ok: bool, code: &'static str, text: impl Into<String>) -> Result<(), SettingsError> {
    if ok {
        Ok(())
    } else {
        Err(SettingsError::new(code, text))
    }
}
