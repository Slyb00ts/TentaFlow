// =============================================================================
// File: protocol/tool.rs - `tool_register` ABI payload
// Purpose: CBOR input of `tool_register`, which publishes one of the addon's
// tools for LLM tool calling. The schemas are free-form JSON Schema documents,
// so they travel as text-keyed `Value`s; Core stores them as JSON and refuses
// one without a JSON form.
// Example: `ToolRegisterInput { name: "ask".into(), parameters, .. }`
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

/// Input of `tool_register`. `name` is the tool id within the addon (not
/// empty); `parameters` is the JSON Schema of its params; `return_schema`
/// optionally describes its result; `keywords` help tool selection.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ToolRegisterInput {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub description: String,
    #[n(2)]
    pub parameters: Value,
    #[n(3)]
    pub return_schema: Option<Value>,
    #[n(4)]
    pub keywords: Vec<String>,
}
