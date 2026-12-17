// =============================================================================
// File: protocol/ui/event.rs - Event + Topic (§6.7)
// Purpose: pub/sub event message. Topic is a compiled structured pattern
// (literal segments + named id segments); admin UI approves the manifest
// patterns ahead of time - runtime can't escalate via glob strings.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::value::Value;
use crate::protocol::wire_union::{prealloc, UnionReader, UnionWriter};

/// One segment of a compiled Topic.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TopicSegment {
    Literal { value: String },
    Id { value: String },
}

wire_union_meta! {
    TopicSegment => topic_segment {
        Literal = 0 => "literal" {
            value = 1: "tstr",
        },
        Id = 1 => "id" {
            value = 1: "tstr",
        },
    }
}

impl<C> Encode<C> for TopicSegment {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use topic_segment as k;
        match self {
            Self::Literal { value } => {
                let mut w = UnionWriter::new(e, k::Literal, 1)?;
                w.field(k::Literal::value, value, ctx)?;
                w.end()
            }
            Self::Id { value } => {
                let mut w = UnionWriter::new(e, k::Id, 1)?;
                w.field(k::Id::value, value, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for TopicSegment {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use topic_segment as k;
        let (mut r, disc) = UnionReader::begin(d, "TopicSegment")?;
        let v = match disc {
            k::Literal => Self::Literal {
                value: r.req(k::Literal::value, "value", ctx)?,
            },
            k::Id => Self::Id {
                value: r.req(k::Id::value, "value", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Compiled topic pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Topic {
    pub segments: Vec<TopicSegment>,
}

impl Topic {
    pub fn new(segments: Vec<TopicSegment>) -> Self {
        Self { segments }
    }
}

impl<C> Encode<C> for Topic {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.array(self.segments.len() as u64)?;
        for seg in &self.segments {
            seg.encode(e, ctx)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for Topic {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let n = d
            .array()?
            .ok_or_else(|| minicbor::decode::Error::message("indefinite-length array forbidden"))?;
        let mut segments = Vec::with_capacity(prealloc(n));
        for _ in 0..n {
            segments.push(TopicSegment::decode(d, ctx)?);
        }
        Ok(Topic { segments })
    }
}

/// `Event` (0x0150). Bidirectional.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Event {
    #[n(0)]
    pub source_addon_id: String,
    #[n(1)]
    pub topic: Topic,
    #[n(2)]
    pub payload: Value,
    /// Event source time; may diverge from `Envelope.ts_ms`.
    #[n(3)]
    pub ts_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn topic_segment_variants_roundtrip() {
        rt(TopicSegment::Literal {
            value: "tentavision".into(),
        });
        rt(TopicSegment::Id {
            value: "camera-1".into(),
        });
    }

    #[test]
    fn topic_roundtrip() {
        rt(Topic::new(vec![
            TopicSegment::Literal {
                value: "tentavision".into(),
            },
            TopicSegment::Literal {
                value: "alert".into(),
            },
            TopicSegment::Id {
                value: "warn".into(),
            },
        ]));
    }

    #[test]
    fn event_roundtrip() {
        rt(Event {
            source_addon_id: "tentavision".into(),
            topic: Topic::new(vec![TopicSegment::Literal {
                value: "ping".into(),
            }]),
            payload: Value::U64(1),
            ts_ms: 1_700_000_000_000,
        });
    }
}
