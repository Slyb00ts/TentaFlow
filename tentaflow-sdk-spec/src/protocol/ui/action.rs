// =============================================================================
// File: protocol/ui/action.rs - Action + ActionAck (§6.5)
// Purpose: typed user-action submission and ack reply. Action carries an
// idempotency client_action_id; ActionAck carries a status discriminated union
// covering ok / rejected / permission_denied / rate_limited / validation_failed
// / error / redirected outcomes.
// =============================================================================

use minicbor::bytes::ByteVec;
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::control::CborMap;
use crate::protocol::ids::{ClientActionId, IdempotencyKey};
use crate::protocol::value::Value;
use crate::protocol::wire_union::{prealloc, UnionReader, UnionWriter};

/// `FormFieldValue` (§6.5). Tuple of value + locally-validated flag.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FormFieldValue {
    #[n(0)]
    pub value: Value,
    #[n(1)]
    pub validated_locally: bool,
}

/// `map<tstr, FormFieldValue>` ordered + canonical-sorted on encode.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FormFieldMap(pub Vec<(String, FormFieldValue)>);

impl<C> Encode<C> for FormFieldMap {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        // Canonical key order (§2.1): bytewise-lex on full CBOR encoding of tstr key.
        let mut indexed: Vec<(Vec<u8>, &(String, FormFieldValue))> =
            Vec::with_capacity(self.0.len());
        for entry in &self.0 {
            let mut key_bytes = Vec::with_capacity(entry.0.len() + 9);
            let mut key_enc = Encoder::new(&mut key_bytes);
            key_enc.str(&entry.0).expect("Vec writer is infallible");
            indexed.push((key_bytes, entry));
        }
        indexed.sort_by(|a, b| a.0.cmp(&b.0));
        e.map(self.0.len() as u64)?;
        for (_, (k, v)) in &indexed {
            e.str(k)?;
            v.encode(e, ctx)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for FormFieldMap {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        let len = d
            .map()?
            .ok_or_else(|| minicbor::decode::Error::message("indefinite-length map forbidden"))?;
        let mut entries = Vec::with_capacity(prealloc(len));
        for _ in 0..len {
            let k = d.str()?.to_string();
            let v = FormFieldValue::decode(d, ctx)?;
            entries.push((k, v));
        }
        Ok(FormFieldMap(entries))
    }
}

/// `Action` (0x0130). Frontend→Core→Addon.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Action {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub action_id: String,
    #[n(4)]
    pub params: CborMap,
    #[n(5)]
    pub form_values: Option<FormFieldMap>,
    #[n(6)]
    pub user_gesture: bool,
    #[n(7)]
    pub client_action_id: ClientActionId,
}

/// `FieldError` (§6.5). Per-field validation failure.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FieldError {
    #[n(0)]
    pub field_id: String,
    /// Raw u16 - addon-defined error codes may live outside the §16 whitelist.
    #[n(1)]
    pub error_code: u16,
    #[n(2)]
    pub message: String,
}

/// `ParamEntry` (§6.5 ActionStatus::redirected.params).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ParamEntry {
    #[n(0)]
    pub key: String,
    #[n(1)]
    pub value: Value,
}

/// Most field errors one `ValidationFailed` status carries.
pub const ACTION_MAX_FIELD_ERRORS: usize = 256;
/// Most params a `Redirected` status forwards.
pub const REDIRECT_MAX_PARAMS: usize = 64;

/// `ActionStatus` (§6.5). Discriminated outcome of an Action.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionStatus {
    Ok,
    Rejected {
        reason: String,
        error_code: u16,
    },
    PermissionDenied {
        required_permission: String,
    },
    RateLimited {
        retry_after_ms: u32,
    },
    ValidationFailed {
        field_errors: Vec<FieldError>,
    },
    Error {
        error_code: u16,
        message: String,
    },
    Redirected {
        to_action_id: String,
        params: Vec<ParamEntry>,
    },
}

