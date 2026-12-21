// =============================================================================
// File: protocol/ui/client_module.rs - the build-time contract of addon modules
// with client code and server functions
// Purpose: what the SDK macros emit and what a validator reads without running
// a module: the descriptor elements of `tentaflow.server_fns` /
// `tentaflow.client_fns` (one CBOR map per function, concatenated by wasm-ld,
// written to `server_fns.cbor` / `client_fns.cbor` in the package), the
// per-function export names and signatures, the `tentaflow_client` import
// table of `client.wasm`, the return codes of the per-function exports and the
// payloads of the client imports that have no wire type of their own. Rust
// macros, the C# generator, the validator and the browser host all take these
// names from here.
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::canonical::validate_canonical;
use crate::protocol::value::Value;
use crate::protocol::wire_union::{UnionReader, UnionWriter};

use super::action::{SERVER_CALL_MAX_ARG_BYTES, SERVER_REPLY_MAX_RESULT_BYTES};
use super::handler::{is_client_fn_name, ActionLane};
use super::inline::CollectionQuery;
use super::panel::CLIENT_MODULE_MAX_FNS;

/// Custom section the `#[server]` descriptor elements are linked into.
pub const SERVER_FNS_SECTION: &str = "tentaflow.server_fns";
/// Custom section the `#[client]` descriptor elements are linked into.
pub const CLIENT_FNS_SECTION: &str = "tentaflow.client_fns";
/// Package file holding the `#[server]` descriptor (Core reads the file,
/// never the section).
pub const SERVER_FNS_FILE: &str = "server_fns.cbor";
/// Package file holding the `#[client]` descriptor.
pub const CLIENT_FNS_FILE: &str = "client_fns.cbor";
/// Package file of the browser module.
pub const CLIENT_WASM_FILE: &str = "client.wasm";

/// `tf_srv__<name>(args_ptr, args_len, out_ptr, out_cap, out_len_ptr) -> i32`.
pub const SERVER_FN_EXPORT_PREFIX: &str = "tf_srv__";
/// `tf_auth__<name>(args_ptr, args_len) -> i32`, only for `mutates`.
pub const AUTH_REPLAY_EXPORT_PREFIX: &str = "tf_auth__";
/// `tf_cli__<name>(in_ptr, in_len) -> i32` in `client.wasm`.
pub const CLIENT_FN_EXPORT_PREFIX: &str = "tf_cli__";

/// Arguments a `#[server]` function accepts when it declares no limit.
pub const SERVER_FN_DEFAULT_MAX_ARG_BYTES: u32 = 16 * 1024;
/// Reply a `#[server]` function may produce when it declares no limit.
pub const SERVER_FN_DEFAULT_MAX_REPLY_BYTES: u32 = 32 * 1024;

/// Import module of the client module; it imports nothing else.
pub const CLIENT_IMPORT_MODULE: &str = "tentaflow_client";
/// Stack of the client module, set at link time (`-zstack-size`): with the
/// default 1 MiB stack an instance starts at 1088 KiB instead of 320 KiB.
pub const CLIENT_STACK_BYTES: u32 = 256 * 1024;
/// `[client] max_memory_mb` when the manifest does not set it.
pub const CLIENT_DEFAULT_MAX_MEMORY_MB: u16 = 16;

/// Return code of `tf_srv__` / `tf_cli__` / `tentaflow_client_*`: done.
pub const FN_RC_OK: i32 = 0;
/// The input bytes did not decode strictly (or exceed the declared limit).
pub const FN_RC_BAD_INPUT: i32 = 1;
/// The call failed before or after user code: no call context, an encoding
/// error, a handler that returned an error, a full serial queue.
pub const FN_RC_FAILED: i32 = 2;
/// `tf_srv__`: the encoded result does not fit `out_cap`; the required length
/// (u32 LE) is at `out_len_ptr`. Core does not call again (the function ran).
pub const FN_RC_OUTPUT_TOO_SMALL: i32 = 3;
/// `tf_auth__`: the replay is allowed. Any other value, or a trap, refuses.
pub const AUTH_REPLAY_ALLOW: i32 = 0;
/// `tf_auth__`: the replay is refused.
pub const AUTH_REPLAY_DENY: i32 = 1;

