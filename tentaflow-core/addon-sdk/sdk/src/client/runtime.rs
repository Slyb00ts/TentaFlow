// =============================================================================
// File: addon-sdk/sdk/src/client/runtime.rs - client module runtime (feature
// `client`)
// Purpose: the `tentaflow_client` imports and everything built on them:
// `ClientCx` (state, collections, rendering, local handlers, i18n, time,
// randomness, timers, watches), the server-call stubs with their
// `ServerError` mapping of `ServerOutcome`, the fixed module exports and the
// `getrandom` backend. Inputs from the host are decoded strictly; reading
// imports get one retry with the size the host asks for.
// =============================================================================

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use minicbor::{Decode, Encode};
use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::client_abi::{
    ClientEvent, ClientInit, ClientWake, ServerOutcome, ServerReplyBody,
};
use tentaflow_sdk_spec::protocol::ui::client_module::{
    ClientCollectionQuery, ClientCollectionResult, ClientItemFields, ClientLogLevel,
    ServerFnResult, CLIENT_IMPORT_NOT_FOUND, CLIENT_IMPORT_OUTPUT_TOO_SMALL, CLIENT_IMPORT_REFUSED,
    CLIENT_LOG_MAX_BYTES, CLIENT_RANDOM_BYTES_MAX, FN_RC_BAD_INPUT, FN_RC_FAILED, FN_RC_OK,
};
use tentaflow_sdk_spec::protocol::ui::error_code::ErrorCode;
use tentaflow_sdk_spec::protocol::ui::handler::Handler;
use tentaflow_sdk_spec::protocol::ui::inline::CollectionQuery;
use tentaflow_sdk_spec::protocol::ui::patch::PatchOp;
use tentaflow_sdk_spec::protocol::ui::slot_msg::{SlotClear, SlotContent};
use tentaflow_sdk_spec::protocol::ui::ui_payload::{UiPayload, UiTag};
use tentaflow_sdk_spec::protocol::value::Value;

use super::executor::{self, ClientLane, HandlerStart, WakeKey};
use super::SlotFragment;
use crate::server_fn::decode_exact;

mod host {
    #[link(wasm_import_module = "tentaflow_client")]
    extern "C" {
        pub fn state_read(
            in_ptr: i32,
            in_len: i32,
            out_ptr: i32,
            out_cap: i32,
            out_len_ptr: i32,
        ) -> i32;
        pub fn state_write(in_ptr: i32, in_len: i32) -> i32;
        pub fn collection_item(
            in_ptr: i32,
            in_len: i32,
            out_ptr: i32,
            out_cap: i32,
            out_len_ptr: i32,
        ) -> i32;
        pub fn collection_query(
            in_ptr: i32,
            in_len: i32,
            out_ptr: i32,
            out_cap: i32,
            out_len_ptr: i32,
        ) -> i32;
        pub fn render(in_ptr: i32, in_len: i32) -> i32;
        pub fn run_local(in_ptr: i32, in_len: i32) -> i32;
        pub fn server_call(
            name_ptr: i32,
            name_len: i32,
            args_ptr: i32,
            args_len: i32,
            retry_of: i32,
        ) -> i32;
        pub fn server_call_drop(wake_id: i32);
        pub fn timer(ms: i32) -> i32;
        pub fn timer_drop(wake_id: i32);
        pub fn now_ms() -> i64;
        pub fn local_date() -> i32;
        pub fn random_bytes(out_ptr: i32, len: i32) -> i32;
        pub fn watch(in_ptr: i32, in_len: i32) -> i32;
        pub fn watch_item(in_ptr: i32, in_len: i32) -> i32;
        pub fn unwatch(watch_id: i32) -> i32;
        pub fn i18n(
            key_ptr: i32,
            key_len: i32,
            args_ptr: i32,
            args_len: i32,
            out_ptr: i32,
            out_cap: i32,
            out_len_ptr: i32,
        ) -> i32;
        pub fn log(level: i32, msg_ptr: i32, msg_len: i32) -> i32;
    }
}

/// First output buffer of a reading import.
const READ_BUFFER: usize = 1024;

