// =============================================================================
// File: protocol/ui/client_abi.rs - payloads of the addon client-code ABI
// Purpose: what crosses the boundary between a host and addon code that runs
// a single call: `CallContext` (host function `call_context_v1`, the trusted
// context of the current server-side call), and the inputs of the browser
// client module's exports - `ClientInit` (`tentaflow_client_init`),
// `ClientEvent` (`tf_cli__<name>`), `ClientWake` (`tentaflow_client_wake`)
// with `ServerReplyBody` and its `ServerOutcome`. Uint-keyed maps, written
// in key order and read strictly (no unknown key, no explicit null).
// =============================================================================

use minicbor::bytes::ByteVec;
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::control::CborMap;
use crate::protocol::value::Value;
use crate::protocol::wire_union::UnionReader;

use super::action::check_reply_result;
use super::error_code::ErrorCode;

wire_enum! {
    /// What kind of call `CallContext` describes.
    pub enum CallContextKind {
        Action = 0 => "action",
        ServerCall = 1 => "server_call",
        AuthReplay = 2 => "auth_replay",
        PanelOpen = 3 => "panel_open",
        Job = 4 => "job",
        Completion = 5 => "completion",
    }
}

wire_enum! {
    /// How a server-function call ended for the client module. `Disconnected`
    /// and `QueueOverflowed`: the result is unknown, a mutation may have run.
    /// `QueueExpired`: this attempt did not run. Only after those three may
    /// the module retry with the same key (`retry_of`).
    pub enum ServerOutcome {
        Ok = 0 => "ok",
        Superseded = 1 => "superseded",
        RateLimited = 2 => "rate_limited",
        Unavailable = 3 => "unavailable",
        AddonUnloaded = 4 => "addon_unloaded",
        Disconnected = 5 => "disconnected",
        QueueOverflowed = 6 => "queue_overflowed",
        StaleKey = 7 => "stale_key",
        Protocol = 8 => "protocol",
        Rejected = 9 => "rejected",
        QueueExpired = 10 => "queue_expired",
        Error = 11 => "error",
    }
}

impl ServerOutcome {
    /// The `ErrorCode` that names this outcome on the UI channel, for the
    /// outcomes that have one of their own: `ServerReply` carries it in its
    /// `ActionStatus`, and the browser host maps it back to the outcome.
    pub fn own_error_code(self) -> Option<ErrorCode> {
        match self {
            Self::Superseded => Some(ErrorCode::ActionSuperseded),
            Self::RateLimited => Some(ErrorCode::RateLimited),
            Self::AddonUnloaded => Some(ErrorCode::AddonUnloaded),
            Self::QueueOverflowed => Some(ErrorCode::QueueOverflowed),
            Self::StaleKey => Some(ErrorCode::StaleIdempotencyKey),
            Self::QueueExpired => Some(ErrorCode::QueueWaitExpired),
            _ => None,
        }
    }
}

/// One outcome, one meaning: `Ok` carries no error, an outcome with an
/// `ErrorCode` of its own carries no other code, such a code never stands
/// beside another outcome, and only `RateLimited` carries a retry hint
/// (`QueueExpired` and the other outcomes have their own retry rules, §4.2).
fn check_reply_outcome(
    outcome: ServerOutcome,
    error: Option<ErrorCode>,
    retry_after_ms: Option<u32>,
) -> Result<(), &'static str> {
    if retry_after_ms.is_some() && outcome != ServerOutcome::RateLimited {
        return Err("retry_after_ms belongs to rate_limited only");
    }
    let Some(code) = error else { return Ok(()) };
    if outcome == ServerOutcome::Ok {
        return Err("an ok reply carries no error code");
    }
    match outcome.own_error_code() {
        Some(own) if own != code => Err("error code does not match the outcome"),
        None if ServerOutcome::META
            .variants
            .iter()
            .filter_map(|v| ServerOutcome::from_number(v.number))
            .any(|o| o.own_error_code() == Some(code)) =>
        {
            Err("error code names another outcome")
        }
        _ => Ok(()),
    }
}