/// Return code of a client import: done.
pub const CLIENT_IMPORT_OK: i32 = 0;
/// Refused by a rule (K11 path, slot owner, local capability, declared
/// action, `retry_of` after an outcome that allows no retry).
pub const CLIENT_IMPORT_REFUSED: i32 = 1;
/// The path, collection, key or id does not exist.
pub const CLIENT_IMPORT_NOT_FOUND: i32 = 2;
/// The input bytes are malformed or outside the grammar.
pub const CLIENT_IMPORT_INVALID: i32 = 5;
/// A reading import's result does not fit; the required length (u32 LE) is at
/// `out_len_ptr`, and the module calls once more with a buffer that size.
pub const CLIENT_IMPORT_OUTPUT_TOO_SMALL: i32 = 6;
/// A per-segment or per-instance limit is spent (queries, timers, watches,
/// log rate, fuel of the import).
pub const CLIENT_IMPORT_LIMIT: i32 = 11;

/// Value type of an ABI parameter or result (wasm32: pointers are `I32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiTy {
    I32,
    I64,
}

/// One function of the module ABI: its name and signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbiFn {
    pub name: &'static str,
    pub params: &'static [AbiTy],
    pub results: &'static [AbiTy],
}

use AbiTy::{I32, I64};

const fn abi(name: &'static str, params: &'static [AbiTy], results: &'static [AbiTy]) -> AbiFn {
    AbiFn {
        name,
        params,
        results,
    }
}

/// Signature of every `tf_srv__<name>` export.
pub const SERVER_FN_EXPORT_SIG: AbiFn = abi("", &[I32, I32, I32, I32, I32], &[I32]);
/// Signature of every `tf_auth__<name>` export.
pub const AUTH_REPLAY_EXPORT_SIG: AbiFn = abi("", &[I32, I32], &[I32]);
/// Signature of every `tf_cli__<name>` export.
pub const CLIENT_FN_EXPORT_SIG: AbiFn = abi("", &[I32, I32], &[I32]);
/// `tentaflow.call_context_v1(out_ptr, out_cap, out_len_ptr) -> i32`: the
/// trusted `CallContext` of the current server-side call.
pub const CALL_CONTEXT_IMPORT: AbiFn = abi("call_context_v1", &[I32, I32, I32], &[I32]);

/// The exports every `client.wasm` has besides `memory` and `tf_cli__*`
/// (before fuel instrumentation adds `__tf_fuel_set` / `__tf_fuel_get`).
pub const CLIENT_FIXED_EXPORTS: &[AbiFn] = &[
    abi("tentaflow_client_alloc", &[I32], &[I32]),
    abi("tentaflow_client_free", &[I32, I32], &[]),
    abi("tentaflow_client_init", &[I32, I32], &[I32]),
    abi("tentaflow_client_wake", &[I32, I32], &[I32]),
];

/// Every import a `client.wasm` may have, all from [`CLIENT_IMPORT_MODULE`].
/// Reading imports take `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr)` and
/// answer [`CLIENT_IMPORT_OUTPUT_TOO_SMALL`] once when the result does not
/// fit; imports with an effect answer a code, or a positive id (`server_call`,
/// `timer`, `watch`, `watch_item`) and a negated code. `fuel_exhausted` is called only by
/// the fuel instrumentation and is absent from an uninstrumented module.
pub const CLIENT_IMPORTS: &[AbiFn] = &[
    // (path StatePath) -> CBOR value
    abi("state_read", &[I32, I32, I32, I32, I32], &[I32]),
    // (ops Array<PatchOp>)
    abi("state_write", &[I32, I32], &[I32]),
    // (ClientItemFields) -> map of selected fields or null
    abi("collection_item", &[I32, I32, I32, I32, I32], &[I32]),
    // (ClientCollectionQuery) -> ClientCollectionResult
    abi("collection_query", &[I32, I32, I32, I32, I32], &[I32]),
    // (UiPayload)
    abi("render", &[I32, I32], &[I32]),
    // (Handler)
    abi("run_local", &[I32, I32], &[I32]),
    // (name, args, retry_of) -> wake_id
    abi("server_call", &[I32, I32, I32, I32, I32], &[I32]),
    abi("server_call_drop", &[I32], &[]),
    // (ms) -> wake_id
    abi("timer", &[I32], &[I32]),
    abi("timer_drop", &[I32], &[]),
    abi("now_ms", &[], &[I64]),
    abi("local_date", &[], &[I32]),
    // (out_ptr, len <= 256)
    abi("random_bytes", &[I32, I32], &[I32]),
    // (path StatePath) -> watch_id
    abi("watch", &[I32, I32], &[I32]),
    // (ClientItemFields) -> watch_id
    abi("watch_item", &[I32, I32], &[I32]),
    abi("unwatch", &[I32], &[I32]),
    // (key utf-8, args CborMap) -> utf-8 text
    abi("i18n", &[I32, I32, I32, I32, I32, I32, I32], &[I32]),
    // (level, utf-8 message <= 1 KiB)
    abi("log", &[I32, I32, I32], &[I32]),
    abi("fuel_exhausted", &[], &[]),
];

