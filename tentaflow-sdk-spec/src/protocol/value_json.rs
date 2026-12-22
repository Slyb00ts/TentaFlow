// =============================================================================
// File: protocol/value_json.rs - the one bridge between CBOR `Value` and JSON
// Purpose: converts free-form CBOR content (tool params, event payloads, schemas)
// to `serde_json::Value` for JSON consumers and JSON columns, and back. Refuses
// whatever JSON cannot carry instead of coercing it.
// Example: `let json = value_to_json(&value)?; let back = json_to_value(&json);`
// =============================================================================

use core::fmt;

use crate::protocol::value::Value;

/// Why a `Value` has no JSON form. `path` is a JSON Pointer (RFC 6901) to the
/// offending item, empty for the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonError {
    /// JSON has no byte string; an implicit array or base64 form would change
    /// the type the reader sees.
    Bytes { path: String },
    /// JSON object keys are text only.
    NonTextKey { path: String },
    /// NaN and infinities have no JSON number.
    NonFiniteFloat { path: String },
    /// A JSON object keeps one value per key; dropping one would lose data.
    DuplicateKey { path: String },
}

impl JsonError {
    fn at(self, segment: &str) -> Self {
        let prepend = |path: String| {
            let escaped = segment.replace('~', "~0").replace('/', "~1");
            format!("/{escaped}{path}")
        };
        match self {
            Self::Bytes { path } => Self::Bytes {
                path: prepend(path),
            },
            Self::NonTextKey { path } => Self::NonTextKey {
                path: prepend(path),
            },
            Self::NonFiniteFloat { path } => Self::NonFiniteFloat {
                path: prepend(path),
            },
            Self::DuplicateKey { path } => Self::DuplicateKey {
                path: prepend(path),
            },
        }
    }
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, path) = match self {
            Self::Bytes { path } => ("byte string has no JSON form", path),
            Self::NonTextKey { path } => ("map key is not text", path),
            Self::NonFiniteFloat { path } => ("float is not finite", path),
            Self::DuplicateKey { path } => ("duplicate map key", path),
        };
        if path.is_empty() {
            write!(f, "{what} at the root")
        } else {
            write!(f, "{what} at {path}")
        }
    }
}

impl std::error::Error for JsonError {}

/// Converts a `Value` to JSON. Integers keep their exact value over the whole
/// `i64`/`u64` range; a float stays a float even when integral.
pub fn value_to_json(value: &Value) -> Result<serde_json::Value, JsonError> {
    Ok(match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::U64(n) => serde_json::Value::Number((*n).into()),
        Value::I64(n) => serde_json::Value::Number((*n).into()),
        Value::F64(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| JsonError::NonFiniteFloat {
                path: String::new(),
            })?,
        Value::Text(s) => serde_json::Value::String(s.clone()),
        Value::Bytes(_) => {
            return Err(JsonError::Bytes {
                path: String::new(),
            })
        }
        Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| value_to_json(item).map_err(|e| e.at(&i.to_string())))
                .collect::<Result<_, _>>()?,
        ),
        Value::Map(entries) => {
            let mut keyed = Vec::with_capacity(entries.len());
            for (i, (key, item)) in entries.iter().enumerate() {
                match key {
                    Value::Text(k) => keyed.push((k.as_str(), item)),
                    // The key itself is not text, so the position names it.
                    _ => {
                        return Err(JsonError::NonTextKey {
                            path: String::new(),
                        }
                        .at(&i.to_string()))
                    }
                }
            }
            serde_json::Value::Object(entries_to_json(keyed)?)
        }
    })
}

/// Converts text-keyed entries (a `Value::Map` body or a `CborMap`) to a JSON
/// object, refusing a repeated key.
pub fn entries_to_json<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a Value)>,
) -> Result<serde_json::Map<String, serde_json::Value>, JsonError> {
    let mut object = serde_json::Map::new();
    for (key, item) in entries {
        let json = value_to_json(item).map_err(|e| e.at(key))?;
        if object.insert(key.to_owned(), json).is_some() {
            return Err(JsonError::DuplicateKey {
                path: String::new(),
            }
            .at(key));
        }
    }
    Ok(object)
}

/// Converts JSON to a `Value`. Integers stay integers (non-negative as `U64`,
/// negative as `I64`, as the CBOR decoder yields them); other numbers are `F64`.
/// Fails only for a number outside `f64`, which `serde_json` can hold when a
/// crate enables its `arbitrary_precision` feature.
pub fn json_to_value(json: &serde_json::Value) -> Result<Value, JsonError> {
    Ok(match json {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Value::U64(u)
            } else if let Some(i) = n.as_i64() {
                Value::I64(i)
            } else {
                match n.as_f64() {
                    Some(f) if f.is_finite() => Value::F64(f),
                    _ => {
                        return Err(JsonError::NonFiniteFloat {
                            path: String::new(),
                        })
                    }
                }
            }
        }
        serde_json::Value::String(s) => Value::Text(s.clone()),
        serde_json::Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| json_to_value(item).map_err(|e| e.at(&i.to_string())))
                .collect::<Result<_, _>>()?,
        ),
        serde_json::Value::Object(object) => Value::Map(
            object
                .iter()
                .map(|(k, v)| {
                    json_to_value(v)
                        .map(|v| (Value::Text(k.clone()), v))
                        .map_err(|e| e.at(k))
                })
                .collect::<Result<_, _>>()?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Value {
        Value::Text(s.into())
    }

    /// JSON columns must never receive a silently coerced value, and integers
    /// at both ends of the range must survive the trip unchanged.
    #[test]
    fn refuses_what_json_cannot_carry_and_keeps_integers_exact() {
        let nested =
            |inner: Value| Value::Map(vec![(t("a"), Value::Array(vec![Value::Null, inner]))]);
        assert_eq!(
            value_to_json(&nested(Value::Bytes(vec![1]))),
            Err(JsonError::Bytes {
                path: "/a/1".into()
            })
        );
        assert_eq!(
            value_to_json(&nested(Value::F64(f64::NAN))),
            Err(JsonError::NonFiniteFloat {
                path: "/a/1".into()
            })
        );
        assert_eq!(
            value_to_json(&nested(Value::Map(vec![
                (t("x"), Value::Null),
                (Value::U64(7), Value::Null)
            ]))),
            Err(JsonError::NonTextKey {
                path: "/a/1/1".into()
            })
        );
        assert_eq!(
            value_to_json(&Value::Map(vec![
                (t("k"), Value::Null),
                (t("k"), Value::Bool(true))
            ])),
            Err(JsonError::DuplicateKey { path: "/k".into() })
        );

        let exact = Value::Map(vec![
            (t("f"), Value::F64(2.0)),
            (t("max"), Value::U64(u64::MAX)),
            (t("min"), Value::I64(i64::MIN)),
        ]);
        let json = value_to_json(&exact).expect("representable");
        assert_eq!(
            serde_json::to_string(&json).unwrap(),
            r#"{"f":2.0,"max":18446744073709551615,"min":-9223372036854775808}"#
        );
        assert_eq!(json_to_value(&json), Ok(exact));
    }
}