wire_enum! {
    /// Why the host wakes a client module task (`ClientWake.kind`).
    pub enum ClientWakeKind {
        Reply = 0 => "reply",
        Timer = 1 => "timer",
        Watch = 2 => "watch",
    }
}

/// Trusted context of the current call, from Core's stamp
/// (`call_context_v1`). `locale` is absent when no open panel matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallContext {
    pub user_id: String,
    pub panel_epoch: u64,
    pub panel_id: String,
    pub locale: Option<String>,
    pub kind: CallContextKind,
}

/// Input of `tentaflow_client_init`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInit {
    pub addon_id: String,
    pub panel_id: String,
    pub epoch: u64,
    pub locale: String,
}

/// Input of `tf_cli__<name>`: the handler's static `params`, the event
/// `detail` and the `include_state` values taken when the event happened,
/// keyed by their dotted path.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientEvent {
    pub params: CborMap,
    pub detail: Value,
    pub state: CborMap,
}

/// What the browser host hands the module for a finished server call: the
/// outcome, the encoded `Result<T, E>` with `Ok`, the error code and the
/// retry hint of a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerReplyBody {
    pub outcome: ServerOutcome,
    pub result: Option<Vec<u8>>,
    pub error: Option<ErrorCode>,
    pub retry_after_ms: Option<u32>,
}

/// Input of `tentaflow_client_wake`: `reply` with `kind = Reply`,
/// `watch_id` with `kind = Watch`, neither with `kind = Timer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientWake {
    pub wake_id: u32,
    pub kind: ClientWakeKind,
    pub reply: Option<ServerReplyBody>,
    pub watch_id: Option<u32>,
}

fn map_header<W: Write>(e: &mut Encoder<W>, n: u64) -> Result<(), EncodeError<W::Error>> {
    e.map(n)?;
    Ok(())
}

impl<C> Encode<C> for CallContext {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        map_header(e, 4 + u64::from(self.locale.is_some()))?;
        e.u8(0)?.str(&self.user_id)?;
        e.u8(1)?.u64(self.panel_epoch)?;
        e.u8(2)?.str(&self.panel_id)?;
        if let Some(locale) = &self.locale {
            e.u8(3)?.str(locale)?;
        }
        e.u8(4)?;
        self.kind.encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for CallContext {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "CallContext")?;
        let v = Self {
            user_id: r.req(0, "user_id", ctx)?,
            panel_epoch: r.req(1, "panel_epoch", ctx)?,
            panel_id: r.req(2, "panel_id", ctx)?,
            locale: r.opt(3, ctx)?,
            kind: r.req(4, "kind", ctx)?,
        };
        r.end()?;
        Ok(v)
    }
}

impl<C> Encode<C> for ClientInit {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        map_header(e, 4)?;
        e.u8(0)?.str(&self.addon_id)?;
        e.u8(1)?.str(&self.panel_id)?;
        e.u8(2)?.u64(self.epoch)?;
        e.u8(3)?.str(&self.locale)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ClientInit {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientInit")?;
        let v = Self {
            addon_id: r.req(0, "addon_id", ctx)?,
            panel_id: r.req(1, "panel_id", ctx)?,
            epoch: r.req(2, "epoch", ctx)?,
            locale: r.req(3, "locale", ctx)?,
        };
        r.end()?;
        Ok(v)
    }
}

impl<C> Encode<C> for ClientEvent {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        map_header(e, 3)?;
        e.u8(0)?;
        self.params.encode(e, ctx)?;
        e.u8(1)?;
        self.detail.encode(e, ctx)?;
        e.u8(2)?;
        self.state.encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for ClientEvent {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientEvent")?;
        let params = r.req(0, "params", ctx)?;
        // A null detail is a value (an event without one), not an absent key.
        let detail = r.value(1, "detail")?;
        let state = r.req(2, "state", ctx)?;
        r.end()?;
        Ok(Self {
            params,
            detail,
            state,
        })
    }
}