/// Most bytes one `random_bytes` call fills.
pub const CLIENT_RANDOM_BYTES_MAX: usize = 256;
/// Most bytes of one `log` message.
pub const CLIENT_LOG_MAX_BYTES: usize = 1024;
/// Most records one `collection_query` answers.
pub const CLIENT_QUERY_MAX_ITEMS: u16 = 256;
/// Most queued events of one `serial` client handler.
pub const CLIENT_SERIAL_QUEUE_MAX: usize = 16;

crate::wire_enum! {
    /// Severity of a client `log` line (first argument of the `log` import).
    pub enum ClientLogLevel {
        Debug = 0 => "debug",
        Info = 1 => "info",
        Warn = 2 => "warn",
        Error = 3 => "error",
    }
}

/// One `#[server]` descriptor element:
/// `{0: name, 1: lane, 2: max_arg_bytes, 3: max_reply_bytes, 4: mutates, 5?: rate_per_s}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFnDescriptor {
    pub name: String,
    pub lane: ActionLane,
    pub max_arg_bytes: u32,
    pub max_reply_bytes: u32,
    pub mutates: bool,
    pub rate_per_s: Option<u16>,
}

impl ServerFnDescriptor {
    /// The name grammar and the per-function bounds of `#[server]`.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !is_client_fn_name(&self.name) {
            return Err("server function name is outside [a-z0-9_]{1,64}");
        }
        if self.max_arg_bytes == 0 || self.max_arg_bytes as usize > SERVER_CALL_MAX_ARG_BYTES {
            return Err("max_arg_bytes is outside 1 B - 512 KiB");
        }
        if self.max_reply_bytes == 0
            || self.max_reply_bytes as usize > SERVER_REPLY_MAX_RESULT_BYTES
        {
            return Err("max_reply_bytes is outside 1 B - 64 KiB");
        }
        if self.rate_per_s == Some(0) {
            return Err("rate_per_s is zero");
        }
        Ok(())
    }

    /// Export the function runs through.
    pub fn export_name(&self) -> String {
        format!("{SERVER_FN_EXPORT_PREFIX}{}", self.name)
    }

    /// Export that re-authorizes a replay; only a `mutates` function has it.
    pub fn auth_export_name(&self) -> Option<String> {
        self.mutates
            .then(|| format!("{AUTH_REPLAY_EXPORT_PREFIX}{}", self.name))
    }
}

/// One `#[client]` descriptor element: `{0: name, 1: lane}`; the lane is
/// `serial` or `latest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientFnDescriptor {
    pub name: String,
    pub lane: ActionLane,
}

impl ClientFnDescriptor {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !is_client_fn_name(&self.name) {
            return Err("client handler name is outside [a-z0-9_]{1,64}");
        }
        if self.lane == ActionLane::Stream {
            return Err("a client handler runs on the serial or latest lane");
        }
        Ok(())
    }

    pub fn export_name(&self) -> String {
        format!("{CLIENT_FN_EXPORT_PREFIX}{}", self.name)
    }
}

