// ============ File: human_tasks/refusal.rs - coded refusals of the people layer, worded by the client ============

use std::collections::BTreeMap;

/// Why a request about a person's task is refused. The client builds the
/// sentence from `code` and `params`; the message is only the log form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRefusal {
    pub code: &'static str,
    pub params: BTreeMap<String, String>,
    /// A question of who may act, not of what was sent.
    pub denied: bool,
}

impl TaskRefusal {
    pub fn invalid(code: &'static str) -> Self {
        Self { code, params: BTreeMap::new(), denied: false }
    }

    pub fn denied(code: &'static str) -> Self {
        Self { denied: true, ..Self::invalid(code) }
    }

    pub fn with(mut self, key: &str, value: impl Into<String>) -> Self {
        self.params.insert(key.to_string(), value.into());
        self
    }
}

impl std::fmt::Display for TaskRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code)?;
        for (key, value) in &self.params {
            write!(formatter, " {key}={value}")?;
        }
        Ok(())
    }
}

impl std::error::Error for TaskRefusal {}
