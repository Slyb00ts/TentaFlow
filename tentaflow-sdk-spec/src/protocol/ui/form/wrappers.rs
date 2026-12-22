// =============================================================================
// File: protocol/ui/form/wrappers.rs - FormField/FormGroup/FormSection/Form + FormValidator (catalog §5)
// =============================================================================

use crate::protocol::wire_union::{count, UnionReader, UnionWriter};
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use super::super::super::control::CborMap;
use super::super::super::value::Value;
use super::super::bind::BindRef;
use super::super::component::{Component, FieldMap};
use super::super::tokens::{FormFieldLayout, FormLayout, Spacing};
use super::super::typed_field::{
    decode_from_value, encode_to_value, ensure_no_duplicate_keys, ensure_tag, missing_field,
    unknown_field, IntoComponentError,
};

#[inline]
fn component(tag: u16, id: impl Into<String>, fields: Vec<(u8, Value)>) -> Component {
    Component {
        tag,
        id: id.into(),
        fields: FieldMap(fields),
        handlers: None,
        bind: None,
        a11y: None,
        visibility: None,
        test_id: None,
    }
}

// -----------------------------------------------------------------------------
// FormValidator - discriminated union (catalog §5 0x031D)
// -----------------------------------------------------------------------------

/// Most field ids one cross-field validator names.
pub const FORM_VALIDATOR_MAX_FIELDS: usize = 64;

/// Form-level cross-field validator (catalog §5 `FormValidator`).
#[derive(Debug, Clone, PartialEq)]
pub enum FormValidator {
    AllRequired {
        field_ids: Vec<String>,
    },
    AnyRequired {
        field_ids: Vec<String>,
        error_message: BindRef,
    },
    Match {
        field_a: String,
        field_b: String,
    },
    Custom {
        id: String,
        params: Option<CborMap>,
    },
}

wire_union_meta! {
    FormValidator => form_validator {
        AllRequired = 0 => "all_required" {
            field_ids = 1: "Array<tstr>",
        },
        AnyRequired = 1 => "any_required" {
            field_ids = 1: "Array<tstr>",
            error_message = 2: "BindRef",
        },
        Match = 2 => "match" {
            field_a = 1: "tstr",
            field_b = 2: "tstr",
        },
        Custom = 3 => "custom" {
            id = 1: "tstr",
            params = 2: "Option<CborMap>",
        },
    }
}