impl<C> Encode<C> for ServerFnDescriptor {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(5 + u64::from(self.rate_per_s.is_some()))?;
        e.u8(0)?.str(&self.name)?;
        e.u8(1)?;
        self.lane.encode(e, ctx)?;
        e.u8(2)?.u32(self.max_arg_bytes)?;
        e.u8(3)?.u32(self.max_reply_bytes)?;
        e.u8(4)?.bool(self.mutates)?;
        if let Some(rate) = self.rate_per_s {
            e.u8(5)?.u16(rate)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ServerFnDescriptor {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ServerFnDescriptor")?;
        let v = Self {
            name: r.req(0, "name", ctx)?,
            lane: r.req(1, "lane", ctx)?,
            max_arg_bytes: r.req(2, "max_arg_bytes", ctx)?,
            max_reply_bytes: r.req(3, "max_reply_bytes", ctx)?,
            mutates: r.req(4, "mutates", ctx)?,
            rate_per_s: r.opt(5, ctx)?,
        };
        r.end()?;
        v.validate().map_err(DecodeError::message)?;
        Ok(v)
    }
}

impl<C> Encode<C> for ClientFnDescriptor {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(2)?;
        e.u8(0)?.str(&self.name)?;
        e.u8(1)?;
        self.lane.encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for ClientFnDescriptor {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientFnDescriptor")?;
        let v = Self {
            name: r.req(0, "name", ctx)?,
            lane: r.req(1, "lane", ctx)?,
        };
        r.end()?;
        v.validate().map_err(DecodeError::message)?;
        Ok(v)
    }
}

/// Why a descriptor file was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DescriptorError {
    /// An element does not decode strictly or breaks a bound.
    Element { index: usize, reason: String },
    /// Two elements share a name.
    Duplicate(String),
    /// More than [`CLIENT_MODULE_MAX_FNS`] elements.
    TooMany,
}

impl core::fmt::Display for DescriptorError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Element { index, reason } => write!(f, "descriptor element {index}: {reason}"),
            Self::Duplicate(name) => write!(f, "function '{name}' is declared twice"),
            Self::TooMany => write!(f, "more than {CLIENT_MODULE_MAX_FNS} functions"),
        }
    }
}

impl std::error::Error for DescriptorError {}

/// Decodes a descriptor file (or section): a plain concatenation of
/// canonical elements, each decoded strictly, names unique. Each element must
/// re-encode to its own bytes, so one function has one encoding.
fn decode_elements<T>(bytes: &[u8], name: impl Fn(&T) -> &str) -> Result<Vec<T>, DescriptorError>
where
    T: for<'b> Decode<'b, ()> + Encode<()>,
{
    let mut d = Decoder::new(bytes);
    let mut out: Vec<T> = Vec::new();
    while d.position() < bytes.len() {
        let index = out.len();
        if index == CLIENT_MODULE_MAX_FNS {
            return Err(DescriptorError::TooMany);
        }
        let start = d.position();
        let element = T::decode(&mut d, &mut ()).map_err(|e| DescriptorError::Element {
            index,
            reason: e.to_string(),
        })?;
        let canonical = minicbor::to_vec(&element).expect("encoding to Vec never fails");
        if canonical != bytes[start..d.position()] {
            return Err(DescriptorError::Element {
                index,
                reason: "element is not in canonical form".into(),
            });
        }
        if out.iter().any(|seen| name(seen) == name(&element)) {
            return Err(DescriptorError::Duplicate(name(&element).to_owned()));
        }
        out.push(element);
    }
    Ok(out)
}

/// Reads `server_fns.cbor` / the `tentaflow.server_fns` section.
pub fn decode_server_fns(bytes: &[u8]) -> Result<Vec<ServerFnDescriptor>, DescriptorError> {
    decode_elements(bytes, |f: &ServerFnDescriptor| &f.name)
}

/// Reads `client_fns.cbor` / the `tentaflow.client_fns` section.
pub fn decode_client_fns(bytes: &[u8]) -> Result<Vec<ClientFnDescriptor>, DescriptorError> {
    decode_elements(bytes, |f: &ClientFnDescriptor| &f.name)
}

/// The `result` of a `ServerReply` with outcome `Ok`: what the server
/// function returned, its own `Result<T, E>`, as the union
/// `{0: 0, 1: T}` (`Ok`) or `{0: 1, 1: E}` (`Err`). The defaults name the
/// untyped form Core and the browser see; the SDKs decode it typed.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerFnResult<T = Value, E = Value> {
    Ok(T),
    Err(E),
}

