// =============================================================================
// File: addon-sdk/sdk/src/server_fn.rs - runtime of `#[server]` functions
// Purpose: in the server build, the wrappers behind the `tf_srv__<name>` /
// `tf_auth__<name>` exports the `#[server]` macro emits: strict argument
// decoding, the trusted `ServerCx` from `call_context_v1` read before any
// user code, and the reply written into the buffer Core sized to
// `max_reply_bytes`.
// =============================================================================

pub(crate) use tentaflow_sdk_spec::protocol::ui::client_module::decode_exact;

#[cfg(not(feature = "client"))]
pub use server::*;

#[cfg(not(feature = "client"))]
mod server {
    use super::decode_exact;
    use minicbor::{Decode, Encode};
    use tentaflow_sdk_spec::protocol::ui::client_abi::{CallContext, CallContextKind};
    use tentaflow_sdk_spec::protocol::ui::client_module::{
        ServerFnResult, AUTH_REPLAY_ALLOW, AUTH_REPLAY_DENY, FN_RC_BAD_INPUT, FN_RC_FAILED,
        FN_RC_OUTPUT_TOO_SMALL,
    };

    #[link(wasm_import_module = "tentaflow")]
    extern "C" {
        /// ABI: (out_ptr, out_cap, out_len_ptr) -> 0, or
        /// `AbiError::OutputBufferTooSmall` with the required length at
        /// `out_len_ptr`. Matches `host_functions/ui.rs::call_context_v1`.
        fn call_context_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    }

    /// Room for a call context before the host asks for more.
    const CONTEXT_BUFFER: usize = 512;

    /// The trusted context of the server-function call in progress: who
    /// calls, from which panel and epoch. Core fills it from its own stamp;
    /// arguments never carry it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ServerCx {
        context: CallContext,
    }

    impl ServerCx {
        pub fn user_id(&self) -> &str {
            &self.context.user_id
        }
        pub fn panel_id(&self) -> &str {
            &self.context.panel_id
        }
        pub fn panel_epoch(&self) -> u64 {
            self.context.panel_epoch
        }
        /// Locale the panel was opened with; `None` when no open panel matches.
        pub fn locale(&self) -> Option<&str> {
            self.context.locale.as_deref()
        }
        pub fn kind(&self) -> CallContextKind {
            self.context.kind
        }

        /// Reads the context of the current call; `None` outside a stamped
        /// UI call or when the bytes do not decode.
        fn current() -> Option<Self> {
            let mut buf = vec![0u8; CONTEXT_BUFFER];
            for _ in 0..2 {
                let mut len = 0u32;
                let rc = unsafe {
                    call_context_v1(
                        buf.as_mut_ptr() as i32,
                        buf.len() as i32,
                        &mut len as *mut u32 as i32,
                    )
                };
                if rc == crate::AbiError::OutputBufferTooSmall.as_i32() && len as usize > buf.len()
                {
                    buf.resize(len as usize, 0);
                    continue;
                }
                if rc != 0 || len as usize > buf.len() {
                    return None;
                }
                return decode_exact(&buf[..len as usize])
                    .ok()
                    .map(|context| Self { context });
            }
            None
        }
    }

    fn input<'a>(ptr: i32, len: i32, max: u32) -> Option<&'a [u8]> {
        if len < 0 || len as u32 > max {
            return None;
        }
        Some(crate::guest_input(ptr, len))
    }

    /// Body of `tf_srv__<name>`: decodes `A`, reads the call context (it must
    /// be a server call), runs `f` and writes the encoded `Result<T, E>`.
    pub fn run_server_fn<A, T, E>(
        args_ptr: i32,
        args_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
        max_arg_bytes: u32,
        f: fn(&ServerCx, A) -> Result<T, E>,
    ) -> i32
    where
        A: Encode<()> + for<'b> Decode<'b, ()>,
        T: Encode<()>,
        E: Encode<()>,
    {
        let Some(args) =
            input(args_ptr, args_len, max_arg_bytes).and_then(|b| decode_exact(b).ok())
        else {
            return FN_RC_BAD_INPUT;
        };
        let Some(cx) = ServerCx::current().filter(|cx| cx.kind() == CallContextKind::ServerCall)
        else {
            return FN_RC_FAILED;
        };
        let Ok(bytes) = minicbor::to_vec(ServerFnResult::from(f(&cx, args))) else {
            return FN_RC_FAILED;
        };
        match crate::write_response_raw(
            out_ptr as *mut u8,
            out_cap.max(0) as usize,
            out_len_ptr as *mut u8,
            &bytes,
        ) {
            0 => 0,
            _ => FN_RC_OUTPUT_TOO_SMALL,
        }
    }

    /// Body of `tf_auth__<name>`: runs the function's `replay` authorization
    /// for a replayed mutation. Anything but an `Ok` from it refuses.
    pub fn run_auth_replay<A, E>(
        args_ptr: i32,
        args_len: i32,
        max_arg_bytes: u32,
        authorize: fn(&ServerCx, &A) -> Result<(), E>,
    ) -> i32
    where
        A: Encode<()> + for<'b> Decode<'b, ()>,
    {
        let Some(args) =
            input(args_ptr, args_len, max_arg_bytes).and_then(|b| decode_exact::<A>(b).ok())
        else {
            return AUTH_REPLAY_DENY;
        };
        match ServerCx::current().filter(|cx| cx.kind() == CallContextKind::AuthReplay) {
            Some(cx) if authorize(&cx, &args).is_ok() => AUTH_REPLAY_ALLOW,
            _ => AUTH_REPLAY_DENY,
        }
    }
}
