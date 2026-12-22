// =============================================================================
// File: protocol/ui/validation.rs - ValidationRule + StateCondition + FailurePolicy
// Purpose: leaf primitives used by Handler/LocalAction (no recursive nesting
// inside these types). FailurePolicy::Custom does carry a LocalAction reference
// - defined in handler.rs and avoided here to keep the import graph acyclic.
// Schemas: catalog §1.5 (ValidationRule), protocol §10.3 (StateCondition + FailurePolicy).
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::control::CborMap;
use crate::protocol::value::Value;

use super::bind::StatePath;
use crate::protocol::wire_union::{count, UnionReader, UnionWriter};

/// Most rules one `Validate` action checks.
pub const VALIDATION_MAX_RULES: usize = 16;
/// Most schemes a `Url` rule allows.
pub const URL_MAX_SCHEMES: usize = 8;

/// Field-level validation rule (catalog §1.5 `ValidationRule`).
#[derive(Debug, Clone, PartialEq)]
pub enum ValidationRule {
    Required,
    MinLength {
        value: u16,
    },
    MaxLength {
        value: u16,
    },
    Min {
        value: f64,
    },
    Max {
        value: f64,
    },
    Pattern {
        regex: String,
    },
    Email,
    Url {
        schemes: Vec<String>,
    },
    Iban,
    Phone {
        region: Option<String>,
    },
    Uuid,
    DateRange {
        min: Option<String>,
        max: Option<String>,
    },
    Custom {
        id: String,
        params: Option<CborMap>,
    },
}

wire_union_meta! {
    ValidationRule => validation_rule {
        Required = 0 => "required",
        MinLength = 1 => "min_length" { value = 1: "u16" },
        MaxLength = 2 => "max_length" { value = 1: "u16" },
        Min = 3 => "min" { value = 1: "f64" },
        Max = 4 => "max" { value = 1: "f64" },
        Pattern = 5 => "pattern" { regex = 1: "tstr" },
        Email = 6 => "email",
        Url = 7 => "url" { schemes = 1: "Array<tstr>" },
        Iban = 8 => "iban",
        Phone = 9 => "phone" { region = 1: "Option<tstr>" },
        Uuid = 10 => "uuid",
        DateRange = 11 => "date_range" { min = 1: "Option<tstr>", max = 2: "Option<tstr>" },
        Custom = 12 => "custom" { id = 1: "tstr", params = 2: "Option<CborMap>" },
    }
}

