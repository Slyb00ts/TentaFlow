// =============================================================================
// Plik: flow_engine/node_adapters/condition.rs
// Opis: ConditionNodeAdapter - decyzja prawda/fałsz nad envelope z inputs[0]
//       (single-input hard rule, bez cross-node lookupu). Źródło decyzji:
//       `config.expression` (CEL bool nad envelope, §3.12) albo reguła
//       field/operator/value. Wynik trafia do envelope.meta["condition_result"];
//       executor routuje krawędzie po `from_port == "true" | "false"`
//       (skip-semantyka §3.11 A).
// =============================================================================

use std::cmp::Ordering;
use std::collections::HashSet;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use regex::Regex;
use serde_json::Value;

use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate_bool, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub struct ConditionNodeAdapter;

impl ConditionNodeAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ConditionNodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl NodeAdapter for ConditionNodeAdapter {
    fn node_type(&self) -> &str {
        "condition"
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        vec![
            PortSpec::new("true", FlowDataType::Any),
            PortSpec::new("false", FlowDataType::Any),
        ]
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        _ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("condition node requires exactly 1 input edge"))?;

        // Two decision sources: a CEL bool over the envelope when the author
        // wrote one, otherwise the field/operator/value rule. The chosen source
        // writes the bool into `decision.result`, which `active_output_ports`
        // reads back for gating.
        let decision = if let Some(expr) = node
            .config
            .get("expression")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            let extras: [(&str, Value); 0] = [];
            let scope = ExprScope {
                vars: &input.envelope.variables,
                payload: &input.envelope.payload,
                artifacts: &input.envelope.artifacts,
                meta: &input.envelope.meta,
                extras: &extras,
            };
            let result = evaluate_bool(expr, &scope, None)
                .map_err(|e| anyhow!("condition node '{}': {e}", node.id))?;
            serde_json::json!({ "expression": expr, "result": result })
        } else {
            let (operator, rule) = operator_of(&node.config)
                .and_then(|operator| Ok((operator, Rule::parse(operator, &node.config)?)))
                .map_err(|e| anyhow!("condition node '{}': {e}", node.id))?;
            let field = config_text(&node.config, "field").trim();
            if field.is_empty() {
                return Err(anyhow!("condition node '{}': no field selected", node.id));
            }
            let result = rule.accepts(&resolve_field_value(field, &input.envelope));
            serde_json::json!({
                "field": field,
                "operator": operator,
                "result": result,
            })
        };

        // Passthrough envelope, ale dopisujemy decision do meta. `condition_result`
        // zostaje dla downstream odczytów (back-compat), ale faktyczne bramkowanie
        // robi teraz `active_output_ports` - executor pomija gałąź nieaktywnego
        // portu zamiast wykonywać obie.
        let mut out = (*input.envelope).clone();
        out.meta.insert("condition_result".into(), decision);
        Ok(out)
    }

    /// Bramkowanie (§3.11 A): aktywuje dokładnie jeden port wyjściowy. Wynik
    /// czytamy z `meta.condition_result.result` zapisanego w `execute` - jedno
    /// źródło prawdy, brak ponownej ewaluacji warunku. Brak wpisu (np. wynik
    /// przepuszczony przez inny adapter) traktujemy jako `false`, więc gałąź
    /// `true` jest bramkowana zachowawczo.
    fn active_output_ports(
        &self,
        _node: &FlowNode,
        result: &FlowEnvelope,
    ) -> Option<HashSet<String>> {
        let decided = result
            .meta
            .get("condition_result")
            .and_then(|v| v.get("result"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let port = if decided { "true" } else { "false" };
        Some(HashSet::from([port.to_string()]))
    }
}

/// Reads the value `field` names. An artifact or meta entry called exactly
/// that wins, so a rule such as `rerank_top_score` keeps its meaning; after
/// those come the roots an expression uses: `payload`, `vars`, `meta`,
/// `artifacts`. `input` is the whole message. A missing value is `Null`.
fn resolve_field_value(field: &str, envelope: &FlowEnvelope) -> Value {
    if field == "input" {
        return flow_value_to_json(&envelope.payload);
    }
    // `items[0].name` and `items.0.name` name the same value.
    let field = field.replace('[', ".").replace(']', "");
    let (head, path) = split_head(&field);
    if let Some(artifact) = envelope.artifacts.get(head) {
        return value_at(&flow_value_to_json(artifact), path);
    }
    if let Some(entry) = envelope.meta.get(head) {
        return value_at(entry, path);
    }
    match (head, path) {
        ("payload", path) => match flow_value_to_json(&envelope.payload) {
            // Plain text has no fields; its text is the only thing to read. A
            // text from TentaBus arrives as a JSON string.
            text @ Value::String(_) if path == Some("text") => text,
            payload => value_at(&payload, path),
        },
        ("vars" | "artifacts" | "meta", Some(path)) => {
            let (name, rest) = split_head(path);
            let entry = match head {
                "vars" => envelope.variables.get(name).map(flow_value_to_json),
                "artifacts" => envelope.artifacts.get(name).map(flow_value_to_json),
                _ => envelope.meta.get(name).cloned(),
            };
            entry.map_or(Value::Null, |entry| value_at(&entry, rest))
        }
        _ => Value::Null,
    }
}

fn split_head(path: &str) -> (&str, Option<&str>) {
    match path.split_once('.') {
        Some((head, rest)) => (head, Some(rest)),
        None => (path, None),
    }
}

/// Konwersja FlowValue → serde_json::Value używana wyłącznie przez condition.
/// FlowValue ma adjacently-tagged serde (`{"kind": ..., "data": ...}`), co
/// rozsadza Json path adapters; tu wyciągamy "naturalną" reprezentację:
/// Text → String, Json → wewnętrzny Value, Embedding → Array<f64>, blob-y →
/// objekt z metadanymi (mime/size/sha) bez bytów.
fn flow_value_to_json(v: &FlowValue) -> Value {
    match v {
        FlowValue::Empty => Value::Null,
        FlowValue::Text(t) => Value::String(t.clone()),
        FlowValue::Json(j) => j.clone(),
        FlowValue::Embedding(vec) => {
            Value::Array(vec.iter().map(|f| serde_json::json!(*f)).collect())
        }
        FlowValue::Audio {
            blob_ref,
            mime,
            sample_rate,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "sample_rate": sample_rate,
        }),
        FlowValue::Image {
            blob_ref,
            mime,
            dims,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "dims": dims,
        }),
        FlowValue::Video {
            blob_ref,
            mime,
            duration_ms,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "duration_ms": duration_ms,
        }),
        FlowValue::Other {
            blob_ref,
            mime,
            filename,
        } => serde_json::json!({
            "blob_id": blob_ref.id,
            "size_bytes": blob_ref.size_bytes,
            "sha256": blob_ref.sha256,
            "mime": mime,
            "filename": filename,
        }),
    }
}