wire_union_meta! {
    ActionStatus => action_status {
        Ok = 0 => "ok",
        Rejected = 1 => "rejected" {
            reason = 1: "tstr",
            error_code = 2: "u16",
        },
        PermissionDenied = 2 => "permission_denied" {
            required_permission = 1: "tstr",
        },
        RateLimited = 3 => "rate_limited" {
            retry_after_ms = 1: "u32",
        },
        ValidationFailed = 4 => "validation_failed" {
            field_errors = 1: "Array<Inline<FieldError>>",
        },
        Error = 5 => "error" {
            error_code = 1: "u16",
            message = 2: "tstr",
        },
        Redirected = 6 => "redirected" {
            to_action_id = 1: "tstr",
            params = 2: "Array<Inline<ParamEntry>>",
        },
    }
}

impl<C> Encode<C> for ActionStatus {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use action_status as k;
        match self {
            Self::Ok => UnionWriter::new(e, k::Ok, 0)?.end(),
            Self::Rejected { reason, error_code } => {
                let mut w = UnionWriter::new(e, k::Rejected, 2)?;
                w.field(k::Rejected::reason, reason, ctx)?;
                w.field(k::Rejected::error_code, error_code, ctx)?;
                w.end()
            }
            Self::PermissionDenied {
                required_permission,
            } => {
                let mut w = UnionWriter::new(e, k::PermissionDenied, 1)?;
                w.field(
                    k::PermissionDenied::required_permission,
                    required_permission,
                    ctx,
                )?;
                w.end()
            }
            Self::RateLimited { retry_after_ms } => {
                let mut w = UnionWriter::new(e, k::RateLimited, 1)?;
                w.field(k::RateLimited::retry_after_ms, retry_after_ms, ctx)?;
                w.end()
            }
            Self::ValidationFailed { field_errors } => {
                let mut w = UnionWriter::new(e, k::ValidationFailed, 1)?;
                w.field(k::ValidationFailed::field_errors, field_errors, ctx)?;
                w.end()
            }
            Self::Error {
                error_code,
                message,
            } => {
                let mut w = UnionWriter::new(e, k::Error, 2)?;
                w.field(k::Error::error_code, error_code, ctx)?;
                w.field(k::Error::message, message, ctx)?;
                w.end()
            }
            Self::Redirected {
                to_action_id,
                params,
            } => {
                let mut w = UnionWriter::new(e, k::Redirected, 2)?;
                w.field(k::Redirected::to_action_id, to_action_id, ctx)?;
                w.field(k::Redirected::params, params, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for ActionStatus {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use action_status as k;
        let (mut r, disc) = UnionReader::begin(d, "ActionStatus")?;
        let v = match disc {
            k::Ok => Self::Ok,
            k::Rejected => Self::Rejected {
                reason: r.req(k::Rejected::reason, "reason", ctx)?,
                error_code: r.req(k::Rejected::error_code, "error_code", ctx)?,
            },
            k::PermissionDenied => Self::PermissionDenied {
                required_permission: r.req(
                    k::PermissionDenied::required_permission,
                    "required_permission",
                    ctx,
                )?,
            },
            k::RateLimited => Self::RateLimited {
                retry_after_ms: r.req(k::RateLimited::retry_after_ms, "retry_after_ms", ctx)?,
            },
            k::ValidationFailed => Self::ValidationFailed {
                field_errors: r.req_list(
                    k::ValidationFailed::field_errors,
                    ACTION_MAX_FIELD_ERRORS,
                    "field_errors",
                    ctx,
                )?,
            },
            k::Error => Self::Error {
                error_code: r.req(k::Error::error_code, "error_code", ctx)?,
                message: r.req(k::Error::message, "message", ctx)?,
            },
            k::Redirected => Self::Redirected {
                to_action_id: r.req(k::Redirected::to_action_id, "to_action_id", ctx)?,
                params: r.req_list(k::Redirected::params, REDIRECT_MAX_PARAMS, "params", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// `ActionAck` (0x0131). Addon→Frontend.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ActionAck {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub action_id: String,
    #[n(4)]
    pub client_action_id: ClientActionId,
    #[n(5)]
    pub status: ActionStatus,
}

/// Largest argument bytes of one `ServerCall` (the `max_arg_bytes` ceiling
/// a server function may declare).
pub const SERVER_CALL_MAX_ARG_BYTES: usize = 512 * 1024;
/// Largest result bytes of one `ServerReply` (the `max_reply_bytes`
/// ceiling).
pub const SERVER_REPLY_MAX_RESULT_BYTES: usize = 64 * 1024;

/// The one rule of a server-call result, shared by `ServerReply` and the
/// client ABI's `ServerReplyBody`: a success carries the encoded
/// `Result<T, E>` (at most 64 KiB), any other outcome carries none.
pub(crate) fn check_reply_result(result: Option<&[u8]>, ok: bool) -> Result<(), &'static str> {
    match result {
        Some(b) if b.len() > SERVER_REPLY_MAX_RESULT_BYTES => Err("result exceeds 64 KiB"),
        Some(_) if !ok => Err("result travels only with a success"),
        None if ok => Err("a success carries its result"),
        _ => Ok(()),
    }
}

/// `ServerCall` (0x0132). Browser→Core: calls the addon's `#[server]`
/// function `name` with `args` (its CBOR-encoded argument). The intent is
/// the frame's `correlation_id`. `idempotency_key` is issued by the browser
/// host for `mutates` functions only; `user_gesture` is a client claim, never
/// an authorization input.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerCall {
    pub addon_id: String,
    pub panel_id: String,
    pub panel_epoch: u64,
    pub name: String,
    pub args: Vec<u8>,
    pub idempotency_key: Option<IdempotencyKey>,
    pub user_gesture: bool,
}

/// `CancelRead` (0x0134) names a single outstanding latest-lane read.
/// The original call still receives its terminal `ServerReply`.
#[derive(Debug, Clone, PartialEq, minicbor::Encode)]
#[cbor(map)]
pub struct CancelRead {
    #[n(0)]
    pub addon_id: String,
    #[n(1)]
    pub panel_id: String,
    #[n(2)]
    pub panel_epoch: u64,
    #[n(3)]
    pub intent: u64,
}

impl<'b, C> Decode<'b, C> for CancelRead {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "CancelRead")?;
        let read = Self {
            addon_id: r.req(0, "addon_id", ctx)?,
            panel_id: r.req(1, "panel_id", ctx)?,
            panel_epoch: r.req(2, "panel_epoch", ctx)?,
            intent: r.req(3, "intent", ctx)?,
        };
        r.end()?;
        Ok(read)
    }
}

/// `ServerReply` (0x0133). Core→Browser, host-only: ends the intent of one
/// `ServerCall`. `result` is the encoded `Result<T, E>` of the function:
/// present with `status = Ok` and only then.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerReply {
    pub addon_id: String,
    pub panel_id: String,
    pub panel_epoch: u64,
    pub name: String,
    pub status: ActionStatus,
    pub result: Option<Vec<u8>>,
}

impl<C> Encode<C> for ServerCall {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(6 + u64::from(self.idempotency_key.is_some()))?;
        e.u8(0)?.str(&self.addon_id)?;
        e.u8(1)?.str(&self.panel_id)?;
        e.u8(2)?.u64(self.panel_epoch)?;
        e.u8(3)?.str(&self.name)?;
        e.u8(4)?.bytes(&self.args)?;
        if let Some(key) = &self.idempotency_key {
            e.u8(5)?;
            key.encode(e, ctx)?;
        }
        e.u8(6)?.bool(self.user_gesture)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ServerCall {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ServerCall")?;
        let addon_id = r.req(0, "addon_id", ctx)?;
        let panel_id = r.req(1, "panel_id", ctx)?;
        let panel_epoch = r.req(2, "panel_epoch", ctx)?;
        let name = r.req(3, "name", ctx)?;
        let args: Vec<u8> = r.req::<_, ByteVec>(4, "args", ctx)?.into();
        if args.len() > SERVER_CALL_MAX_ARG_BYTES {
            return Err(r.invalid("args exceed 512 KiB"));
        }
        let idempotency_key = r.opt(5, ctx)?;
        let user_gesture = r.req(6, "user_gesture", ctx)?;
        r.end()?;
        Ok(Self {
            addon_id,
            panel_id,
            panel_epoch,
            name,
            args,
            idempotency_key,
            user_gesture,
        })
    }
}

impl<C> Encode<C> for ServerReply {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(5 + u64::from(self.result.is_some()))?;
        e.u8(0)?.str(&self.addon_id)?;
        e.u8(1)?.str(&self.panel_id)?;
        e.u8(2)?.u64(self.panel_epoch)?;
        e.u8(3)?.str(&self.name)?;
        e.u8(4)?;
        self.status.encode(e, ctx)?;
        if let Some(result) = &self.result {
            e.u8(5)?.bytes(result)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ServerReply {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ServerReply")?;
        let addon_id = r.req(0, "addon_id", ctx)?;
        let panel_id = r.req(1, "panel_id", ctx)?;
        let panel_epoch = r.req(2, "panel_epoch", ctx)?;
        let name = r.req(3, "name", ctx)?;
        let status: ActionStatus = r.req(4, "status", ctx)?;
        let result: Option<Vec<u8>> = r.opt::<_, ByteVec>(5, ctx)?.map(Into::into);
        check_reply_result(result.as_deref(), status == ActionStatus::Ok)
            .map_err(|e| r.invalid(e))?;
        r.end()?;
        Ok(Self {
            addon_id,
            panel_id,
            panel_epoch,
            name,
            status,
            result,
        })
    }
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

    fn cid() -> ClientActionId {
        crate::protocol::ids::ClientActionId::from_bytes([7; 16])
    }

    #[test]
    fn form_field_value_roundtrip() {
        rt(FormFieldValue {
            value: Value::Text("hello".into()),
            validated_locally: true,
        });
    }

    #[test]
    fn form_field_map_canonical_sort() {
        let m = FormFieldMap(vec![
            (
                "zzz".into(),
                FormFieldValue {
                    value: Value::Bool(true),
                    validated_locally: false,
                },
            ),
            (
                "a".into(),
                FormFieldValue {
                    value: Value::U64(1),
                    validated_locally: true,
                },
            ),
        ]);
        let mut buf = Vec::new();
        minicbor::encode(&m, &mut buf).unwrap();
        let d: FormFieldMap = minicbor::decode(&buf).unwrap();
        let keys: Vec<&str> = d.0.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["a", "zzz"]);
    }

    #[test]
    fn action_roundtrip() {
        rt(Action {
            addon_id: "a".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            action_id: "save".into(),
            params: CborMap::default(),
            form_values: None,
            user_gesture: true,
            client_action_id: cid(),
        });
    }

    #[test]
    fn action_status_all_variants_roundtrip() {
        rt(ActionStatus::Ok);
        rt(ActionStatus::Rejected {
            reason: "denied".into(),
            error_code: 0x1305,
        });
        rt(ActionStatus::PermissionDenied {
            required_permission: "cameras.read".into(),
        });
        rt(ActionStatus::RateLimited {
            retry_after_ms: 5000,
        });
        rt(ActionStatus::ValidationFailed {
            field_errors: vec![FieldError {
                field_id: "email".into(),
                error_code: 0x1501,
                message: "not an email".into(),
            }],
        });
        rt(ActionStatus::Error {
            error_code: 0x1F01,
            message: "boom".into(),
        });
        rt(ActionStatus::Redirected {
            to_action_id: "mfa".into(),
            params: vec![ParamEntry {
                key: "challenge_id".into(),
                value: Value::Text("abc".into()),
            }],
        });
    }

    #[test]
    fn action_ack_roundtrip() {
        rt(ActionAck {
            addon_id: "a".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            action_id: "save".into(),
            client_action_id: cid(),
            status: ActionStatus::Ok,
        });
    }
}
