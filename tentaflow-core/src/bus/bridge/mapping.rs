// =============================================================================
// File: bus/bridge/mapping.rs - what a bridge carries across, and the rules
//       that keep it from looping
// =============================================================================
// PLAN-M5-MOSTKI sections 3.1 and 3.3. A bridge moves bytes, a key and
// headers; the only computation is a CEL expression (`flow_engine::expr`, the
// engine of a topic's `idempotency_key`) for the key, the destination and extra
// headers, over `{payload, key, headers, topic, partition, offset}`.
//
// Names on the external side: `tf-msg-id` (dedup key for the receiver),
// `tf-bridge-origin` and `tf-hops` (loop guard). They are dashed on purpose:
// the engine strips every incoming `tf.` header, and these must survive a trip
// through a topic.
// =============================================================================

use std::collections::{BTreeMap, HashMap};

use bytes::Bytes;
use serde_json::{Map, Value};

use crate::bus::{correlation, FetchedRecordMeta, PublishRecord, CONTENT_TYPE_HEADER};
use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::expr;

use super::driver::{InMessage, OutMessage};

pub const MSG_ID_HEADER: &str = "tf-msg-id";
pub const ORIGIN_HEADER: &str = "tf-bridge-origin";
pub const HOPS_HEADER: &str = "tf-hops";
pub const DEFAULT_HOPS_MAX: u32 = 3;
/// Prefix of an external header whose name starts with `tf`.
pub const EXTERNAL_PREFIX: &str = "ext.";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("mapping: {0}")]
pub struct MapError(pub String);

fn bad(msg: impl Into<String>) -> MapError {
    MapError(msg.into())
}

