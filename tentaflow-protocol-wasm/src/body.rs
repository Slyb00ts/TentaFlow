// ===== File: tentaflow-protocol-wasm/src/body.rs - generic CBOR body → JS object, no typed Deserialize =====
//
// The shape contract (tag path in `_variant`, camelCase struct fields, untouched
// user-data keys, Number/BigInt policy) lives in `tentaflow-codec-core`; this file
// only builds the JS values.

use std::borrow::Cow;

use ciborium::value::Value;
use tentaflow_codec_core::{decode_body, IntRepr, Sink};
use wasm_bindgen::prelude::*;

/// Number up to 2^53-1, BigInt beyond - the one integer rule of every decoded value.
pub(crate) fn int_to_js(value: IntRepr) -> JsValue {
    match value {
        IntRepr::Number(number) => JsValue::from_f64(number),
        IntRepr::BigInt(big) => JsValue::bigint_from_str(&big.to_string()),
    }
}

struct JsSink;

impl Sink for JsSink {
    type Out = JsValue;

    fn null(&mut self) -> JsValue {
        JsValue::NULL
    }

    fn bool(&mut self, value: bool) -> JsValue {
        JsValue::from_bool(value)
    }

    fn int(&mut self, value: IntRepr) -> JsValue {
        int_to_js(value)
    }

    fn float(&mut self, value: f64) -> JsValue {
        JsValue::from_f64(value)
    }

    fn text(&mut self, value: &str) -> JsValue {
        JsValue::from_str(value)
    }

    fn bytes(&mut self, value: &[u8]) -> JsValue {
        js_sys::Uint8Array::from(value).into()
    }

    fn array(&mut self, items: Vec<JsValue>) -> JsValue {
        items.into_iter().collect::<js_sys::Array>().into()
    }

    /// `Object.fromEntries` defines own data properties, so a wire key such as
    /// `__proto__` cannot reach the prototype setter the way `Reflect.set` would.
    fn object(&mut self, entries: Vec<(Cow<'_, str>, JsValue)>) -> JsValue {
        let pairs: js_sys::Array = entries
            .into_iter()
            .map(|(key, value)| JsValue::from(js_sys::Array::of2(&JsValue::from_str(&key), &value)))
            .collect();
        js_sys::Object::from_entries(&pairs).map_or(JsValue::UNDEFINED, JsValue::from)
    }
}

/// Decodes a CBOR-encoded `MessageBody` into a plain JS object.
#[wasm_bindgen(js_name = decodeMessageBody)]
pub fn decode_message_body(bytes: &[u8]) -> Result<JsValue, JsError> {
    let value: Value = ciborium::de::from_reader(bytes)
        .map_err(|e| JsError::new(&format!("body decode failed: {e}")))?;
    check_client_module_frame(&value).map_err(|e| JsError::new(&format!("body shape: {e}")))?;
    decode_body(&value, &mut JsSink).map_err(|e| JsError::new(&format!("body shape: {e}")))
}

/// The byte bounds the typed decoder puts on a client-module frame
/// (`tentaflow_protocol::message_body`), applied to the schema-decoded body
/// too, so the browser never takes a module named by a short hash or a chunk
/// past the limit.
fn check_client_module_frame(body: &Value) -> Result<(), &'static str> {
    use tentaflow_protocol::message_body::{
        check_client_module_chunk_data, check_client_module_sha256,
    };
    let Value::Map(outer) = body else {
        return Ok(());
    };
    let [(Value::Text(variant), Value::Map(fields))] = outer.as_slice() else {
        return Ok(());
    };
    if variant != "AddonClientModuleRequest" && variant != "AddonClientModuleChunk" {
        return Ok(());
    }
    // Each byte field must be present and a byte string (§4.1); null, text
    // or a missing key is refused, never read as an empty buffer.
    let bytes = |name: &str| -> Result<&[u8], &'static str> {
        match fields
            .iter()
            .find(|(k, _)| matches!(k, Value::Text(k) if k == name))
        {
            Some((_, Value::Bytes(b))) => Ok(b.as_slice()),
            _ => Err("a client module frame field must be a byte string"),
        }
    };
    check_client_module_sha256(bytes("sha256")?)?;
    if variant == "AddonClientModuleChunk" {
        check_client_module_chunk_data(bytes("data")?)?;
    }
    Ok(())
}