/// Why a client operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// The host import refused with this code (`CLIENT_IMPORT_*`).
    Import { import: &'static str, code: i32 },
    /// Host bytes did not decode.
    Decode(String),
    /// A value did not encode.
    Encode(String),
    /// `ClientCx` used before `tentaflow_client_init`.
    NotInitialized,
    /// A server call ended without a result.
    Server(ServerError),
    /// The handler's own failure.
    Handler(String),
}

impl ClientError {
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Handler(text.into())
    }
}

impl core::fmt::Display for ClientError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Import { import, code } => write!(f, "import {import} refused ({code})"),
            Self::Decode(e) => write!(f, "decode: {e}"),
            Self::Encode(e) => write!(f, "encode: {e}"),
            Self::NotInitialized => write!(f, "client module not initialized"),
            Self::Server(e) => write!(f, "server call: {e:?}"),
            Self::Handler(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<ServerError> for ClientError {
    fn from(e: ServerError) -> Self {
        Self::Server(e)
    }
}

/// A finished call that may be repeated with the same idempotency key: only
/// after `Disconnected`, `QueueOverflowed` or `QueueExpired` (§4.2). Pass it
/// to [`retry`] with the same arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryOf {
    name: &'static str,
    wake_id: u32,
}

/// How a server call ended when it produced no `Result<T, E>` of the
/// function. The variants are `ServerOutcome` minus `Ok`, plus `Refused`
/// (the host refused to send it at all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerError {
    /// A newer call of the same function replaced this one.
    Superseded,
    RateLimited {
        retry_after_ms: Option<u32>,
    },
    /// The function is not available to this panel (not admitted, gone).
    Unavailable,
    AddonUnloaded,
    /// The result is unknown: a mutation may have run.
    Disconnected(RetryOf),
    /// The result was lost in a full UI queue: a mutation may have run.
    QueueOverflowed(RetryOf),
    /// The idempotency key is too old; only reading the state tells.
    StaleKey,
    /// The reply did not decode.
    Protocol,
    /// Core refused the call; it did not run.
    Rejected(Option<ErrorCode>),
    /// This attempt waited too long in the lane queue and did not run.
    QueueExpired(RetryOf),
    Error(Option<ErrorCode>),
    /// The `server_call` import refused (unknown name, oversized arguments,
    /// `retry_of` not allowed); nothing was sent.
    Refused(i32),
}

impl ServerError {
    /// The handle [`retry`] takes, for the three outcomes that allow one.
    pub fn retry_of(&self) -> Option<RetryOf> {
        match self {
            Self::Disconnected(r) | Self::QueueOverflowed(r) | Self::QueueExpired(r) => Some(*r),
            _ => None,
        }
    }

    fn from_reply(reply: &ServerReplyBody, of: RetryOf) -> Self {
        match reply.outcome {
            ServerOutcome::Ok | ServerOutcome::Protocol => Self::Protocol,
            ServerOutcome::Superseded => Self::Superseded,
            ServerOutcome::RateLimited => Self::RateLimited {
                retry_after_ms: reply.retry_after_ms,
            },
            ServerOutcome::Unavailable => Self::Unavailable,
            ServerOutcome::AddonUnloaded => Self::AddonUnloaded,
            ServerOutcome::Disconnected => Self::Disconnected(of),
            ServerOutcome::QueueOverflowed => Self::QueueOverflowed(of),
            ServerOutcome::StaleKey => Self::StaleKey,
            ServerOutcome::Rejected => Self::Rejected(reply.error),
            ServerOutcome::QueueExpired => Self::QueueExpired(of),
            ServerOutcome::Error => Self::Error(reply.error),
        }
    }
}

/// Input of a `#[client]` handler: the handler's static params, the event
/// detail and the `include_state` values taken when the event happened.
#[derive(Debug, Clone, PartialEq)]
pub struct EventDetail {
    pub params: CborMap,
    pub detail: Value,
    pub state: CborMap,
}

impl EventDetail {
    /// An `include_state` value by its dotted path (`"__ui.active_tab"`).
    pub fn state(&self, dotted: &str) -> Option<&Value> {
        self.state
            .0
            .iter()
            .find(|(k, _)| k == dotted)
            .map(|(_, v)| v)
    }