fn value_at(value: &Value, path: Option<&str>) -> Value {
    match path {
        Some(path) => find_path(value, path).cloned().unwrap_or(Value::Null),
        None => value.clone(),
    }
}

/// Follows a dotted path. A key may contain dots itself (`kod.icd`, a header
/// such as `x.source`), so every split of the path is tried.
fn find_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(path).or_else(|| {
            path.match_indices('.')
                .find_map(|(at, _)| find_path(map.get(&path[..at])?, &path[at + 1..]))
        }),
        Value::Array(items) => {
            let (index, rest) = split_head(path);
            let item = items.get(index.parse::<usize>().ok()?)?;
            rest.map_or(Some(item), |rest| find_path(item, rest))
        }
        _ => None,
    }
}

/// Why a field/operator/value rule cannot be used. The save path shows these
/// to the author; a stored rule that never could decide stops the run.
#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error(
        "unknown operator '{0}'; use equals, not_equals, contains, not_contains, starts_with, \
         matches, gt, gte, lt, lte, is_empty, is_not_empty, exists or not_exists"
    )]
    UnknownOperator(String),
    #[error("'{pattern}' is not a valid pattern: {detail}")]
    InvalidPattern { pattern: String, detail: String },
    #[error("operator '{operator}' needs a value to compare with")]
    MissingValue { operator: String },
    #[error("operator '{operator}' compares numbers or dates, and '{value}' is neither")]
    NotComparable { operator: String, value: String },
}

