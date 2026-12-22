// =============================================================================
// File: js_value.rs - page values <-> CBOR `Value` for the client ABI
// Purpose: what the host hands a client module (event detail, `include_state`
// values, `state_read` results, collection items) is a page value: the
// codec's projection of server state (integers as BigInt, bytes as
// Uint8Array) or what the browser wrote itself (integers as Number). It is
// encoded here as the CBOR `Value` the module decodes, and the module's
// `i18n` arguments come back the other way.
// =============================================================================

use js_sys::{Array, BigInt, Object, Reflect, Uint8Array};
use tentaflow_sdk_spec::protocol::value::Value;
use wasm_bindgen::{JsCast, JsValue};

/// Nesting a value may have; deeper input is refused, never truncated.
const MAX_DEPTH: usize = 64;

/// Largest integer a Number holds exactly.
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

pub fn js_to_value(v: &JsValue) -> Result<Value, String> {
    to_value(v, 0)
}

fn to_value(v: &JsValue, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err(format!("value nested deeper than {MAX_DEPTH}"));
    }
    if v.is_null() || v.is_undefined() {
        return Ok(Value::Null);
    }
    if let Some(b) = v.as_bool() {
        return Ok(Value::Bool(b));
    }
    if let Some(n) = v.as_f64() {
        return number(n);
    }
    if v.is_bigint() {
        let big: BigInt = v.clone().unchecked_into();
        if let Ok(u) = u64::try_from(big.clone()) {
            return Ok(Value::U64(u));
        }
        return i64::try_from(big)
            .map(Value::I64)
            .map_err(|_| "integer outside the 64-bit range".to_owned());
    }
    if let Some(s) = v.as_string() {
        return Ok(Value::Text(s));
    }
    if let Some(bytes) = v.dyn_ref::<Uint8Array>() {
        return Ok(Value::Bytes(bytes.to_vec()));
    }
    if Array::is_array(v) {
        let arr: &Array = v.unchecked_ref();
        let mut items = Vec::with_capacity(arr.length() as usize);
        for item in arr.iter() {
            items.push(to_value(&item, depth + 1)?);
        }
        return Ok(Value::Array(items));
    }
    if v.is_object() && !v.is_function() {
        return object_entries(v.unchecked_ref::<Object>(), depth).map(Value::Map);
    }
    Err("a value that is not data (function or symbol)".to_owned())
}

/// An integral Number is an integer (what the browser writes itself, e.g. a
/// split width), anything else a float. Non-finite numbers have no place in
/// state (Core refuses them in SQL writes as well).
fn number(n: f64) -> Result<Value, String> {
    if !n.is_finite() {
        return Err("a number that is not finite".to_owned());
    }
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE {
        return Ok(if n >= 0.0 {
            Value::U64(n as u64)
        } else {
            Value::I64(n as i64)
        });
    }
    Ok(Value::F64(n))
}

fn object_entries(obj: &Object, depth: usize) -> Result<Vec<(Value, Value)>, String> {
    let keys = Object::keys(obj);
    let mut entries = Vec::with_capacity(keys.length() as usize);
    for key in keys.iter() {
        let name = key.as_string().ok_or("object key is not a string")?;
        let item = Reflect::get(obj, &key).map_err(|_| "unreadable object field".to_owned())?;
        entries.push((Value::Text(name), to_value(&item, depth + 1)?));
    }
    Ok(entries)
}

/// A plain object as a CBOR map with text keys in the object's order.
pub fn js_to_text_map(v: &JsValue) -> Result<Vec<(String, Value)>, String> {
    if v.is_null() || v.is_undefined() {
        return Ok(Vec::new());
    }
    if !v.is_object() || Array::is_array(v) || v.dyn_ref::<Uint8Array>().is_some() {
        return Err("expected a plain object".to_owned());
    }
    let keys = Object::keys(v.unchecked_ref::<Object>());
    let mut out = Vec::with_capacity(keys.length() as usize);
    for key in keys.iter() {
        let name = key.as_string().ok_or("object key is not a string")?;
        let item = Reflect::get(v, &key).map_err(|_| "unreadable object field".to_owned())?;
        out.push((name, to_value(&item, 1)?));
    }
    Ok(out)
}

/// `Value` as a page value: integers within 2^53 as Number (BigInt beyond),
/// bytes as Uint8Array, text-keyed maps as objects. Only for text the host
/// formats (i18n arguments), so other map keys are refused.
pub fn value_to_js(v: &Value) -> Result<JsValue, String> {
    Ok(match v {
        Value::Null => JsValue::NULL,
        Value::Bool(b) => JsValue::from_bool(*b),
        Value::U64(n) if (*n as f64) <= MAX_SAFE => JsValue::from_f64(*n as f64),
        Value::U64(n) => JsValue::from(*n),
        Value::I64(n) if (*n as f64).abs() <= MAX_SAFE => JsValue::from_f64(*n as f64),
        Value::I64(n) => JsValue::from(*n),
        Value::F64(f) => JsValue::from_f64(*f),
        Value::Bytes(b) => Uint8Array::from(&b[..]).into(),
        Value::Text(s) => JsValue::from_str(s),
        Value::Array(items) => {
            let arr = Array::new();
            for item in items {
                arr.push(&value_to_js(item)?);
            }
            arr.into()
        }
        Value::Map(entries) => {
            let obj = Object::new();
            for (k, item) in entries {
                let Value::Text(key) = k else {
                    return Err("map key is not text".to_owned());
                };
                Reflect::set(&obj, &JsValue::from_str(key), &value_to_js(item)?)
                    .map_err(|_| "object field not writable".to_owned())?;
            }
            obj.into()
        }
    })
}
