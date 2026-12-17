// =============================================================================
// File: protocol/ui/value_format.rs - localised display format (catalog §1.3)
// Purpose: ValueFormat discriminated union + its style sub-enums. Renderer
// uses these to format BindRef values before rendering text.
// =============================================================================

use crate::protocol::wire_union::{UnionReader, UnionWriter};
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

wire_enum! {
    /// Base for byte formatting: SI (1000) or binary (1024).
    pub enum BytesBase {
        Si = 0 => "1000",
        Binary = 1 => "1024",
    }
}

wire_enum! {
    /// Duration formatting style.
    pub enum DurationStyle {
        Short = 0 => "short",
        Long = 1 => "long",
        Stopwatch = 2 => "stopwatch",
    }
}

wire_enum! {
    /// Date formatting style.
    pub enum DateStyle {
        Short = 0 => "short",
        Medium = 1 => "medium",
        Long = 2 => "long",
        Full = 3 => "full",
    }
}

wire_enum! {
    /// Time formatting style.
    pub enum TimeStyle {
        Short = 0 => "short",
        Medium = 1 => "medium",
        Long = 2 => "long",
    }
}

wire_enum! {
    /// Combined date+time formatting style; `compact` is the time for
    /// today and the date for any other day (a list row).
    pub enum DateTimeStyle {
        Short = 0 => "short",
        Medium = 1 => "medium",
        Long = 2 => "long",
        Full = 3 => "full",
        Compact = 4 => "compact",
    }
}

/// Locale-aware display format applied by the renderer to bound values.
#[derive(Debug, Clone, PartialEq)]
pub enum ValueFormat {
    Number { decimals: u8, thousands_sep: bool },
    Currency { code: String },
    Percent { decimals: u8 },
    Bytes { base: BytesBase },
    Duration { style: DurationStyle },
    Date { style: DateStyle },
    Time { style: TimeStyle },
    DateTime { style: DateTimeStyle },
    Relative,
    Plain,
}

wire_union_meta! {
    ValueFormat => value_format {
        Number = 0 => "number" { decimals = 1: "u8", thousands_sep = 2: "bool" },
        Currency = 1 => "currency" { code = 1: "tstr" },
        Percent = 2 => "percent" { decimals = 1: "u8" },
        Bytes = 3 => "bytes" { base = 1: "Enum<BytesBase>" },
        Duration = 4 => "duration" { style = 1: "Enum<DurationStyle>" },
        Date = 5 => "date" { style = 1: "Enum<DateStyle>" },
        Time = 6 => "time" { style = 1: "Enum<TimeStyle>" },
        DateTime = 7 => "datetime" { style = 1: "Enum<DateTimeStyle>" },
        Relative = 8 => "relative",
        Plain = 9 => "plain",
    }
}

impl<C> Encode<C> for ValueFormat {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use value_format as k;
        match self {
            Self::Number {
                decimals,
                thousands_sep,
            } => {
                let mut w = UnionWriter::new(e, k::Number, 2)?;
                w.field(k::Number::decimals, decimals, ctx)?.field(
                    k::Number::thousands_sep,
                    thousands_sep,
                    ctx,
                )?;
                w.end()
            }
            Self::Currency { code } => {
                let mut w = UnionWriter::new(e, k::Currency, 1)?;
                w.field(k::Currency::code, code, ctx)?;
                w.end()
            }
            Self::Percent { decimals } => {
                let mut w = UnionWriter::new(e, k::Percent, 1)?;
                w.field(k::Percent::decimals, decimals, ctx)?;
                w.end()
            }
            Self::Bytes { base } => {
                let mut w = UnionWriter::new(e, k::Bytes, 1)?;
                w.field(k::Bytes::base, base, ctx)?;
                w.end()
            }
            Self::Duration { style } => {
                let mut w = UnionWriter::new(e, k::Duration, 1)?;
                w.field(k::Duration::style, style, ctx)?;
                w.end()
            }
            Self::Date { style } => {
                let mut w = UnionWriter::new(e, k::Date, 1)?;
                w.field(k::Date::style, style, ctx)?;
                w.end()
            }
            Self::Time { style } => {
                let mut w = UnionWriter::new(e, k::Time, 1)?;
                w.field(k::Time::style, style, ctx)?;
                w.end()
            }
            Self::DateTime { style } => {
                let mut w = UnionWriter::new(e, k::DateTime, 1)?;
                w.field(k::DateTime::style, style, ctx)?;
                w.end()
            }
            Self::Relative => UnionWriter::new(e, k::Relative, 0)?.end(),
            Self::Plain => UnionWriter::new(e, k::Plain, 0)?.end(),
        }
    }
}

impl<'b, C> Decode<'b, C> for ValueFormat {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use value_format as k;
        let (mut r, disc) = UnionReader::begin(d, "ValueFormat")?;
        let v = match disc {
            k::Number => Self::Number {
                decimals: r.req(k::Number::decimals, "decimals", ctx)?,
                thousands_sep: r.req(k::Number::thousands_sep, "thousands_sep", ctx)?,
            },
            k::Currency => Self::Currency {
                code: r.req(k::Currency::code, "code", ctx)?,
            },
            k::Percent => Self::Percent {
                decimals: r.req(k::Percent::decimals, "decimals", ctx)?,
            },
            k::Bytes => Self::Bytes {
                base: r.req(k::Bytes::base, "base", ctx)?,
            },
            k::Duration => Self::Duration {
                style: r.req(k::Duration::style, "style", ctx)?,
            },
            k::Date => Self::Date {
                style: r.req(k::Date::style, "style", ctx)?,
            },
            k::Time => Self::Time {
                style: r.req(k::Time::style, "style", ctx)?,
            },
            k::DateTime => Self::DateTime {
                style: r.req(k::DateTime::style, "style", ctx)?,
            },
            k::Relative => Self::Relative,
            k::Plain => Self::Plain,
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(v: ValueFormat) {
        let mut buf1 = Vec::new();
        minicbor::encode(&v, &mut buf1).unwrap();
        let decoded: ValueFormat = minicbor::decode(&buf1).unwrap();
        assert_eq!(decoded, v);
        let mut buf2 = Vec::new();
        minicbor::encode(&decoded, &mut buf2).unwrap();
        assert_eq!(buf1, buf2);
    }

    #[test]
    fn roundtrip_all_variants() {
        roundtrip(ValueFormat::Number {
            decimals: 2,
            thousands_sep: true,
        });
        roundtrip(ValueFormat::Currency { code: "PLN".into() });
        roundtrip(ValueFormat::Percent { decimals: 1 });
        roundtrip(ValueFormat::Bytes {
            base: BytesBase::Binary,
        });
        roundtrip(ValueFormat::Duration {
            style: DurationStyle::Stopwatch,
        });
        roundtrip(ValueFormat::Date {
            style: DateStyle::Long,
        });
        roundtrip(ValueFormat::Time {
            style: TimeStyle::Medium,
        });
        roundtrip(ValueFormat::DateTime {
            style: DateTimeStyle::Full,
        });
        roundtrip(ValueFormat::Relative);
        roundtrip(ValueFormat::Plain);
    }
}