/// One parsed `operator` + `value` pair.
enum Rule {
    Equals(Value),
    NotEquals(Value),
    Contains(Value),
    NotContains(Value),
    StartsWith(String),
    Matches(Regex),
    Ordered(fn(Ordering) -> bool, Comparable),
    Exists,
    NotExists,
    Empty,
    NotEmpty,
}

impl Rule {
    fn parse(operator: &str, config: &Value) -> Result<Self, RuleError> {
        let value = || config.get("value").cloned().unwrap_or(Value::Null);
        // Every text contains and starts with an empty one, so comparing with
        // none would let everything through.
        let given = || {
            let value = value();
            if value.is_null() || value == "" {
                return Err(RuleError::MissingValue {
                    operator: operator.to_string(),
                });
            }
            Ok(value)
        };
        let ordered = |accepts: fn(Ordering) -> bool| {
            let value = value();
            let text = text_of(&value).unwrap_or_default();
            if text.trim().is_empty() {
                return Err(RuleError::MissingValue {
                    operator: operator.to_string(),
                });
            }
            Comparable::read(&value)
                .map(|bound| Rule::Ordered(accepts, bound))
                .ok_or(RuleError::NotComparable {
                    operator: operator.to_string(),
                    value: text,
                })
        };
        Ok(match operator {
            "equals" | "eq" | "==" => Rule::Equals(value()),
            "not_equals" | "neq" | "!=" => Rule::NotEquals(value()),
            "contains" => Rule::Contains(given()?),
            "not_contains" => Rule::NotContains(given()?),
            "starts_with" => Rule::StartsWith(text_of(&given()?).unwrap_or_default()),
            "matches" => {
                let pattern = text_of(&given()?).unwrap_or_default();
                Rule::Matches(Regex::new(&pattern).map_err(|e| RuleError::InvalidPattern {
                    detail: e.to_string(),
                    pattern,
                })?)
            }
            "gt" | ">" => ordered(Ordering::is_gt)?,
            "gte" | ">=" => ordered(Ordering::is_ge)?,
            "lt" | "<" => ordered(Ordering::is_lt)?,
            "lte" | "<=" => ordered(Ordering::is_le)?,
            "exists" => Rule::Exists,
            "not_exists" => Rule::NotExists,
            "is_empty" => Rule::Empty,
            "is_not_empty" => Rule::NotEmpty,
            other => return Err(RuleError::UnknownOperator(other.to_string())),
        })
    }

    fn accepts(&self, actual: &Value) -> bool {
        match self {
            Rule::Equals(expected) => same_value(actual, expected),
            Rule::NotEquals(expected) => !same_value(actual, expected),
            Rule::Contains(expected) => contains(actual, expected),
            Rule::NotContains(expected) => !contains(actual, expected),
            Rule::StartsWith(prefix) => any_text(actual, &|text| text.starts_with(prefix.as_str())),
            Rule::Matches(pattern) => any_text(actual, &|text| pattern.is_match(text)),
            Rule::Ordered(accepts, bound) => Comparable::read(actual)
                .and_then(|actual| actual.compare(bound))
                .is_some_and(accepts),
            Rule::Exists => !actual.is_null(),
            Rule::NotExists => actual.is_null(),
            Rule::Empty => is_empty(actual),
            Rule::NotEmpty => !is_empty(actual),
        }
    }
}

