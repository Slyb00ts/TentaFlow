// =============================================================================
// File: protocol/services.rs - service-catalog host-function ABI payloads
// Purpose: single source of truth for the CBOR request/response structs of
// `service_list_v1`, `node_resources_get_v1` and the `service_request`
// input union. Shared verbatim by the core
// host (decode input / encode output) and the addon SDK (encode input / decode
// output) so the wire format cannot drift. Maps use integer keys via
// `#[cbor(map)]` + `#[n(N)]`. Filter fields and the optional GPU block are
// `Option` on the wire so a minimal payload can omit them.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::value::Value;
use crate::protocol::wire_union::{UnionReader, UnionWriter};

wire_enum! {
    /// Category of a deployed service (the `services.category` column, the
    /// engine manifest's `category`).
    pub enum ServiceKind {
        Llm = 0 => "llm",
        Stt = 1 => "stt",
        Tts = 2 => "tts",
        Embeddings = 3 => "embeddings",
        Reranker = 4 => "reranker",
        Vision = 5 => "vision",
        ImageGen = 6 => "image-gen",
        VideoGen = 7 => "video-gen",
        MusicGen = 8 => "music-gen",
        Model3dGen = 9 => "model-3d-gen",
        Agents = 10 => "agents",
        Tools = 11 => "tools",
        Training = 12 => "training",
    }
}

wire_enum! {
    /// Runtime status of a deployed service (the `services.status` column).
    pub enum ServiceStatus {
        Deploying = 0 => "deploying",
        Starting = 1 => "starting",
        Running = 2 => "running",
        Degraded = 3 => "degraded",
        Failed = 4 => "failed",
        Stopped = 5 => "stopped",
        Interrupted = 6 => "interrupted",
    }
}

// -----------------------------------------------------------------------------
// service_list_v1
// -----------------------------------------------------------------------------

/// Input for `service_list_v1`. Every filter is optional; an all-`None`
/// payload (or an empty input buffer) returns the unfiltered list.
#[derive(Debug, Clone, PartialEq, Default, Encode, Decode)]
#[cbor(map)]
pub struct ServiceListInput {
    #[n(0)]
    pub kind: Option<ServiceKind>,
    #[n(1)]
    pub status: Option<ServiceStatus>,
    #[n(2)]
    pub node_id: Option<String>,
}

/// One service row returned by `service_list_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ServiceInfoOut {
    #[n(0)]
    pub service_id: String,
    #[n(1)]
    pub service_local_id: i64,
    #[n(2)]
    pub display_name: String,
    #[n(3)]
    pub kind: ServiceKind,
    #[n(4)]
    pub status: ServiceStatus,
    #[n(5)]
    pub node_id: String,
    #[n(6)]
    pub endpoint: Option<String>,
    #[n(7)]
    pub capabilities: Vec<String>,
}

/// Output of `service_list_v1`.
#[derive(Debug, Clone, PartialEq, Default, Encode, Decode)]
#[cbor(map)]
pub struct ServiceListOutput {
    #[n(0)]
    pub services: Vec<ServiceInfoOut>,
}

// -----------------------------------------------------------------------------
// node_resources_get_v1
// -----------------------------------------------------------------------------

/// Input for `node_resources_get_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct NodeResourcesInput {
    #[n(0)]
    pub node_id: String,
}

/// First-GPU snapshot in `node_resources_get_v1`. `gpu_count` on the parent
/// carries the total so a multi-GPU host is not silently misreported.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GpuOut {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub vram_total_mb: u64,
    #[n(2)]
    pub vram_used_mb: u64,
    #[n(3)]
    pub utilization_pct: f64,
}

/// Output of `node_resources_get_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct NodeResourcesOut {
    #[n(0)]
    pub node_id: String,
    #[n(1)]
    pub cpu_cores: u32,
    #[n(2)]
    pub cpu_load_pct: f64,
    #[n(3)]
    pub ram_total_mb: u64,
    #[n(4)]
    pub ram_used_mb: u64,
    #[n(5)]
    pub gpu: Option<GpuOut>,
    #[n(6)]
    pub gpu_count: u32,
}

/// Input of `service_request`: what the addon sends a service or alias. A
/// `Prompt` reaches the backend as the user message, as is; a `Body` is a
/// structured request (`{"input": [...]}` for embeddings, a `frame_ref`
/// object for a vision service) that Core hands on in its JSON form, so it
/// must have one (text map keys, no byte strings).
#[derive(Debug, Clone, PartialEq)]
pub enum ServiceRequestInput {
    Prompt { text: String },
    Body { body: Value },
}

wire_union_meta! {
    ServiceRequestInput => service_request_input {
        Prompt = 0 => "prompt" {
            text = 1: "tstr",
        },
        Body = 1 => "body" {
            body = 1: "Value",
        },
    }
}

impl<C> Encode<C> for ServiceRequestInput {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use service_request_input as k;
        match self {
            Self::Prompt { text } => {
                let mut w = UnionWriter::new(e, k::Prompt, 1)?;
                w.field(k::Prompt::text, text, ctx)?;
                w.end()
            }
            Self::Body { body } => {
                let mut w = UnionWriter::new(e, k::Body, 1)?;
                w.field(k::Body::body, body, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for ServiceRequestInput {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use service_request_input as k;
        let (mut r, disc) = UnionReader::begin(d, "ServiceRequestInput")?;
        let v = match disc {
            k::Prompt => Self::Prompt {
                text: r.req(k::Prompt::text, "text", ctx)?,
            },
            k::Body => Self::Body {
                body: r.value(k::Body::body, "body")?,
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

    /// A `Value` body may be null: Rust and C# both encode `Body { body:
    /// Null }` as key 1 = null, and the decoder must take it back instead of
    /// refusing the explicit null an optional field would.
    #[test]
    fn body_input_round_trips_a_null_value() {
        let input = ServiceRequestInput::Body { body: Value::Null };
        let bytes = minicbor::to_vec(&input).unwrap();
        assert_eq!(bytes, [0xa2, 0x00, 0x01, 0x01, 0xf6]);
        let back: ServiceRequestInput = minicbor::decode(&bytes).unwrap();
        assert_eq!(back, input);
        assert!(minicbor::decode::<ServiceRequestInput>(&[0xa1, 0x00, 0x01]).is_err());
    }
}
