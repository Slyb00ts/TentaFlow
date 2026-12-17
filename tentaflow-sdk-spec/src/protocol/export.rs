// =============================================================================
// File: protocol/export.rs - inputs of the guest exports `on_request` / `on_event`
// Purpose: CBOR structs Core writes into guest memory before it calls an
// addon's own exports. Tool params and event payloads are free-form content,
// so they stay text-keyed (`CborMap` / `Value`); the reply of `on_request` is
// one free-form `Value`.
// Example: `ToolRequest { tool: "search".into(), params, user_id, idempotency_key: None }`
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::control::CborMap;
use crate::protocol::value::Value;

/// Input of `on_request`. `tool` is a tool name, `ui.<panel>.<action>` for a
/// panel action or `block.<type>` for a flow block (whose params are the flow
/// envelope). `user_id` is the user the call acts for, `system` for a call
/// with no principal. Only a process-driven call carries `idempotency_key`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ToolRequest {
    #[n(0)]
    pub tool: String,
    #[n(1)]
    pub params: CborMap,
    #[n(2)]
    pub user_id: String,
    #[n(3)]
    pub idempotency_key: Option<String>,
}

/// Input of `on_event`: one event the instance subscribed to. `source_addon`
/// is absent for a system event, `source_user` for one no user caused.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct EventDelivery {
    #[n(0)]
    pub event_type: String,
    #[n(1)]
    pub payload: Value,
    #[n(2)]
    pub source_addon: Option<String>,
    #[n(3)]
    pub source_user: Option<String>,
    #[n(4)]
    pub timestamp_ms: i64,
}