/// Save-time check of a condition's config. A value still to be typed passes,
/// like an empty field: the canvas marks such a block unfinished. Keys that
/// `input_mapping` computes at run time cannot be judged here.
pub(crate) fn check_rule(config: &Value) -> Result<(), RuleError> {
    let computed = |key: &str| {
        config
            .get("input_mapping")
            .is_some_and(|mapping| mapping.get(key).is_some())
    };
    let has_expression = !config_text(config, "expression").trim().is_empty();
    if has_expression || computed("expression") || computed("operator") {
        return Ok(());
    }
    match operator_of(config).and_then(|operator| Rule::parse(operator, config)) {
        Err(RuleError::MissingValue { .. }) => Ok(()),
        Err(RuleError::InvalidPattern { .. } | RuleError::NotComparable { .. })
            if computed("value") =>
        {
            Ok(())
        }
        parsed => parsed.map(|_| ()),
    }
}

fn config_text<'a>(config: &'a Value, key: &str) -> &'a str {
    config.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn operator_of(config: &Value) -> Result<&str, RuleError> {
    match config.get("operator") {
        None | Some(Value::Null) => Ok("equals"),
        Some(Value::String(operator)) => Ok(operator),
        Some(other) => Err(RuleError::UnknownOperator(other.to_string())),
    }
}

/// The text of a scalar; lists and objects have none.
fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Equality as the author means it: the form always writes text, so `"150"`
/// equals the number 150 and `"true"` the flag. Two texts stay texts ("007" is
/// not "7") unless both are dates.
fn same_value(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::String(a), Value::String(b)) => {
            a == b
                || matches!((Moment::read(a), Moment::read(b)), (Some(a), Some(b))
                    if a.compare(&b).is_eq())
        }
        (Value::Number(_), Value::Number(_) | Value::String(_))
        | (Value::String(_), Value::Number(_)) => {
            match (Number::read(actual), Number::read(expected)) {
                (Some(a), Some(b)) => a.compare(&b) == Some(Ordering::Equal),
                _ => false,
            }
        }
        (Value::Bool(flag), Value::String(text)) | (Value::String(text), Value::Bool(flag)) => {
            text.trim() == flag.to_string()
        }
        _ => actual == expected,
    }
}

/// A fragment of a text, an element of a list, or either of them in any field
/// of an object.
fn contains(actual: &Value, expected: &Value) -> bool {
    match actual {
        Value::Array(items) => items.iter().any(|item| {
            same_value(item, expected) || (item.is_object() && contains(item, expected))
        }),
        Value::Object(fields) => fields.values().any(|value| contains(value, expected)),
        _ => match (text_of(actual), text_of(expected)) {
            (Some(text), Some(fragment)) => text.contains(&fragment),
            _ => false,
        },
    }
}

/// Whether any text in the value passes: the value itself, or, for a list or an
/// object, anything inside it.
fn any_text(value: &Value, test: &dyn Fn(&str) -> bool) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|item| any_text(item, test)),
        Value::Object(fields) => fields.values().any(|field| any_text(field, test)),
        _ => text_of(value).is_some_and(|text| test(&text)),
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// A value "greater than" makes sense for.
enum Comparable {
    Number(Number),
    Moment(Moment),
}

impl Comparable {
    fn read(value: &Value) -> Option<Self> {
        Number::read(value)
            .map(Comparable::Number)
            .or_else(|| Moment::read(value.as_str()?).map(Comparable::Moment))
    }

    /// `None` when a number meets a date.
    fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Comparable::Number(a), Comparable::Number(b)) => a.compare(b),
            (Comparable::Moment(a), Comparable::Moment(b)) => Some(a.compare(b)),
            _ => None,
        }
    }
}

/// Integers stay exact: an `f64` would merge neighbouring large identifiers.
enum Number {
    Whole(i128),
    Real(f64),
}