impl<C> Encode<C> for ValidationRule {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use validation_rule as k;
        match self {
            Self::Required => UnionWriter::new(e, k::Required, 0)?.end(),
            Self::MinLength { value } => {
                let mut w = UnionWriter::new(e, k::MinLength, 1)?;
                w.field(k::MinLength::value, value, ctx)?;
                w.end()
            }
            Self::MaxLength { value } => {
                let mut w = UnionWriter::new(e, k::MaxLength, 1)?;
                w.field(k::MaxLength::value, value, ctx)?;
                w.end()
            }
            Self::Min { value } => {
                let mut w = UnionWriter::new(e, k::Min, 1)?;
                w.field(k::Min::value, value, ctx)?;
                w.end()
            }
            Self::Max { value } => {
                let mut w = UnionWriter::new(e, k::Max, 1)?;
                w.field(k::Max::value, value, ctx)?;
                w.end()
            }
            Self::Pattern { regex } => {
                let mut w = UnionWriter::new(e, k::Pattern, 1)?;
                w.field(k::Pattern::regex, regex, ctx)?;
                w.end()
            }
            Self::Email => UnionWriter::new(e, k::Email, 0)?.end(),
            Self::Url { schemes } => {
                let mut w = UnionWriter::new(e, k::Url, 1)?;
                w.field(k::Url::schemes, schemes, ctx)?;
                w.end()
            }
            Self::Iban => UnionWriter::new(e, k::Iban, 0)?.end(),
            Self::Phone { region } => {
                let mut w = UnionWriter::new(e, k::Phone, count(0, &[region.is_some()]))?;
                w.opt(k::Phone::region, region, ctx)?;
                w.end()
            }
            Self::Uuid => UnionWriter::new(e, k::Uuid, 0)?.end(),
            Self::DateRange { min, max } => {
                let n = count(0, &[min.is_some(), max.is_some()]);
                let mut w = UnionWriter::new(e, k::DateRange, n)?;
                w.opt(k::DateRange::min, min, ctx)?
                    .opt(k::DateRange::max, max, ctx)?;
                w.end()
            }
            Self::Custom { id, params } => {
                let mut w = UnionWriter::new(e, k::Custom, count(1, &[params.is_some()]))?;
                w.field(k::Custom::id, id, ctx)?
                    .opt(k::Custom::params, params, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for ValidationRule {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use validation_rule as k;
        let (mut r, disc) = UnionReader::begin(d, "ValidationRule")?;
        let v = match disc {
            k::Required => Self::Required,
            k::MinLength => Self::MinLength {
                value: r.req(k::MinLength::value, "value", ctx)?,
            },
            k::MaxLength => Self::MaxLength {
                value: r.req(k::MaxLength::value, "value", ctx)?,
            },
            k::Min => Self::Min {
                value: r.req(k::Min::value, "value", ctx)?,
            },
            k::Max => Self::Max {
                value: r.req(k::Max::value, "value", ctx)?,
            },
            k::Pattern => Self::Pattern {
                regex: r.req(k::Pattern::regex, "regex", ctx)?,
            },
            k::Email => Self::Email,
            k::Url => Self::Url {
                schemes: r.req_list(k::Url::schemes, URL_MAX_SCHEMES, "schemes", ctx)?,
            },
            k::Iban => Self::Iban,
            k::Phone => Self::Phone {
                region: r.opt(k::Phone::region, ctx)?,
            },
            k::Uuid => Self::Uuid,
            k::DateRange => Self::DateRange {
                min: r.opt(k::DateRange::min, ctx)?,
                max: r.opt(k::DateRange::max, ctx)?,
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

/// Simple boolean condition over state. Non-recursive (no And/Or/Not - kept
/// flat so the renderer evaluation is O(1) per condition).
#[derive(Debug, Clone, PartialEq)]
pub enum StateCondition {
    IsTruthy {
        path: StatePath,
    },
    IsFalsy {
        path: StatePath,
    },
    Equals {
        path: StatePath,
        value: Value,
    },
    NotEquals {
        path: StatePath,
        value: Value,
    },
    /// The values at `path` and `other` are equal.
    EqualsPath {
        path: StatePath,
        other: StatePath,
    },
    /// The values at `path` and `other` differ.
    NotEqualsPath {
        path: StatePath,
        other: StatePath,
    },
}

wire_union_meta! {
    StateCondition => state_condition {
        IsTruthy = 0 => "is_truthy" { path = 1: "StatePath" },
        IsFalsy = 1 => "is_falsy" { path = 1: "StatePath" },
        Equals = 2 => "equals" { path = 1: "StatePath", value = 2: "Value" },
        NotEquals = 3 => "not_equals" { path = 1: "StatePath", value = 2: "Value" },
        EqualsPath = 4 => "equals_path" { path = 1: "StatePath", other = 2: "StatePath" },
        NotEqualsPath = 5 => "not_equals_path" { path = 1: "StatePath", other = 2: "StatePath" },
    }
}

impl<C> Encode<C> for StateCondition {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use state_condition as k;
        match self {
            Self::IsTruthy { path } => {
                let mut w = UnionWriter::new(e, k::IsTruthy, 1)?;
                w.field(k::IsTruthy::path, path, ctx)?;
                w.end()
            }
            Self::IsFalsy { path } => {
                let mut w = UnionWriter::new(e, k::IsFalsy, 1)?;
                w.field(k::IsFalsy::path, path, ctx)?;
                w.end()
            }
            Self::Equals { path, value } => {
                let mut w = UnionWriter::new(e, k::Equals, 2)?;
                w.field(k::Equals::path, path, ctx)?
                    .field(k::Equals::value, value, ctx)?;
                w.end()
            }
            Self::NotEquals { path, value } => {
                let mut w = UnionWriter::new(e, k::NotEquals, 2)?;
                w.field(k::NotEquals::path, path, ctx)?
                    .field(k::NotEquals::value, value, ctx)?;
                w.end()
            }
            Self::EqualsPath { path, other } => {
                let mut w = UnionWriter::new(e, k::EqualsPath, 2)?;
                w.field(k::EqualsPath::path, path, ctx)?
                    .field(k::EqualsPath::other, other, ctx)?;
                w.end()
            }
            Self::NotEqualsPath { path, other } => {
                let mut w = UnionWriter::new(e, k::NotEqualsPath, 2)?;
                w.field(k::NotEqualsPath::path, path, ctx)?.field(
                    k::NotEqualsPath::other,
                    other,
                    ctx,
                )?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for StateCondition {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use state_condition as k;
        let (mut r, disc) = UnionReader::begin(d, "StateCondition")?;
        let v = match disc {
            k::IsTruthy => Self::IsTruthy {
                path: r.req(k::IsTruthy::path, "path", ctx)?,
            },
            k::IsFalsy => Self::IsFalsy {
                path: r.req(k::IsFalsy::path, "path", ctx)?,
            },
            k::Equals => Self::Equals {
                path: r.req(k::Equals::path, "path", ctx)?,
                value: r.value(k::Equals::value, "value")?,
            },
            k::NotEquals => Self::NotEquals {
                path: r.req(k::NotEquals::path, "path", ctx)?,
                value: r.value(k::NotEquals::value, "value")?,
            },
            k::EqualsPath => Self::EqualsPath {
                path: r.req(k::EqualsPath::path, "path", ctx)?,
                other: r.req(k::EqualsPath::other, "other", ctx)?,
            },
            k::NotEqualsPath => Self::NotEqualsPath {
                path: r.req(k::NotEqualsPath::path, "path", ctx)?,
                other: r.req(k::NotEqualsPath::other, "other", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ui::bind::{PathSegment, StatePath};

    fn rt<T>(v: T)
    where
        T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()> + PartialEq + core::fmt::Debug,
    {
        let mut b1 = Vec::new();
        minicbor::encode(&v, &mut b1).unwrap();
        let d: T = minicbor::decode(&b1).unwrap();
        assert_eq!(d, v);
        let mut b2 = Vec::new();
        minicbor::encode(&d, &mut b2).unwrap();
        assert_eq!(b1, b2);
    }

    fn p(seg: &str) -> StatePath {
        StatePath::new(vec![PathSegment::Key(seg.into())])
    }

    #[test]
    fn validation_rule_variants_roundtrip() {
        rt(ValidationRule::Required);
        rt(ValidationRule::MinLength { value: 3 });
        rt(ValidationRule::MaxLength { value: 255 });
        rt(ValidationRule::Min { value: 0.0 });
        rt(ValidationRule::Max { value: 100.5 });
        rt(ValidationRule::Pattern {
            regex: "^[A-Z]+$".into(),
        });
        rt(ValidationRule::Email);
        rt(ValidationRule::Url {
            schemes: vec!["https".into()],
        });
        rt(ValidationRule::Iban);
        rt(ValidationRule::Phone {
            region: Some("PL".into()),
        });
        rt(ValidationRule::Phone { region: None });
        rt(ValidationRule::Uuid);
        rt(ValidationRule::DateRange {
            min: Some("2026-01-01".into()),
            max: Some("2026-12-31".into()),
        });
        rt(ValidationRule::DateRange {
            min: None,
            max: None,
        });
        rt(ValidationRule::Custom {
            id: "ssn".into(),
            params: Some(CborMap(vec![("country".into(), Value::Text("PL".into()))])),
        });
    }

    #[test]
    fn state_condition_roundtrip() {
        rt(StateCondition::IsTruthy { path: p("open") });
        rt(StateCondition::IsFalsy { path: p("hidden") });
        rt(StateCondition::Equals {
            path: p("status"),
            value: Value::Text("ready".into()),
        });
        rt(StateCondition::NotEquals {
            path: p("count"),
            value: Value::U64(0),
        });
        rt(StateCondition::NotEqualsPath {
            path: p("new_id"),
            other: p("spent"),
        });
    }
}