impl<C> Encode<C> for FormValidator {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use form_validator as k;
        match self {
            Self::AllRequired { field_ids } => {
                let mut w = UnionWriter::new(e, k::AllRequired, 1)?;
                w.field(k::AllRequired::field_ids, field_ids, ctx)?;
                w.end()
            }
            Self::AnyRequired {
                field_ids,
                error_message,
            } => {
                let mut w = UnionWriter::new(e, k::AnyRequired, 2)?;
                w.field(k::AnyRequired::field_ids, field_ids, ctx)?;
                w.field(k::AnyRequired::error_message, error_message, ctx)?;
                w.end()
            }
            Self::Match { field_a, field_b } => {
                let mut w = UnionWriter::new(e, k::Match, 2)?;
                w.field(k::Match::field_a, field_a, ctx)?;
                w.field(k::Match::field_b, field_b, ctx)?;
                w.end()
            }
            Self::Custom { id, params } => {
                let mut w = UnionWriter::new(e, k::Custom, count(1, &[params.is_some()]))?;
                w.field(k::Custom::id, id, ctx)?;
                w.opt(k::Custom::params, params, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for FormValidator {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use form_validator as k;
        let (mut r, disc) = UnionReader::begin(d, "FormValidator")?;
        let v = match disc {
            k::AllRequired => Self::AllRequired {
                field_ids: r.req_list(
                    k::AllRequired::field_ids,
                    FORM_VALIDATOR_MAX_FIELDS,
                    "field_ids",
                    ctx,
                )?,
            },
            k::AnyRequired => Self::AnyRequired {
                field_ids: r.req_list(
                    k::AnyRequired::field_ids,
                    FORM_VALIDATOR_MAX_FIELDS,
                    "field_ids",
                    ctx,
                )?,
                error_message: r.req(k::AnyRequired::error_message, "error_message", ctx)?,
            },
            k::Match => Self::Match {
                field_a: r.req(k::Match::field_a, "field_a", ctx)?,
                field_b: r.req(k::Match::field_b, "field_b", ctx)?,
            },
            k::Custom => Self::Custom {
                id: r.req(k::Custom::id, "id", ctx)?,
                params: r.opt(k::Custom::params, ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

// -----------------------------------------------------------------------------
// 0x031A - FormField
// -----------------------------------------------------------------------------

/// Wrapper for any form input with label/hint/error (catalog §5 0x031A).
#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub label: BindRef,
    pub hint: Option<BindRef>,
    pub error: Option<BindRef>,
    pub required: bool,
    pub child: Component,
    pub layout: FormFieldLayout,
}

impl FormField {
    pub const TAG: u16 = 0x031A;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(6);
        e.push((0, encode_to_value(&self.label)?));
        if let Some(v) = &self.hint {
            e.push((1, encode_to_value(v)?));
        }
        if let Some(v) = &self.error {
            e.push((2, encode_to_value(v)?));
        }
        e.push((3, encode_to_value(&self.required)?));
        e.push((4, encode_to_value(&self.child)?));
        e.push((5, encode_to_value(&self.layout)?));
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "FormField")?;
        ensure_no_duplicate_keys("FormField", &c.fields.0)?;
        let mut label = None;
        let mut hint = None;
        let mut error = None;
        let mut required = None;
        let mut child = None;
        let mut layout = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => label = Some(decode_from_value(v)?),
                1 => hint = Some(decode_from_value(v)?),
                2 => error = Some(decode_from_value(v)?),
                3 => required = Some(decode_from_value(v)?),
                4 => child = Some(decode_from_value(v)?),
                5 => layout = Some(decode_from_value(v)?),
                other => return Err(unknown_field("FormField", *other)),
            }
        }
        Ok(FormField {
            label: label.ok_or_else(|| missing_field("FormField", "label"))?,
            hint,
            error,
            required: required.ok_or_else(|| missing_field("FormField", "required"))?,
            child: child.ok_or_else(|| missing_field("FormField", "child"))?,
            layout: layout.ok_or_else(|| missing_field("FormField", "layout"))?,
        })
    }
}

// -----------------------------------------------------------------------------
// 0x031B - FormGroup
// -----------------------------------------------------------------------------

/// Group of FormFields with optional collapsible header (catalog §5 0x031B).
#[derive(Debug, Clone, PartialEq)]
pub struct FormGroup {
    pub title: Option<BindRef>,
    pub description: Option<BindRef>,
    pub collapsible: bool,
    pub expanded: Option<BindRef>,
    pub children: Vec<Component>,
    pub spacing: Spacing,
}

impl FormGroup {
    pub const TAG: u16 = 0x031B;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(6);
        if let Some(v) = &self.title {
            e.push((0, encode_to_value(v)?));
        }
        if let Some(v) = &self.description {
            e.push((1, encode_to_value(v)?));
        }
        e.push((2, encode_to_value(&self.collapsible)?));
        if let Some(v) = &self.expanded {
            e.push((3, encode_to_value(v)?));
        }
        e.push((4, encode_to_value(&self.children)?));
        e.push((5, encode_to_value(&self.spacing)?));
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "FormGroup")?;
        ensure_no_duplicate_keys("FormGroup", &c.fields.0)?;
        let mut title = None;
        let mut description = None;
        let mut collapsible = None;
        let mut expanded = None;
        let mut children = None;
        let mut spacing = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => title = Some(decode_from_value(v)?),
                1 => description = Some(decode_from_value(v)?),
                2 => collapsible = Some(decode_from_value(v)?),
                3 => expanded = Some(decode_from_value(v)?),
                4 => children = Some(decode_from_value(v)?),
                5 => spacing = Some(decode_from_value(v)?),
                other => return Err(unknown_field("FormGroup", *other)),
            }
        }
        Ok(FormGroup {
            title,
            description,
            collapsible: collapsible.ok_or_else(|| missing_field("FormGroup", "collapsible"))?,
            expanded,
            children: children.ok_or_else(|| missing_field("FormGroup", "children"))?,
            spacing: spacing.ok_or_else(|| missing_field("FormGroup", "spacing"))?,
        })
    }
}