impl Number {
    fn read(value: &Value) -> Option<Self> {
        let text = match value {
            Value::Number(number) => number.to_string(),
            // As people type them: `10 000,5`.
            Value::String(text) => {
                let text = text.chars().filter(|c| !c.is_whitespace());
                text.collect::<String>().replace(',', ".")
            }
            _ => return None,
        };
        if let Ok(whole) = text.parse() {
            return Some(Number::Whole(whole));
        }
        // `f64` also reads words such as "inf" and "nan".
        text.parse()
            .ok()
            .filter(|real: &f64| real.is_finite())
            .map(Number::Real)
    }

    fn compare(&self, other: &Self) -> Option<Ordering> {
        let real = |number: &Self| match number {
            Number::Whole(whole) => *whole as f64,
            Number::Real(real) => *real,
        };
        match (self, other) {
            (Number::Whole(a), Number::Whole(b)) => Some(a.cmp(b)),
            _ => real(self).partial_cmp(&real(other)),
        }
    }
}

/// A calendar date with an optional time and time zone, in ISO notation or
/// the day-first notation with dots.
struct Moment {
    day: NaiveDate,
    time: Option<NaiveTime>,
    zone: Option<FixedOffset>,
}

impl Moment {
    fn read(text: &str) -> Option<Self> {
        let text = text.trim();
        let zoned = DateTime::parse_from_rfc3339(text)
            .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"));
        let moment = if let Ok(at) = zoned {
            Some((at.naive_local(), Some(*at.offset())))
        } else {
            [
                "%Y-%m-%dT%H:%M:%S%.f",
                "%Y-%m-%d %H:%M:%S%.f",
                "%Y-%m-%dT%H:%M",
                "%Y-%m-%d %H:%M",
                "%d.%m.%Y %H:%M:%S",
                "%d.%m.%Y %H:%M",
            ]
            .iter()
            .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
            .map(|at| (at, None))
        };
        let moment = match moment {
            Some((at, zone)) => Moment {
                day: at.date(),
                time: Some(at.time()),
                zone,
            },
            None => Moment {
                day: ["%Y-%m-%d", "%d.%m.%Y"]
                    .iter()
                    .find_map(|format| NaiveDate::parse_from_str(text, format).ok())?,
                time: None,
                zone: None,
            },
        };
        // "1.2.3" is a version, not a day in the third year.
        (1000..=9999).contains(&moment.day.year()).then_some(moment)
    }

