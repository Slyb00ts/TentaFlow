// =============================================================================
// File: protocol/events.rs - `event_publish` / `event_subscribe` ABI payloads
// Purpose: CBOR inputs of the event bus host functions. The event type is the
// routing key; the payload and the subscription filter are free-form content,
// so they stay text-keyed `Value`s (an event has no schema Core could pin).
// Also the level of `ui_notify`, which Core publishes as a `ui.notification`.
// Example: `EventPublishInput { event_type: "go2.estop".into(), payload }`
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

wire_enum! {
    /// Level of a user notification, the `level` argument of `ui_notify`
    /// (passed as its number in an `i32`).
    pub enum NotifyLevel {
        Info = 0 => "info",
        Success = 1 => "success",
        Warning = 2 => "warning",
        Error = 3 => "error",
    }
}

/// Input of `event_publish`. An event without data carries `Value::Null`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct EventPublishInput {
    #[n(0)]
    pub event_type: String,
    #[n(1)]
    pub payload: Value,
}

/// Input of `event_subscribe`. `event_type` may end in `*` (prefix match) or
/// be `*` alone.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct EventSubscribeInput {
    #[n(0)]
    pub event_type: String,
    #[n(1)]
    pub filter: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same line as `event_publish_input` in
    // tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt.
    const EVENT_PUBLISH_GOLDEN: &str =
        "a2006d676f322e74656c656d6574727901a2667274745f6d73182a6b626174746572795f706374fb4055e00000000000";

    /// The C# SDK writes this input by hand around its own `Value` encoder.
    #[test]
    fn event_publish_input_matches_the_dotnet_golden() {
        let input = EventPublishInput {
            event_type: "go2.telemetry".into(),
            payload: Value::Map(vec![
                (Value::Text("rtt_ms".into()), Value::U64(42)),
                (Value::Text("battery_pct".into()), Value::F64(87.5)),
            ]),
        };
        let bytes = minicbor::to_vec(&input).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, EVENT_PUBLISH_GOLDEN);
    }
}