    /// A static param of the handler declaration.
    pub fn param(&self, key: &str) -> Option<&Value> {
        self.params.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

thread_local! {
    static INIT: std::cell::RefCell<Option<ClientInit>> = const { std::cell::RefCell::new(None) };
}

/// What a client handler works with: the panel's state and collections,
/// rendering into client-owned slots, local handlers and server calls. Its
/// effects are applied by the host together at the end of the segment.
pub struct ClientCx {
    _private: (),
}

pub(crate) static CLIENT_CX: ClientCx = ClientCx { _private: () };

/// An input the host only reads.
fn ptr<T>(bytes: &[T]) -> i32 {
    bytes.as_ptr() as i32
}

fn encode<T: Encode<()>>(value: &T) -> Result<Vec<u8>, ClientError> {
    minicbor::to_vec(value).map_err(|e| ClientError::Encode(e.to_string()))
}

fn item_fields(collection: &str, id: &str, fields: &[&str]) -> Result<Vec<u8>, ClientError> {
    let target = ClientItemFields {
        collection: collection.into(),
        id: id.into(),
        fields: fields.iter().map(|name| (*name).into()).collect(),
    };
    target.validate().map_err(ClientError::msg)?;
    encode(&target)
}

fn effect(import: &'static str, code: i32) -> Result<(), ClientError> {
    if code == 0 {
        Ok(())
    } else {
        Err(ClientError::Import { import, code })
    }
}

/// Runs a reading import, once more with the size the host asked for.
fn read(import: &'static str, call: impl Fn(i32, i32, i32) -> i32) -> Result<Vec<u8>, ClientError> {
    let mut buf = vec![0u8; READ_BUFFER];
    for _ in 0..2 {
        let mut len = 0u32;
        // The host writes into the buffer: a pointer derived from `&buf`
        // would only permit reads.
        let code = call(
            buf.as_mut_ptr() as i32,
            buf.len() as i32,
            &mut len as *mut u32 as i32,
        );
        if code == CLIENT_IMPORT_OUTPUT_TOO_SMALL && len as usize > buf.len() {
            buf.resize(len as usize, 0);
            continue;
        }
        effect(import, code)?;
        if len as usize > buf.len() {
            return Err(ClientError::Decode(format!(
                "{import}: length past the buffer"
            )));
        }
        buf.truncate(len as usize);
        return Ok(buf);
    }
    Err(ClientError::Import {
        import,
        code: CLIENT_IMPORT_OUTPUT_TOO_SMALL,
    })
}

fn decode<T: Encode<()> + for<'b> Decode<'b, ()>>(bytes: &[u8]) -> Result<T, ClientError> {
    decode_exact(bytes).map_err(|e| ClientError::Decode(e.to_string()))
}

impl ClientCx {
    fn init(&self) -> Result<ClientInit, ClientError> {
        INIT.with(|i| i.borrow().clone())
            .ok_or(ClientError::NotInitialized)
    }

    pub fn addon_id(&self) -> Result<String, ClientError> {
        Ok(self.init()?.addon_id)
    }
    pub fn panel_id(&self) -> Result<String, ClientError> {
        Ok(self.init()?.panel_id)
    }
    pub fn panel_epoch(&self) -> Result<u64, ClientError> {
        Ok(self.init()?.epoch)
    }
    pub fn locale(&self) -> Result<String, ClientError> {
        Ok(self.init()?.locale)
    }

    /// Consumes the single item requested by an addon-app link. Treat its
    /// value as untrusted input and check access before opening the item.
    pub fn take_panel_item(&self) -> Result<Option<String>, ClientError> {
        const PATH: &str = "__ui.__panel_item";
        let item = match self.state_read::<String>(PATH) {
            Ok(item) => item,
            Err(ClientError::Import {
                code: CLIENT_IMPORT_NOT_FOUND,
                ..
            }) => return Ok(None),
            Err(error) => return Err(error),
        };
        self.state_write(&[PatchOp {
            path: crate::ui_v1::state_path(PATH),
            op: crate::ui_v1::PatchOpKind::Delete,
        }])?;
        Ok(Some(item))
    }

    /// The committed value of a dotted state path, decoded as `T`. Values a
    /// handler acts on should come from `EventDetail::state` (taken when the
    /// event happened), not from here (taken now).
    pub fn state_read<T: Encode<()> + for<'b> Decode<'b, ()>>(
        &self,
        dotted: &str,
    ) -> Result<T, ClientError> {
        let path = encode(&crate::ui_v1::state_path(dotted))?;
        let bytes = read("state_read", |o, c, l| unsafe {
            host::state_read(ptr(&path), path.len() as i32, o, c, l)
        })?;
        decode(&bytes)
    }

    /// Writes `__ui`, `__draft` or `__optimistic` paths; anything else is
    /// refused by the host.
    pub fn state_write(&self, ops: &[PatchOp]) -> Result<(), ClientError> {
        let bytes = encode(&ops)?;
        effect("state_write", unsafe {
            host::state_write(ptr(&bytes), bytes.len() as i32)
        })
    }

    /// Selected fields of a committed row, or None when its exact id is
    /// absent. Unlike a text condition, this lookup never folds case or accents.
    pub fn collection_item(
        &self,
        collection: &str,
        id: &str,
        fields: &[&str],
    ) -> Result<Option<Value>, ClientError> {
        let input = item_fields(collection, id, fields)?;
        let bytes = read("collection_item", |o, c, l| unsafe {
            host::collection_item(ptr(&input), input.len() as i32, o, c, l)
        })?;
        decode(&bytes)
    }

    /// The first `limit` (1-256) records of a collection matching `query`.
    pub fn collection_query(
        &self,
        collection: &str,
        query: &CollectionQuery,
        limit: u16,
    ) -> Result<ClientCollectionResult, ClientError> {
        let input = encode(&ClientCollectionQuery {
            collection: collection.to_owned(),
            query: query.clone(),
            limit,
        })?;
        let bytes = read("collection_query", |o, c, l| unsafe {
            host::collection_query(ptr(&input), input.len() as i32, o, c, l)
        })?;
        decode(&bytes)
    }

    /// Sends one UI payload: slot content of client-owned slots, slot
    /// visibility, or a `Toast`/`Focus`/`Scroll`/`Copy` command.
    pub fn render(&self, payload: &UiPayload) -> Result<(), ClientError> {
        // Encode only the five permitted [tag, body] pairs. Linking the full
        // UI encoder pulls the server's panel, collection and batch codecs
        // into every browser module that renders even a single slot.
        let tag = payload.tag().as_u16();
        let bytes = match payload {
            UiPayload::SlotContent(body) => encode(&(tag, body))?,
            UiPayload::SlotClear(body) => encode(&(tag, body))?,
            UiPayload::SlotShow(body) => encode(&(tag, body))?,
            UiPayload::SlotHide(body) => encode(&(tag, body))?,
            UiPayload::Command(body) => encode(&(tag, body))?,
            _ => {
                return Err(ClientError::Import {
                    import: "render",
                    code: CLIENT_IMPORT_REFUSED,
                })
            }
        };
        Self::render_bytes(&bytes)
    }

    fn render_bytes(bytes: &[u8]) -> Result<(), ClientError> {
        effect("render", unsafe {
            host::render(ptr(bytes), bytes.len() as i32)
        })
    }

    /// Renders `fragment` into the client-owned slot `slot_id` of this panel.
    pub fn render_slot(
        &self,
        slot_id: &str,
        fragment: impl Into<SlotFragment>,
    ) -> Result<(), ClientError> {
        let init = self.init()?;
        let body = SlotContent {
            addon_id: init.addon_id,
            panel_id: init.panel_id,
            panel_epoch: init.epoch,
            slot_id: slot_id.to_owned(),
            fragment: fragment.into(),
            state_overlay: None,
        };
        Self::render_bytes(&encode(&(UiTag::SlotContent.as_u16(), body))?)
    }

    /// Empties the client-owned slot `slot_id`.
    pub fn clear_slot(&self, slot_id: &str) -> Result<(), ClientError> {
        let init = self.init()?;
        self.render(&UiPayload::SlotClear(SlotClear {
            addon_id: init.addon_id,
            panel_id: init.panel_id,
            panel_epoch: init.epoch,
            slot_id: slot_id.to_owned(),
        }))
    }

    /// Runs a `Local` handler, or a `Backend` action the panel declared.
    pub fn run_local(&self, handler: &Handler) -> Result<(), ClientError> {
        let bytes = encode(handler)?;
        effect("run_local", unsafe {
            host::run_local(ptr(&bytes), bytes.len() as i32)
        })
    }

    /// The addon's translation of `key` in the panel's locale.
    pub fn i18n(&self, key: &str, args: &CborMap) -> Result<String, ClientError> {
        let args = encode(args)?;
        let bytes = read("i18n", |o, c, l| unsafe {
            host::i18n(
                ptr(key.as_bytes()),
                key.len() as i32,
                ptr(&args),
                args.len() as i32,
                o,
                c,
                l,
            )
        })?;
        String::from_utf8(bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    /// Wall clock of the page, in ms since the Unix epoch.
    pub fn now_ms(&self) -> i64 {
        unsafe { host::now_ms() }
    }

    /// Calendar day in the browser's time zone, as an ISO date.
    pub fn local_date(&self) -> String {
        let d = unsafe { host::local_date() };
        format!("{:04}-{:02}-{:02}", d / 10000, d / 100 % 100, d % 100)
    }

    /// Fills `buf` from the browser's CSPRNG.
    pub fn random_bytes(&self, buf: &mut [u8]) -> Result<(), ClientError> {
        unsafe { fill_random(buf.as_mut_ptr(), buf.len()) }.map_err(|code| ClientError::Import {
            import: "random_bytes",
            code,
        })
    }

    /// Resolves after `ms` (10 ms - 60 s, at most 16 timers at once).
    pub fn sleep(&self, ms: u32) -> Result<Sleep, ClientError> {
        let id = unsafe { host::timer(ms.min(i32::MAX as u32) as i32) };
        let wake_id = issued("timer", id)?;
        executor::track(WakeKey::Timer(wake_id));
        Ok(Sleep {
            wake_id,
            done: false,
        })
    }

    /// Observes a state path (at most 32 at once); dropping the handle stops
    /// observing.
    pub fn watch(&self, dotted: &str) -> Result<Watch, ClientError> {
        let path = encode(&crate::ui_v1::state_path(dotted))?;
        let id = unsafe { host::watch(ptr(&path), path.len() as i32) };
        Watch::register("watch", id)
    }

    /// Observes an item's presence and 1 to 32 fields. Other rows and
    /// unrelated fields never wake the task. Shares the state watch limit.
    pub fn watch_item(
        &self,
        collection: &str,
        id: &str,
        fields: &[&str],
    ) -> Result<Watch, ClientError> {
        let input = item_fields(collection, id, fields)?;
        let id = unsafe { host::watch_item(ptr(&input), input.len() as i32) };
        Watch::register("watch_item", id)
    }
}

/// A positive id from an import that issues one; otherwise its negated code.
fn issued(import: &'static str, rc: i32) -> Result<u32, ClientError> {
    if rc > 0 {
        Ok(rc as u32)
    } else {
        Err(ClientError::Import { import, code: -rc })
    }
}

/// Fills `len` bytes at `dest` from the host, in chunks the import accepts.
/// Takes a raw pointer because getrandom hands over uninitialized memory,
/// over which no `&mut [u8]` may be formed.
///
/// # Safety
/// `dest` must be valid for writes of `len` bytes.
unsafe fn fill_random(dest: *mut u8, len: usize) -> Result<(), i32> {
    let mut done = 0;
    while done < len {
        let chunk = (len - done).min(CLIENT_RANDOM_BYTES_MAX);
        let code = unsafe { host::random_bytes(dest.add(done) as i32, chunk as i32) };
        if code != 0 {
            return Err(code);
        }
        done += chunk;
    }
    Ok(())
}

/// A pending timer; dropping it cancels the timer in the host.
pub struct Sleep {
    wake_id: u32,
    done: bool,
}

impl Future for Sleep {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if executor::take_timer(self.wake_id, cx) {
            self.done = true;
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if executor::untrack(WakeKey::Timer(self.wake_id)) && !self.done {
            unsafe { host::timer_drop(self.wake_id as i32) };
        }
    }
}

/// An observed state path or collection item.
pub struct Watch {
    watch_id: u32,
}

impl Watch {
    fn register(import: &'static str, id: i32) -> Result<Self, ClientError> {
        let watch_id = issued(import, id)?;
        executor::track(WakeKey::Watch(watch_id));
        Ok(Self { watch_id })
    }

    /// Resolves with the number of changes since the last call, at least 1.
    pub fn changed(&mut self) -> Changed<'_> {
        Changed { watch: self }
    }

    /// Run a cancellable read or timer until an input changes. A change
    /// already queued wins over a simultaneously available answer. Dropping
    /// a future does not roll back a server mutation.
    pub async fn until_changed<const N: usize, T>(
        watches: [&mut Self; N],
        task: impl Future<Output = T>,
    ) -> Option<T> {
        let mut changed = std::pin::pin!(Self::changed_any(watches));
        let mut task = std::pin::pin!(task);
        std::future::poll_fn(|cx| {
            if changed.as_mut().poll(cx).is_ready() {
                Poll::Ready(None)
            } else {
                task.as_mut().poll(cx).map(Some)
            }
        })
        .await
    }

    /// Wait for any of the inputs of a derived view. Drain all changes
    /// already queued, so a single commit needs only one new projection.
    pub async fn changed_any<const N: usize>(watches: [&mut Self; N]) {
        const { assert!(N > 0) };
        std::future::poll_fn(|cx| {
            let mut ready = false;
            for watch in &watches {
                ready |= executor::take_watch(watch.watch_id, cx) > 0;
            }
            if ready {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

pub struct Changed<'a> {
    watch: &'a Watch,
}

impl Future for Changed<'_> {
    type Output = u64;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u64> {
        match executor::take_watch(self.watch.watch_id, cx) {
            0 => Poll::Pending,
            n => Poll::Ready(n),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        executor::untrack(WakeKey::Watch(self.watch_id));
        unsafe { host::unwatch(self.watch_id as i32) };
    }
}

/// The reply of one server call; dropping it before the reply tells the
/// host the call was abandoned (the reply then wakes nothing).
struct Reply {
    wake_id: u32,
    done: bool,
}

impl Future for Reply {
    type Output = ServerReplyBody;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<ServerReplyBody> {
        match executor::take_reply(self.wake_id, cx) {
            Some(reply) => {
                self.done = true;
                Poll::Ready(reply)
            }
            None => Poll::Pending,
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if executor::untrack(WakeKey::Reply(self.wake_id)) && !self.done {
            unsafe { host::server_call_drop(self.wake_id as i32) };
        }
    }
}

async fn call<A, T, E>(
    name: &'static str,
    args: &A,
    retry_of: u32,
) -> Result<Result<T, E>, ServerError>
where
    A: Encode<()>,
    T: Encode<()> + for<'b> Decode<'b, ()>,
    E: Encode<()> + for<'b> Decode<'b, ()>,
{
    let args = minicbor::to_vec(args).map_err(|_| ServerError::Protocol)?;
    let rc = unsafe {
        host::server_call(
            ptr(name.as_bytes()),
            name.len() as i32,
            ptr(&args),
            args.len() as i32,
            retry_of as i32,
        )
    };
    if rc <= 0 {
        return Err(ServerError::Refused(-rc));
    }
    let wake_id = rc as u32;
    executor::track(WakeKey::Reply(wake_id));
    let reply = Reply {
        wake_id,
        done: false,
    }
    .await;
    let of = RetryOf { name, wake_id };
    match (reply.outcome, reply.result.as_deref()) {
        (ServerOutcome::Ok, Some(bytes)) => decode_exact::<ServerFnResult<T, E>>(bytes)
            .map(Result::from)
            .map_err(|_| ServerError::Protocol),
        _ => Err(ServerError::from_reply(&reply, of)),
    }
}

/// Calls the server function `name`; what a `#[server]` function becomes in
/// the client build. The host issues the idempotency key of a `mutates`
/// function, never the module.
pub async fn server_call<A, T, E>(name: &'static str, args: &A) -> Result<Result<T, E>, ServerError>
where
    A: Encode<()>,
    T: Encode<()> + for<'b> Decode<'b, ()>,
    E: Encode<()> + for<'b> Decode<'b, ()>,
{
    call(name, args, 0).await
}

/// Repeats a call that ended `Disconnected`, `QueueOverflowed` or
/// `QueueExpired`, with its idempotency key; `args` must be the same bytes,
/// so a mutation runs at most once. The host refuses any other retry.
pub async fn retry<A, T, E>(of: RetryOf, args: &A) -> Result<Result<T, E>, ServerError>
where
    A: Encode<()>,
    T: Encode<()> + for<'b> Decode<'b, ()>,
    E: Encode<()> + for<'b> Decode<'b, ()>,
{
    call(of.name, args, of.wake_id).await
}

/// Body of `tf_cli__<name>`: decodes the `ClientEvent` and admits a run of
/// the handler under its lane.
pub fn dispatch(
    in_ptr: i32,
    in_len: i32,
    name: &'static str,
    lane: ClientLane,
    start: HandlerStart,
) -> i32 {
    let Ok(event) = decode_exact::<ClientEvent>(crate::guest_input(in_ptr, in_len)) else {
        return FN_RC_BAD_INPUT;
    };
    if INIT.with(|i| i.borrow().is_none()) {
        return FN_RC_FAILED;
    }
    let detail = EventDetail {
        params: event.params,
        detail: event.detail,
        state: event.state,
    };
    match executor::admit(name, lane, detail, start) {
        Ok(()) => FN_RC_OK,
        Err(()) => FN_RC_FAILED,
    }
}

/// Logging to the browser console (at most 1 KiB per line, rate-limited by
/// the host).
pub mod log {
    use super::{host, ClientLogLevel, CLIENT_LOG_MAX_BYTES};

    pub(crate) fn write(level: ClientLogLevel, message: &str) {
        let mut end = message.len().min(CLIENT_LOG_MAX_BYTES);
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        let text = &message.as_bytes()[..end];
        unsafe {
            host::log(
                i32::from(level.number()),
                text.as_ptr() as i32,
                text.len() as i32,
            )
        };
    }

    pub fn debug(message: &str) {
        write(ClientLogLevel::Debug, message);
    }
    pub fn info(message: &str) {
        write(ClientLogLevel::Info, message);
    }
    pub fn warn(message: &str) {
        write(ClientLogLevel::Warn, message);
    }
    pub fn error(message: &str) {
        write(ClientLogLevel::Error, message);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tentaflow_client_alloc(len: i32) -> i32 {
    if len <= 0 {
        return 0;
    }
    let layout = std::alloc::Layout::from_size_align(len as usize, 1).expect("byte layout");
    unsafe { std::alloc::alloc(layout) as i32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn tentaflow_client_free(ptr: i32, len: i32) {
    if ptr == 0 || len <= 0 {
        return;
    }
    let layout = std::alloc::Layout::from_size_align(len as usize, 1).expect("byte layout");
    unsafe { std::alloc::dealloc(ptr as *mut u8, layout) };
}

#[unsafe(no_mangle)]
pub extern "C" fn tentaflow_client_init(in_ptr: i32, in_len: i32) -> i32 {
    match decode_exact::<ClientInit>(crate::guest_input(in_ptr, in_len)) {
        Ok(init) => {
            INIT.with(|i| *i.borrow_mut() = Some(init));
            FN_RC_OK
        }
        Err(_) => FN_RC_BAD_INPUT,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tentaflow_client_wake(in_ptr: i32, in_len: i32) -> i32 {
    let Ok(wake) = decode_exact::<ClientWake>(crate::guest_input(in_ptr, in_len)) else {
        return FN_RC_BAD_INPUT;
    };
    match executor::wake_up(wake) {
        Ok(()) => FN_RC_OK,
        Err(()) => FN_RC_FAILED,
    }
}

/// `getrandom` 0.3 / 0.4 custom backend (`--cfg getrandom_backend="custom"`
/// in the client build): dependencies that need randomness draw it from the
/// host. The linker exports this symbol; the client build removes the export.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    unsafe { fill_random(dest, len) }
        .map_err(|code| getrandom::Error::new_custom(code.clamp(1, u16::MAX as i32) as u16))
}

/// The client-build prelude: the macros, the client runtime and the UI
/// catalog fragments a handler renders.
pub mod prelude {
    pub use super::log;
    pub use super::{
        retry, ClientCx, ClientError, EventDetail, RetryOf, ServerError, Sleep, Watch,
    };
    pub use crate::client::ClientHandlerRef;
    pub use crate::{client, server};
    pub use tentaflow_sdk_spec::protocol::control::CborMap;
    pub use tentaflow_sdk_spec::protocol::value::Value;
}