// -----------------------------------------------------------------------------
// 0x031C - FormSection
// -----------------------------------------------------------------------------

/// Form section with divider and heavier heading (catalog §5 0x031C).
#[derive(Debug, Clone, PartialEq)]
pub struct FormSection {
    pub title: BindRef,
    pub description: Option<BindRef>,
    pub children: Vec<Component>,
    pub spacing: Spacing,
    pub divider_top: bool,
}

impl FormSection {
    pub const TAG: u16 = 0x031C;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(5);
        e.push((0, encode_to_value(&self.title)?));
        if let Some(v) = &self.description {
            e.push((1, encode_to_value(v)?));
        }
        e.push((2, encode_to_value(&self.children)?));
        e.push((3, encode_to_value(&self.spacing)?));
        e.push((4, encode_to_value(&self.divider_top)?));
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "FormSection")?;
        ensure_no_duplicate_keys("FormSection", &c.fields.0)?;
        let mut title = None;
        let mut description = None;
        let mut children = None;
        let mut spacing = None;
        let mut divider_top = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => title = Some(decode_from_value(v)?),
                1 => description = Some(decode_from_value(v)?),
                2 => children = Some(decode_from_value(v)?),
                3 => spacing = Some(decode_from_value(v)?),
                4 => divider_top = Some(decode_from_value(v)?),
                other => return Err(unknown_field("FormSection", *other)),
            }
        }
        Ok(FormSection {
            title: title.ok_or_else(|| missing_field("FormSection", "title"))?,
            description,
            children: children.ok_or_else(|| missing_field("FormSection", "children"))?,
            // §5 0x031C default: spacing = Lg.
            spacing: spacing.unwrap_or(Spacing::Lg),
            // §5 0x031C default: divider_top = true.
            divider_top: divider_top.unwrap_or(true),
        })
    }
}

// -----------------------------------------------------------------------------
// 0x031D - Form
// -----------------------------------------------------------------------------

/// Explicit form container with submit scope (catalog §5 0x031D).
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub children: Vec<Component>,
    pub scope_id: String,
    pub validators: Vec<FormValidator>,
    pub prevent_default_submit: bool,
    pub layout: FormLayout,
    pub disabled: Option<BindRef>,
}

impl Form {
    pub const TAG: u16 = 0x031D;

    pub fn into_component(self, id: impl Into<String>) -> Result<Component, IntoComponentError> {
        let mut e: Vec<(u8, Value)> = Vec::with_capacity(6);
        e.push((0, encode_to_value(&self.children)?));
        e.push((1, encode_to_value(&self.scope_id)?));
        e.push((2, encode_to_value(&self.validators)?));
        e.push((3, encode_to_value(&self.prevent_default_submit)?));
        e.push((4, encode_to_value(&self.layout)?));
        if let Some(v) = &self.disabled {
            e.push((5, encode_to_value(v)?));
        }
        Ok(component(Self::TAG, id, e))
    }

    pub fn try_from_component(c: &Component) -> Result<Self, minicbor::decode::Error> {
        ensure_tag(c.tag, Self::TAG, "Form")?;
        ensure_no_duplicate_keys("Form", &c.fields.0)?;
        let mut children = None;
        let mut scope_id = None;
        let mut validators = None;
        let mut prevent_default_submit = None;
        let mut layout = None;
        let mut disabled = None;
        for (k, v) in &c.fields.0 {
            match k {
                0 => children = Some(decode_from_value(v)?),
                1 => scope_id = Some(decode_from_value(v)?),
                2 => validators = Some(decode_from_value(v)?),
                3 => prevent_default_submit = Some(decode_from_value(v)?),
                4 => layout = Some(decode_from_value(v)?),
                5 => disabled = Some(decode_from_value(v)?),
                other => return Err(unknown_field("Form", *other)),
            }
        }
        Ok(Form {
            children: children.ok_or_else(|| missing_field("Form", "children"))?,
            scope_id: scope_id.ok_or_else(|| missing_field("Form", "scope_id"))?,
            validators: validators.ok_or_else(|| missing_field("Form", "validators"))?,
            prevent_default_submit: prevent_default_submit
                .ok_or_else(|| missing_field("Form", "prevent_default_submit"))?,
            layout: layout.ok_or_else(|| missing_field("Form", "layout"))?,
            disabled,
        })
    }
}
