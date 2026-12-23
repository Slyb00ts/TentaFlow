// ============ File: records.rs - Records of the addon's own process form in the dashboard ============

use super::super::bind::StatePath;
use super::super::component::Component;
use super::super::typed_field::{
    decode_from_value, encode_to_value, ensure_no_duplicate_keys, ensure_tag, missing_field,
    unknown_field, IntoComponentError,
};
use super::component;

/// List, board and pages of the records of one `[[process_form]]` of the addon.
/// The host reads them from Core with the rights of the person who looks, so no
/// value of a record passes through the state of the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRecords {
    pub form_id: String,
    /// A record id written here by the addon opens that record.
    pub open_path: Option<StatePath>,
}

impl ProcessRecords {
    pub const TAG: u16 = 0x070D;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut fields = vec![(0, encode_to_value(&self.form_id)?)];
        if let Some(open_path) = &self.open_path {
            fields.push((1, encode_to_value(open_path)?));
        }
        Ok(component(Self::TAG, id, fields))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "ProcessRecords")?;
        ensure_no_duplicate_keys("ProcessRecords", &c.fields.0)?;
        let mut form_id = None;
        let mut open_path = None;
        for (key, value) in &c.fields.0 {
            match key {
                0 => form_id = Some(decode_from_value(value)?),
                1 => open_path = Some(decode_from_value(value)?),
                other => return Err(unknown_field("ProcessRecords", *other)),
            }
        }
        Ok(Self {
            form_id: form_id.ok_or_else(|| missing_field("ProcessRecords", "form_id"))?,
            open_path,
        })
    }
}