    /// A bare date meets a time as the whole day it names. The zone counts
    /// only when both sides give one.
    fn compare(&self, other: &Self) -> Ordering {
        let (Some(a), Some(b)) = (self.time, other.time) else {
            return self.day.cmp(&other.day);
        };
        let (a, b) = (self.day.and_time(a), other.day.and_time(b));
        match (self.zone, other.zone) {
            (Some(za), Some(zb)) => (a - za).cmp(&(b - zb)),
            _ => a.cmp(&b),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::flow_engine::node_adapter::test_support::stub_ctx;

    fn envelope(payload: FlowValue) -> FlowEnvelope {
        let mut envelope = FlowEnvelope::empty();
        envelope.payload = payload;
        envelope
    }

    async fn decide(config: Value, envelope: FlowEnvelope) -> Result<bool> {
        let node = FlowNode {
            id: "gate".into(),
            node_type: "condition".into(),
            config,
            position: None,
            label: None,
            region: None,
        };
        let adapter = ConditionNodeAdapter::new();
        let input = NodeInput {
            from_node_id: "source".into(),
            from_port: "full".into(),
            envelope: Arc::new(envelope),
        };
        let out = adapter.execute(&node, &[input], &stub_ctx()).await?;
        let ports = adapter.active_output_ports(&node, &out).unwrap();
        Ok(ports.contains("true"))
    }

    /// Runs one operator over the whole message and says which way it went.
    async fn passes(actual: Value, operator: &str, expected: Value) -> bool {
        let config = json!({"field": "payload", "operator": operator, "value": expected});
        decide(config, envelope(FlowValue::Json(actual)))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn every_operator_decides_both_ways() {
        let cases = [
            ("equals", json!("alarm"), json!("alarm"), json!("spokój")),
            (
                "not_equals",
                json!("alarm"),
                json!("spokój"),
                json!("alarm"),
            ),
            (
                "contains",
                json!("alarm 150"),
                json!("arm 1"),
                json!("spokój"),
            ),
            (
                "not_contains",
                json!("alarm 150"),
                json!("spokój"),
                json!("150"),
            ),
            (
                "starts_with",
                json!("alarm 150"),
                json!("alarm"),
                json!("150"),
            ),
            (
                "matches",
                json!("alarm 150"),
                json!(r"^alarm \d{3}$"),
                json!(r"^\d+$"),
            ),
            ("gt", json!(150), json!("100"), json!("150")),
            ("gte", json!(150), json!("150"), json!("151")),
            ("lt", json!(150), json!("1000"), json!("150")),
            ("lte", json!(150), json!("150"), json!("99")),
        ];
        for (operator, actual, yes, no) in cases {
            assert!(
                passes(actual.clone(), operator, yes.clone()).await,
                "{actual} {operator} {yes}"
            );
            assert!(
                !passes(actual.clone(), operator, no.clone()).await,
                "{actual} {operator} {no}"
            );
        }
        for empty in [json!(null), json!(""), json!([]), json!({})] {
            assert!(passes(empty.clone(), "is_empty", json!("")).await);
            assert!(!passes(empty, "is_not_empty", json!("")).await);
        }
        assert!(passes(json!(0), "is_not_empty", json!("")).await);
    }

    #[tokio::test]
    async fn numbers_compare_by_value_whatever_wrote_them() {
        assert!(passes(json!("9.5"), "lt", json!("10")).await);
        assert!(passes(json!(1.0), "equals", json!("1")).await);
        assert!(passes(json!(9007199254740993_i64), "gt", json!("9007199254740992")).await);
        assert!(!passes(json!("brak"), "gt", json!("1")).await);
        // Text that only looks like a number keeps its zeros.
        assert!(!passes(json!("007"), "equals", json!("7")).await);
        assert!(passes(json!(true), "equals", json!("true")).await);
    }

    /// The editor saves the value as the text a person typed.
    #[tokio::test]
    async fn a_value_typed_as_text_decides() {
        let kwota = json!(25000);
        for (operator, value, expected) in [
            ("equals", "25 000", true),
            ("not_equals", "25000", false),
            ("gte", "10 000", true),
            ("gt", "25000", false),
            ("lt", "10000,5", false),
            ("lte", "25000", true),
        ] {
            let passed = passes(kwota.clone(), operator, json!(value)).await;
            assert_eq!(passed, expected, "{operator} {value}");
        }
        assert!(passes(json!(true), "equals", json!("true ")).await);
    }

    #[tokio::test]
    async fn dates_compare_as_dates() {
        assert!(passes(json!("2026-12-22"), "gt", json!("9.12.2026")).await);
        assert!(passes(json!("22.12.2026"), "equals", json!("2026-12-22")).await);
        assert!(passes(json!("2026-12-22T23:30:00Z"), "lte", json!("2026-12-22")).await);
        // The same instant written in two zones.
        assert!(
            passes(
                json!("2026-12-22T10:00:00+01:00"),
                "equals",
                json!("2026-12-22T09:00:00Z")
            )
            .await
        );
        assert!(!passes(json!("wczoraj"), "gt", json!("2026-12-22")).await);
    }

    #[tokio::test]
    async fn text_operators_look_into_lists_and_objects() {
        assert!(passes(json!(["ekg", "rtg"]), "contains", json!("ekg")).await);
        assert!(!passes(json!(["ekg", "rtg"]), "contains", json!("ek")).await);
        let message = json!({"kod": "K", "opis": "zapis pilny"});
        for (operator, value) in [
            ("contains", "pilny"),
            ("starts_with", "zapis"),
            ("matches", "^K$"),
        ] {
            assert!(
                passes(message.clone(), operator, json!(value)).await,
                "{operator}"
            );
            assert!(
                !passes(message.clone(), operator, json!("opis")).await,
                "{operator}"
            );
        }
    }

    #[tokio::test]
    async fn a_field_names_any_part_of_the_message() {
        let mut env = envelope(FlowValue::Json(json!({
            "pacjent": {"wiek": 71},
            "wyniki": [{"kod": "K"}, {"kod": "Na"}],
            "kod.icd": "I21",
        })));
        env.meta.insert("bus_key".into(), json!("lab-1"));
        env.meta
            .insert("bus_headers".into(), json!({"x.source": "his"}));
        env.variables
            .insert("prog".into(), FlowValue::Json(json!(5)));
        for (field, value) in [
            ("payload.pacjent.wiek", json!(71)),
            ("payload.wyniki.1.kod", json!("Na")),
            ("payload.wyniki[1].kod", json!("Na")),
            ("payload.kod.icd", json!("I21")),
            ("meta.bus_key", json!("lab-1")),
            ("bus_key", json!("lab-1")),
            ("meta.bus_headers.x.source", json!("his")),
            ("vars.prog", json!("5")),
        ] {
            let config = json!({"field": field, "operator": "equals", "value": value});
            assert!(decide(config, env.clone()).await.unwrap(), "{field}");
        }
        let missing =
            json!({"field": "payload.pacjent.nie_ma", "operator": "is_empty", "value": ""});
        assert!(decide(missing, env).await.unwrap());

        // The form used to suggest `payload.text` for a plain text message.
        let text = json!({"field": "payload.text", "operator": "contains", "value": "150"});
        for message in [
            FlowValue::Text("alarm 150".into()),
            FlowValue::Json(json!("alarm 150")),
        ] {
            assert!(decide(text.clone(), envelope(message)).await.unwrap());
        }
        let own_field = envelope(FlowValue::Json(json!({"text": "alarm 150"})));
        assert!(decide(text, own_field).await.unwrap());
    }

    #[tokio::test]
    async fn a_rule_that_cannot_be_read_stops_the_run() {
        for config in [
            json!({"field": "payload", "operator": "sounds_like", "value": "alarm"}),
            json!({"field": "payload", "operator": 5, "value": "alarm"}),
            json!({"field": "payload", "operator": "matches", "value": "alarm("}),
            json!({"field": "payload", "operator": "gt", "value": "dużo"}),
            json!({"field": "payload", "operator": "gt", "value": ""}),
            json!({"field": "payload", "operator": "contains", "value": ""}),
            json!({"field": "payload", "operator": "not_contains"}),
            json!({"field": "payload", "operator": "starts_with", "value": ""}),
            json!({"field": "", "operator": "equals", "value": "alarm"}),
        ] {
            assert!(
                decide(config.clone(), envelope(FlowValue::Text("alarm".into())))
                    .await
                    .is_err(),
                "{config}"
            );
        }
    }

    #[tokio::test]
    async fn rules_saved_before_still_decide_the_same() {
        let mut env = envelope(FlowValue::Text("go".into()));
        env.meta.insert("rerank_top_score".into(), json!(7.25));
        env.artifacts
            .insert("doc".into(), FlowValue::Json(json!({"kind": "pdf"})));
        for (config, expected) in [
            (
                json!({"field": "input", "operator": "eq", "value": "go"}),
                true,
            ),
            (
                json!({"field": "rerank_top_score", "operator": ">=", "value": 6.5}),
                true,
            ),
            (
                json!({"field": "doc.kind", "operator": "==", "value": "pdf"}),
                true,
            ),
            (json!({"field": "doc.size", "operator": "exists"}), false),
            (
                json!({"field": "nic", "operator": "not_contains", "value": "x"}),
                true,
            ),
        ] {
            assert_eq!(
                decide(config.clone(), env.clone()).await.unwrap(),
                expected,
                "{config}"
            );
        }
    }
}