wire_union_meta! {
    ServerFnResult => server_fn_result {
        Ok = 0 => "ok" {
            value = 1: "Value",
        },
        Err = 1 => "err" {
            value = 1: "Value",
        },
    }
}

impl<T, E> From<Result<T, E>> for ServerFnResult<T, E> {
    fn from(r: Result<T, E>) -> Self {
        match r {
            Ok(v) => Self::Ok(v),
            Err(e) => Self::Err(e),
        }
    }
}

impl<T, E> From<ServerFnResult<T, E>> for Result<T, E> {
    fn from(r: ServerFnResult<T, E>) -> Self {
        match r {
            ServerFnResult::Ok(v) => Ok(v),
            ServerFnResult::Err(e) => Err(e),
        }
    }
}

impl<C, T: Encode<C>, E: Encode<C>> Encode<C> for ServerFnResult<T, E> {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use server_fn_result as k;
        match self {
            Self::Ok(v) => {
                let mut w = UnionWriter::new(e, k::Ok, 1)?;
                w.field(k::Ok::value, v, ctx)?;
                w.end()
            }
            Self::Err(v) => {
                let mut w = UnionWriter::new(e, k::Err, 1)?;
                w.field(k::Err::value, v, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C, T: Decode<'b, C>, E: Decode<'b, C>> Decode<'b, C> for ServerFnResult<T, E> {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use server_fn_result as k;
        let (mut r, disc) = UnionReader::begin(d, "ServerFnResult")?;
        let v = match disc {
            k::Ok => Self::Ok(r.present(k::Ok::value, "value", ctx)?),
            k::Err => Self::Err(r.present(k::Err::value, "value", ctx)?),
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Decodes `bytes` as exactly one `T` and nothing else: canonical CBOR, no
/// bytes after it, and no content `T` does not hold. The last check is a
/// re-encode compared byte for byte, because a derived map decoder skips
/// unknown keys: `{0: "A", 1: 1}` would otherwise pass as `{0: "A"}`. Every
/// argument and result of a server function is read this way.
pub fn decode_exact<T>(bytes: &[u8]) -> Result<T, DecodeError>
where
    T: Encode<()> + for<'b> Decode<'b, ()>,
{
    validate_canonical(bytes).map_err(|e| DecodeError::message(e.to_string()))?;
    let mut d = Decoder::new(bytes);
    let value: T = d.decode()?;
    if d.position() != bytes.len() {
        return Err(DecodeError::message("trailing bytes after the value"));
    }
    let again = minicbor::to_vec(&value).map_err(|e| DecodeError::message(e.to_string()))?;
    if again != bytes {
        return Err(DecodeError::message("content the type does not hold"));
    }
    Ok(value)
}

/// The fields a client reads or observes on one row of a panel collection.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ClientItemFields {
    #[n(0)]
    pub collection: String,
    #[n(1)]
    pub id: String,
    #[n(2)]
    pub fields: Vec<String>,
}

impl ClientItemFields {
    pub fn validate(&self) -> Result<(), &'static str> {
        use super::collection::{is_valid_collection_id, is_valid_item_field, is_valid_item_id};
        if !is_valid_collection_id(&self.collection) || !is_valid_item_id(&self.id) {
            return Err("invalid collection or item id");
        }
        if !(1..=32).contains(&self.fields.len())
            || !self.fields.iter().all(|key| is_valid_item_field(key))
        {
            return Err("expected between 1 and 32 valid field names");
        }
        Ok(())
    }
}

/// Input of the `collection_query` client import:
/// `{0: collection tstr, 1: query CollectionQuery, 2: limit u16 (1-256)}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientCollectionQuery {
    pub collection: String,
    pub query: CollectionQuery,
    pub limit: u16,
}

/// Output of `collection_query`: `{0: items Array<Value>, 1: total u32}`, the
/// first `limit` matching records in query order and how many matched.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientCollectionResult {
    pub items: Vec<Value>,
    pub total: u32,
}

impl<C> Encode<C> for ClientCollectionQuery {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(3)?;
        e.u8(0)?.str(&self.collection)?;
        e.u8(1)?;
        self.query.encode(e, ctx)?;
        e.u8(2)?.u16(self.limit)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ClientCollectionQuery {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientCollectionQuery")?;
        let v = Self {
            collection: r.req(0, "collection", ctx)?,
            query: r.req(1, "query", ctx)?,
            limit: r.req(2, "limit", ctx)?,
        };
        if !(1..=CLIENT_QUERY_MAX_ITEMS).contains(&v.limit) {
            return Err(r.invalid("limit is outside 1-256"));
        }
        v.query.validate().map_err(|e| r.invalid(e))?;
        r.end()?;
        Ok(v)
    }
}

impl<C> Encode<C> for ClientCollectionResult {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        e.map(2)?;
        e.u8(0)?;
        e.array(self.items.len() as u64)?;
        for item in &self.items {
            item.encode(e, ctx)?;
        }
        e.u8(1)?.u32(self.total)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ClientCollectionResult {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        let mut r = UnionReader::begin_struct(d, "ClientCollectionResult")?;
        let v = Self {
            items: r.req_list(0, CLIENT_QUERY_MAX_ITEMS as usize, "items", ctx)?,
            total: r.req(1, "total", ctx)?,
        };
        r.end()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A null result payload is a value of the payload type, as C# writes
    /// `Ok(Value.Null())`; only a missing key is refused.
    #[test]
    fn result_union_takes_null_payloads() {
        let ok_null = [0xa2, 0x00, 0x00, 0x01, 0xf6];
        let v: ServerFnResult = decode_exact(&ok_null).unwrap();
        assert_eq!(v, ServerFnResult::Ok(Value::Null));
        let none: ServerFnResult<Option<String>, Value> = decode_exact(&ok_null).unwrap();
        assert_eq!(none, ServerFnResult::Ok(None));
        let err_null = [0xa2, 0x00, 0x01, 0x01, 0xf6];
        let e: ServerFnResult = decode_exact(&err_null).unwrap();
        assert_eq!(e, ServerFnResult::Err(Value::Null));
        assert!(decode_exact::<ServerFnResult>(&[0xa1, 0x00, 0x00]).is_err());
    }

    /// A descriptor file is canonical elements with unique names; anything
    /// else is refused, so a validator can compare it with the export table.
    #[test]
    fn descriptor_files_decode_strictly() {
        let f = |name: &str, mutates| ServerFnDescriptor {
            name: name.into(),
            lane: ActionLane::Latest,
            max_arg_bytes: 1024,
            max_reply_bytes: SERVER_FN_DEFAULT_MAX_REPLY_BYTES,
            mutates,
            rate_per_s: mutates.then_some(5),
        };
        let mut file = minicbor::to_vec(f("note_ctx", false)).unwrap();
        file.extend(minicbor::to_vec(f("set_pinned", true)).unwrap());
        let fns = decode_server_fns(&file).unwrap();
        assert_eq!(
            fns[1].auth_export_name().as_deref(),
            Some("tf_auth__set_pinned")
        );
        assert_eq!(fns[0].auth_export_name(), None);

        let mut twice = file.clone();
        twice.extend(minicbor::to_vec(f("note_ctx", false)).unwrap());
        assert_eq!(
            decode_server_fns(&twice),
            Err(DescriptorError::Duplicate("note_ctx".into()))
        );
        let mut too_big = f("x", false);
        too_big.max_reply_bytes = 64 * 1024 + 1;
        assert!(decode_server_fns(&minicbor::to_vec(too_big).unwrap()).is_err());
        // A u32 in a wider head than needed is not the canonical element.
        let mut wide = minicbor::to_vec(f("x", false)).unwrap();
        let at = wide
            .windows(3)
            .position(|w| w == [0x02, 0x19, 0x04])
            .unwrap();
        wide.splice(at + 1..at + 4, [0x1a, 0x00, 0x00, 0x04, 0x00]);
        assert!(decode_server_fns(&wide).is_err());

        let stream = ClientFnDescriptor {
            name: "show_ctx".into(),
            lane: ActionLane::Stream,
        };
        assert!(decode_client_fns(&minicbor::to_vec(stream).unwrap()).is_err());
    }
}