impl<C> Encode<C> for ServerReplyBody {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        let n = 1
            + u64::from(self.result.is_some())
            + u64::from(self.error.is_some())
            + u64::from(self.retry_after_ms.is_some());
        map_header(e, n)?;
        e.u8(0)?;
        self.outcome.encode(e, ctx)?;
        if let Some(result) = &self.result {
            e.u8(1)?.bytes(result)?;
        }
        if let Some(error) = &self.error {
            e.u8(2)?;
            error.encode(e, ctx)?;
        }
        if let Some(ms) = self.retry_after_ms {
            e.u8(3)?.u32(ms)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ServerReplyBody {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ServerReplyBody")?;
        let outcome: ServerOutcome = r.req(0, "outcome", ctx)?;
        let result: Option<Vec<u8>> = r.opt::<_, ByteVec>(1, ctx)?.map(Into::into);
        let error = r.opt(2, ctx)?;
        let retry_after_ms = r.opt(3, ctx)?;
        check_reply_result(result.as_deref(), outcome == ServerOutcome::Ok)
            .map_err(|e| r.invalid(e))?;
        check_reply_outcome(outcome, error, retry_after_ms).map_err(|e| r.invalid(e))?;
        r.end()?;
        Ok(Self {
            outcome,
            result,
            error,
            retry_after_ms,
        })
    }
}

impl<C> Encode<C> for ClientWake {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        let n = 2 + u64::from(self.reply.is_some()) + u64::from(self.watch_id.is_some());
        map_header(e, n)?;
        e.u8(0)?.u32(self.wake_id)?;
        e.u8(1)?;
        self.kind.encode(e, ctx)?;
        if let Some(reply) = &self.reply {
            e.u8(2)?;
            reply.encode(e, ctx)?;
        }
        if let Some(id) = self.watch_id {
            e.u8(3)?.u32(id)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ClientWake {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientWake")?;
        let wake_id = r.req(0, "wake_id", ctx)?;
        let kind: ClientWakeKind = r.req(1, "kind", ctx)?;
        let reply: Option<ServerReplyBody> = r.opt(2, ctx)?;
        let watch_id: Option<u32> = r.opt(3, ctx)?;
        let consistent = match kind {
            ClientWakeKind::Reply => reply.is_some() && watch_id.is_none(),
            ClientWakeKind::Timer => reply.is_none() && watch_id.is_none(),
            ClientWakeKind::Watch => reply.is_none() && watch_id.is_some(),
        };
        if !consistent {
            return Err(r.invalid("reply and watch_id must match kind"));
        }
        r.end()?;
        Ok(Self {
            wake_id,
            kind,
            reply,
            watch_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The error code and the retry hint follow the outcome: `QueueWaitExpired`
    /// only with `QueueExpired`, `retry_after_ms` only with `RateLimited`.
    #[test]
    fn reply_error_code_and_retry_hint_follow_the_outcome() {
        let reply = |outcome, error, retry_after_ms| {
            let body = ServerReplyBody {
                outcome,
                result: None,
                error,
                retry_after_ms,
            };
            minicbor::decode::<ServerReplyBody>(&minicbor::to_vec(&body).unwrap())
        };
        let expired = Some(ErrorCode::QueueWaitExpired);
        assert!(reply(ServerOutcome::QueueExpired, expired, None).is_ok());
        assert!(reply(ServerOutcome::RateLimited, None, Some(250)).is_ok());
        assert!(reply(ServerOutcome::RateLimited, expired, Some(250)).is_err());
        assert!(reply(ServerOutcome::Rejected, expired, None).is_err());
        assert!(reply(ServerOutcome::QueueExpired, expired, Some(250)).is_err());
        assert!(reply(
            ServerOutcome::StaleKey,
            Some(ErrorCode::ActionSuperseded),
            None
        )
        .is_err());
    }
}
