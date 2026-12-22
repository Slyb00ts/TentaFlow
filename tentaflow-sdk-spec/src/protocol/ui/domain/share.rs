// ============ File: share.rs - Sharing and project membership selection in the dashboard ============

use super::super::bind::StatePath;
use super::super::component::Component;
use super::super::typed_field::{
    decode_from_value, encode_to_value, ensure_no_duplicate_keys, ensure_tag, missing_field,
    unknown_field, IntoComponentError,
};
use super::component;

/// The dialog edits a local draft. Only an explicit submit asks the addon
/// to apply the selected subjects. Inherited permissions are read-only.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareDialog {
    pub dialog_path: StatePath,
    pub suggestions_path: StatePath,
    pub progress_path: StatePath,
}

impl ShareDialog {
    pub const TAG: u16 = 0x070C;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let fields = vec![
            (0, encode_to_value(&self.dialog_path)?),
            (1, encode_to_value(&self.suggestions_path)?),
            (2, encode_to_value(&self.progress_path)?),
        ];
        Ok(component(Self::TAG, id, fields))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "ShareDialog")?;
        ensure_no_duplicate_keys("ShareDialog", &c.fields.0)?;
        let mut dialog_path = None;
        let mut suggestions_path = None;
        let mut progress_path = None;
        for (key, value) in &c.fields.0 {
            match key {
                0 => dialog_path = Some(decode_from_value(value)?),
                1 => suggestions_path = Some(decode_from_value(value)?),
                2 => progress_path = Some(decode_from_value(value)?),
                other => return Err(unknown_field("ShareDialog", *other)),
            }
        }
        Ok(Self {
            dialog_path: dialog_path.ok_or_else(|| missing_field("ShareDialog", "dialog_path"))?,
            suggestions_path: suggestions_path
                .ok_or_else(|| missing_field("ShareDialog", "suggestions_path"))?,
            progress_path: progress_path
                .ok_or_else(|| missing_field("ShareDialog", "progress_path"))?,
        })
    }
}
