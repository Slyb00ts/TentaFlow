// =============================================================================
// File: addon-sdk/sdk/src/client/mod.rs - the browser side of an addon
// Purpose: `ClientHandlerRef` (both builds: server code declares
// `Handler::Client` with it) and, with feature `client`, the runtime of
// `client.wasm`: the `tentaflow_client` imports (the module imports nothing
// else), `ClientCx` over them, the stubs `#[server]` turns into in this build
// (`server_call`, `retry`), the fixed exports `tentaflow_client_alloc` /
// `_free` / `_init` / `_wake`, `dispatch` behind every `tf_cli__<name>`, and
// the `getrandom` backend that draws from the host's `random_bytes`.
// =============================================================================

use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::bind::StatePath;
use tentaflow_sdk_spec::protocol::ui::handler::Handler;

/// A `#[client]` handler, as server code names it in a declaration. The
/// macro emits one per handler (`const SHOW_CTX: ClientHandlerRef`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientHandlerRef {
    name: &'static str,
}

impl ClientHandlerRef {
    pub const fn new(name: &'static str) -> Self {
        Self { name }
    }

    /// The handler's wire name (export `tf_cli__<name>`).
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// `Handler::Client` running this handler with static `params` and the
    /// `__ui` values of `include_state` taken when the event happens.
    pub fn handler(&self, params: CborMap, include_state: Vec<StatePath>) -> Handler {
        Handler::Client {
            handler: self.name.to_owned(),
            params,
            include_state,
        }
    }
}

mod fragment;
pub use fragment::SlotFragment;

#[cfg(feature = "client")]
mod executor;
#[cfg(feature = "client")]
mod runtime;

#[cfg(feature = "client")]
pub use executor::ClientLane;
#[cfg(feature = "client")]
pub use runtime::*;