// ---------------------------------------------------------------------------
// Settings of a route
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRule {
    /// The record's key (out) / the external key (in).
    Record,
    None,
    Cel(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeaderCopy {
    All,
    Allow(Vec<String>),
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectChoice {
    Quarantine,
    Drop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMapping {
    pub key: KeyRule,
    pub headers: HeaderCopy,
    pub extra_headers: Vec<(String, String)>,
    pub destination: Option<String>,
    pub fixed_content_type: Option<String>,
    pub include_provenance: bool,
    pub hops_max: u32,
    pub allow_echo: bool,
    pub on_reject: RejectChoice,
}

impl Default for RouteMapping {
    fn default() -> Self {
        Self {
            key: KeyRule::Record,
            headers: HeaderCopy::All,
            extra_headers: Vec::new(),
            destination: None,
            fixed_content_type: None,
            include_provenance: false,
            hops_max: DEFAULT_HOPS_MAX,
            allow_echo: false,
            on_reject: RejectChoice::Quarantine,
        }
    }
}

fn cel_of(value: &Value, what: &str) -> Result<String, MapError> {
    let text = match value {
        Value::Object(o) => o.get("cel").and_then(Value::as_str),
        _ => None,
    }
    .ok_or_else(|| bad(format!("{what} must be {{\"cel\": \"<expression>\"}}")))?;
    expr::validate_syntax(text, None)
        .map_err(|e| bad(format!("{what} is not a valid CEL expression: {}", e.cause)))?;
    Ok(text.to_string())
}

impl RouteMapping {
    /// Parses the `mapping`, `loop_guard` and `on_reject` of a route and
    /// checks every CEL expression for syntax (a runtime failure of one is a
    /// per-message error, never a panic).
    pub fn parse(mapping: &Value, loop_guard: &Value, on_reject: &Value) -> Result<Self, MapError> {
        let mut out = Self::default();
        let empty = Map::new();
        let mapping = match mapping {
            Value::Null => &empty,
            Value::Object(o) => o,
            _ => return Err(bad("mapping must be an object")),
        };
        match mapping.get("key") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if s == "record_key" => out.key = KeyRule::Record,
            Some(Value::String(s)) if s == "none" => out.key = KeyRule::None,
            Some(other) => out.key = KeyRule::Cel(cel_of(other, "mapping.key")?),
        }
        if let Some(destination) = mapping.get("destination").filter(|v| !v.is_null()) {
            out.destination = Some(cel_of(destination, "mapping.destination")?);
        }
        match mapping.get("headers") {
            None | Some(Value::Null) => {}
            Some(Value::Object(h)) => {
                match h.get("copy") {
                    None | Some(Value::Null) => {}
                    Some(Value::String(s)) if s == "all" => out.headers = HeaderCopy::All,
                    Some(Value::String(s)) if s == "none" => out.headers = HeaderCopy::None,
                    Some(Value::Array(names)) => {
                        out.headers = HeaderCopy::Allow(
                            names
                                .iter()
                                .map(|n| {
                                    n.as_str()
                                        .map(str::to_string)
                                        .ok_or_else(|| bad("header allow-list holds a non-string"))
                                })
                                .collect::<Result<_, _>>()?,
                        )
                    }
                    Some(_) => return Err(bad("mapping.headers.copy is not all|none|[names]")),
                }
                if let Some(Value::Object(extra)) = h.get("extra") {
                    for (name, value) in extra {
                        if name.is_empty() {
                            return Err(bad("an extra header has no name"));
                        }
                        if is_reserved_extra_header(name) {
                            return Err(bad(format!("extra header '{name}' is reserved")));
                        }
                        out.extra_headers
                            .push((name.clone(), cel_of(value, "mapping.headers.extra")?));
                    }
                }
            }
            Some(_) => return Err(bad("mapping.headers must be an object")),
        }
        match mapping.get("content_type") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if s == "from_topic" => {}
            Some(Value::Object(o)) => {
                out.fixed_content_type = o.get("fixed").and_then(Value::as_str).map(str::to_string)
            }
            Some(_) => return Err(bad("mapping.content_type is not from_topic|{fixed}")),
        }
        out.include_provenance = mapping
            .get("include_provenance")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Value::Object(guard) = loop_guard {
            if let Some(max) = guard.get("hops_max") {
                out.hops_max = max
                    .as_u64()
                    .filter(|m| (1..=32).contains(m))
                    .ok_or_else(|| bad("loop_guard.hops_max must be 1..32"))?
                    as u32;
            }
            out.allow_echo = guard
                .get("allow_echo")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        }
        match on_reject {
            Value::Null => {}
            Value::String(s) if s == "quarantine" => {}
            Value::String(s) if s == "drop" => out.on_reject = RejectChoice::Drop,
            _ => return Err(bad("on_reject must be quarantine|drop")),
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// CEL
// ---------------------------------------------------------------------------

/// The scope of an expression.
pub struct Scope<'a, K: AsRef<[u8]>> {
    pub payload: &'a [u8],
    pub key: Option<&'a [u8]>,
    /// Header names are text (`String`, or the raw `Bytes` of a fetched
    /// record: a name that is not UTF-8 is left out of the expression's view).
    pub headers: &'a [(K, Bytes)],
    pub topic: &'a str,
    pub partition: u32,
    pub offset: u64,
}

fn eval<K: AsRef<[u8]>>(expression: &str, scope: &Scope<'_, K>) -> Result<Value, MapError> {
    let payload = serde_json::from_slice::<Value>(scope.payload)
        .map(FlowValue::Json)
        .unwrap_or_else(|_| FlowValue::Text(String::from_utf8_lossy(scope.payload).into_owned()));
    let key = match scope.key {
        Some(k) => Value::String(String::from_utf8_lossy(k).into_owned()),
        None => Value::Null,
    };
    let headers = Value::Object(
        scope
            .headers
            .iter()
            .filter_map(|(k, v)| {
                let name = std::str::from_utf8(k.as_ref()).ok()?;
                Some((
                    name.to_string(),
                    Value::String(String::from_utf8_lossy(v).into_owned()),
                ))
            })
            .collect(),
    );
    let vars = BTreeMap::new();
    let artifacts = HashMap::new();
    let meta = BTreeMap::new();
    let extras: [(&str, Value); 5] = [
        ("key", key),
        ("headers", headers),
        ("topic", Value::String(scope.topic.to_string())),
        ("partition", Value::from(scope.partition)),
        ("offset", Value::from(scope.offset)),
    ];
    let expr_scope = expr::ExprScope {
        vars: &vars,
        payload: &payload,
        artifacts: &artifacts,
        meta: &meta,
        extras: &extras,
    };
    // The interpreter's own message can quote the operands it choked on, which
    // are payload values (patient data); it never leaves this function. The
    // error names the expression (the admin's own text) and the kind of
    // failure, and that is all.
    expr::evaluate(expression, &expr_scope, None).map_err(|e| {
        let kind = match e.kind {
            expr::ExprErrorKind::Configuration => "configuration",
            expr::ExprErrorKind::Evaluation => "evaluation",
            expr::ExprErrorKind::Infrastructure => "infrastructure",
        };
        let shown: String = expression.chars().take(80).collect();
        bad(format!("expression '{shown}' failed ({kind} error)"))
    })
}

/// A CEL result as text: a string or a number. Anything else (null, bool,
/// object) is an error, like a dedup key (a missing field would otherwise
/// become the same key for every message).
fn eval_text<K: AsRef<[u8]>>(expression: &str, scope: &Scope<'_, K>) -> Result<String, MapError> {
    match eval(expression, scope)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        other => Err(bad(format!(
            "expression gave {}, a string or a number is needed",
            match other {
                Value::Null => "null",
                Value::Bool(_) => "a boolean",
                Value::Array(_) => "an array",
                _ => "an object",
            }
        ))),
    }
}

// ---------------------------------------------------------------------------
// Identity of a bridge on the wire
// ---------------------------------------------------------------------------

/// The short names a bridge puts in `tf-msg-id` and `tf-bridge-origin`.
#[derive(Debug, Clone)]
pub struct WireIdentity {
    /// The 8 hex digits of the instance id.
    pub instance8: String,
    pub bridge8: String,
    /// `<instance8>.<bridge8>`, made once: every out message carries it.
    origin: Bytes,
}

impl WireIdentity {
    pub fn new(instance_id: &str, bridge_id: &str) -> Self {
        let instance8: String = instance_id
            .rsplit('-')
            .next()
            .unwrap_or(instance_id)
            .chars()
            .take(8)
            .collect();
        let bridge8: String = bridge_id.chars().take(8).collect();
        let origin = Bytes::from(format!("{instance8}.{bridge8}"));
        Self {
            instance8,
            bridge8,
            origin,
        }
    }

    pub fn origin(&self) -> String {
        String::from_utf8_lossy(&self.origin).into_owned()
    }
}

fn header_text<'a, K: AsRef<[u8]>>(headers: &'a [(K, Bytes)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.as_ref().eq_ignore_ascii_case(name.as_bytes()))
        .and_then(|(_, v)| std::str::from_utf8(v).ok())
}

fn hops_of<K: AsRef<[u8]>>(headers: &[(K, Bytes)]) -> u32 {
    header_text(headers, HOPS_HEADER)
        .and_then(|h| h.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// What the loop guard decides about a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopVerdict {
    Pass,
    /// It came from this very bridge (`tf-bridge-origin` is ours).
    Echo,
    /// It has crossed `hops_max` bridges already.
    TooManyHops,
}

pub fn loop_verdict<K: AsRef<[u8]>>(
    headers: &[(K, Bytes)],
    identity: &WireIdentity,
    mapping: &RouteMapping,
) -> LoopVerdict {
    if hops_of(headers) >= mapping.hops_max {
        return LoopVerdict::TooManyHops;
    }
    if !mapping.allow_echo
        && headers
            .iter()
            .find(|(k, _)| k.as_ref().eq_ignore_ascii_case(ORIGIN_HEADER.as_bytes()))
            .is_some_and(|(_, v)| v.as_ref() == identity.origin.as_ref())
    {
        return LoopVerdict::Echo;
    }
    LoopVerdict::Pass
}

// ---------------------------------------------------------------------------
// Out: a fetched record to an external message
// ---------------------------------------------------------------------------

/// The text of a hop count; the usual small counts are not allocated.
fn hops_value(hops: u32) -> Bytes {
    const SMALL: [&str; 9] = ["0", "1", "2", "3", "4", "5", "6", "7", "8"];
    match SMALL.get(hops as usize) {
        Some(text) => Bytes::from_static(text.as_bytes()),
        None => Bytes::from(hops.to_string()),
    }
}

fn is_managed(name: &str) -> bool {
    [MSG_ID_HEADER, ORIGIN_HEADER, HOPS_HEADER]
        .iter()
        .any(|m| name.eq_ignore_ascii_case(m))
}

/// The header names a route's `headers.extra` may not set: the ones the bridge
/// writes itself (message id, origin and hop count of the loop guard), and the
/// `tf.` provenance of the record.
pub fn is_reserved_extra_header(name: &str) -> bool {
    is_managed(name) || name.starts_with("tf.")
}

pub fn map_out(
    record: &FetchedRecordMeta,
    identity: &WireIdentity,
    mapping: &RouteMapping,
) -> Result<OutMessage, MapError> {
    // The headers stay the raw `Bytes` of the fetch: a name that is not UTF-8
    // is skipped where it is looked at, so no per-record copy of the headers
    // is made for the loop guard, the copy rules and the hop count.
    let all_headers = &record.headers;
    let scope = Scope {
        payload: &record.payload,
        key: record.key.as_deref(),
        headers: all_headers,
        topic: &record.topic,
        partition: record.partition,
        offset: record.offset,
    };

    let key = match &mapping.key {
        KeyRule::Record => record.key.clone(),
        KeyRule::None => None,
        KeyRule::Cel(expression) => Some(Bytes::from(eval_text(expression, &scope)?)),
    };
    let destination = mapping
        .destination
        .as_deref()
        .map(|d| eval_text(d, &scope))
        .transpose()?;

    let mut headers: Vec<(String, Bytes)> = Vec::with_capacity(all_headers.len() + 3);
    for (raw_name, value) in all_headers {
        let Ok(name) = std::str::from_utf8(raw_name) else {
            continue;
        };
        if is_managed(name) {
            continue;
        }
        if name.starts_with("tf.") && !mapping.include_provenance {
            continue;
        }
        let copy = match &mapping.headers {
            HeaderCopy::All => true,
            HeaderCopy::None => false,
            HeaderCopy::Allow(names) => names.iter().any(|n| n.eq_ignore_ascii_case(name)),
        };
        if copy || (mapping.include_provenance && name.starts_with("tf.")) {
            headers.push((name.to_string(), value.clone()));
        }
    }
    for (name, expression) in &mapping.extra_headers {
        headers.push((name.clone(), Bytes::from(eval_text(expression, &scope)?)));
    }

    let msg_id = format!(
        "{}/{}/{}/{}",
        identity.instance8, record.topic, record.partition, record.offset
    );
    headers.push((
        MSG_ID_HEADER.to_string(),
        Bytes::copy_from_slice(msg_id.as_bytes()),
    ));
    headers.push((ORIGIN_HEADER.to_string(), identity.origin.clone()));
    headers.push((
        HOPS_HEADER.to_string(),
        hops_value(hops_of(all_headers).saturating_add(1)),
    ));

    let content_type = mapping
        .fixed_content_type
        .clone()
        .or_else(|| header_text(all_headers, CONTENT_TYPE_HEADER).map(str::to_string));
    Ok(OutMessage {
        destination,
        key,
        partition: i32::try_from(record.partition).unwrap_or(i32::MAX),
        headers,
        payload: record.payload.clone(),
        content_type,
        correlation_id: correlation::from_fetched_headers(&record.headers),
        msg_id,
        prebuilt: None,
        record: None,
    })
}

// ---------------------------------------------------------------------------
// In: an external message to a record
// ---------------------------------------------------------------------------

/// The result of mapping one received message.
#[derive(Debug)]
pub enum InMapped {
    Publish(PublishRecord),
    /// The loop guard dropped it; the caller acknowledges and counts it.
    Loop(LoopVerdict),
}

pub fn map_in(
    message: &InMessage,
    topic: &str,
    identity: &WireIdentity,
    mapping: &RouteMapping,
    now_ms: i64,
) -> Result<InMapped, MapError> {
    let verdict = loop_verdict(&message.headers, identity, mapping);
    if verdict != LoopVerdict::Pass {
        return Ok(InMapped::Loop(verdict));
    }
    let scope = Scope {
        payload: &message.payload,
        key: message.key.as_deref(),
        headers: &message.headers,
        topic,
        partition: 0,
        offset: 0,
    };
    let key = match &mapping.key {
        KeyRule::Record => message.key.clone(),
        KeyRule::None => None,
        KeyRule::Cel(expression) => Some(Bytes::from(eval_text(expression, &scope)?)),
    };

    let mut headers: Vec<(String, Bytes)> = Vec::new();
    for (name, value) in &message.headers {
        if is_managed(name) {
            continue;
        }
        let copy = match &mapping.headers {
            HeaderCopy::All => true,
            HeaderCopy::None => false,
            HeaderCopy::Allow(names) => names.iter().any(|n| n.eq_ignore_ascii_case(name)),
        };
        if !copy {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("tf") {
            headers.push((format!("{EXTERNAL_PREFIX}{name}"), value.clone()));
        } else {
            headers.push((name.clone(), value.clone()));
        }
    }
    for (name, expression) in &mapping.extra_headers {
        if is_managed(name) || name.to_ascii_lowercase().starts_with("tf") {
            return Err(bad(format!("header '{name}' is reserved")));
        }
        headers.push((name.clone(), Bytes::from(eval_text(expression, &scope)?)));
    }
    headers.push((
        format!("{EXTERNAL_PREFIX}source"),
        Bytes::from(message.source.clone()),
    ));
    headers.push((
        format!("{EXTERNAL_PREFIX}src_id"),
        Bytes::from(message.src_id.clone()),
    ));
    // The count keeps running through a chain of bridges.
    let hops = hops_of(&message.headers);
    if hops > 0 {
        headers.push((HOPS_HEADER.to_string(), Bytes::from(hops.to_string())));
    }
    if let Some(id) = message
        .correlation_id
        .as_deref()
        .filter(|id| correlation::validate(id))
    {
        headers.push((
            tentaflow_protocol::bus::CORRELATION_ID_HEADER.to_string(),
            Bytes::from(id.to_string()),
        ));
    }
    Ok(InMapped::Publish(PublishRecord {
        key,
        headers,
        payload: message.payload.clone(),
        timestamp_ms: now_ms,
        schema_id: 0,
        seq: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::bridge::driver::AckToken;
    use serde_json::json;

    fn identity() -> WireIdentity {
        WireIdentity::new("tentabus-0a1b2c3d", "915d69e7-aaaa-bbbb-cccc-000000000000")
    }

    fn record(headers: Vec<(Bytes, Bytes)>) -> FetchedRecordMeta {
        FetchedRecordMeta {
            topic: "results".to_string(),
            partition: 2,
            offset: 41,
            timestamp_ms: 1,
            key: Some(Bytes::from_static(b"k1")),
            headers,
            payload: Bytes::from_static(br#"{"patient":"p-7","n":3}"#),
            schema_id: 0,
        }
    }

    fn parse(mapping: Value) -> RouteMapping {
        RouteMapping::parse(&mapping, &Value::Null, &Value::Null).unwrap()
    }

    #[test]
    fn out_carries_the_tentabus_partition_of_the_record() {
        let msg = map_out(&record(vec![]), &identity(), &RouteMapping::default()).unwrap();
        assert_eq!(msg.partition, 2);
    }

    #[test]
    fn an_evaluation_error_never_quotes_payload_values() {
        // Adding a string to a number makes the interpreter quote both
        // operands in its own message.
        let mut rec = record(vec![]);
        rec.payload = Bytes::from_static(br#"{"patient":"Jan-Kowalski-PESEL-44051401359","n":3}"#);
        let mapping = parse(json!({ "key": { "cel": "payload.patient + payload.n" } }));
        let text = map_out(&rec, &identity(), &mapping)
            .unwrap_err()
            .to_string();
        assert!(text.contains("failed"), "{text}");
        assert!(!text.contains("PESEL"), "{text}");
        assert!(!text.contains("Kowalski"), "{text}");
    }

    #[test]
    fn a_message_without_the_field_of_the_key_is_an_error() {
        let mut rec = record(vec![]);
        let mapping = parse(json!({ "key": { "cel": "payload.patient == '' ? 'none' : 'known'" } }));
        for payload in ["MSH|^~", "[1]", "null"] {
            rec.payload = Bytes::from_static(payload.as_bytes());
            assert!(map_out(&rec, &identity(), &mapping).is_err(), "{payload}");
        }
    }

    fn external(headers: Vec<(&str, &str)>) -> InMessage {
        InMessage {
            source: "mqtt://broker/lab/results".to_string(),
            src_id: "lab/results#17".to_string(),
            key: None,
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_string(), Bytes::from(v.to_string())))
                .collect(),
            payload: Bytes::from_static(b"{}"),
            correlation_id: Some("corr-1".to_string()),
            stream: None,
            token: AckToken(1),
        }
    }

    fn mapped(msg: &InMessage, mapping: &RouteMapping) -> PublishRecord {
        match map_in(msg, "results", &identity(), mapping, 5).unwrap() {
            InMapped::Publish(r) => r,
            InMapped::Loop(v) => panic!("dropped: {v:?}"),
        }
    }

    fn rheader<'a>(r: &'a PublishRecord, name: &str) -> Option<&'a str> {
        r.headers
            .iter()
            .find(|(k, _)| k == name)
            .and_then(|(_, v)| std::str::from_utf8(v).ok())
    }

    #[test]
    fn in_prefixes_foreign_tf_names_and_adds_the_source() {
        let msg = external(vec![("tf.actor", "forged"), ("TF-x", "1"), ("plain", "2")]);
        let r = mapped(&msg, &RouteMapping::default());
        assert_eq!(rheader(&r, "ext.tf.actor"), Some("forged"));
        assert_eq!(rheader(&r, "ext.TF-x"), Some("1"));
        assert_eq!(rheader(&r, "plain"), Some("2"));
        assert!(rheader(&r, "tf.actor").is_none());
        assert_eq!(rheader(&r, "ext.source"), Some("mqtt://broker/lab/results"));
        assert_eq!(rheader(&r, "ext.src_id"), Some("lab/results#17"));
        assert_eq!(rheader(&r, "correlation-id"), Some("corr-1"));
    }

    #[test]
    fn the_loop_guard_catches_an_echo_and_too_many_hops() {
        let echo = external(vec![
            ("tf-bridge-origin", "0a1b2c3d.915d69e7"),
            ("tf-hops", "1"),
        ]);
        assert!(matches!(
            map_in(&echo, "t", &identity(), &RouteMapping::default(), 0).unwrap(),
            InMapped::Loop(LoopVerdict::Echo)
        ));
        let other = external(vec![
            ("tf-bridge-origin", "ffffffff.00000000"),
            ("tf-hops", "2"),
        ]);
        assert!(matches!(
            map_in(&other, "t", &identity(), &RouteMapping::default(), 0).unwrap(),
            InMapped::Publish(_)
        ));
        let far = external(vec![
            ("tf-bridge-origin", "ffffffff.00000000"),
            ("tf-hops", "3"),
        ]);
        assert!(matches!(
            map_in(&far, "t", &identity(), &RouteMapping::default(), 0).unwrap(),
            InMapped::Loop(LoopVerdict::TooManyHops)
        ));
        // allow_echo lifts only the origin check.
        let allow = RouteMapping {
            allow_echo: true,
            ..RouteMapping::default()
        };
        assert!(matches!(
            map_in(&echo, "t", &identity(), &allow, 0).unwrap(),
            InMapped::Publish(_)
        ));
        assert!(matches!(
            map_in(&far, "t", &identity(), &allow, 0).unwrap(),
            InMapped::Loop(LoopVerdict::TooManyHops)
        ));
    }
}
