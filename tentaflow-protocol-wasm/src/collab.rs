// =============================================================================
// File: tentaflow-protocol-wasm/src/collab.rs - collab room frames for the browser
// Purpose: `decodeCollabFrame` projects one `CollabFrame` (the bytes of
// `MessageBody::CollabEnvelope`) to `{kind, <camelCase field>: ...}` with
// enum numbers turned into names; `encodeCollabFrame` builds a browser frame
// from the same shape and wraps it as `MessageBody::CollabCbor`, split into
// `Part` frames when it exceeds one frame. Both are driven by
// `CollabFrame::META` (and `ALL_MESSAGE_STRUCTS` for a nested struct such as
// `VersionEntry`), so a new variant needs no change here. Integers are
// Numbers up to 2^53-1 (handles and client ids stay below it), byte strings
// are `Uint8Array`.
// =============================================================================

use tentaflow_sdk_spec::protocol::collab::{CollabFrame, COLLAB_FRAME_MAX_BYTES};
use tentaflow_sdk_spec::protocol::ui::schema::{
    FieldMeta, VariantMeta, ALL_MESSAGE_STRUCTS, ALL_WIRE_ENUMS,
};
use tentaflow_sdk_spec::protocol::value::Value;
use wasm_bindgen::prelude::*;

use crate::{interned, set_js, u64_to_js};

/// `final_` -> `final`, `state_vector` -> `stateVector`.
fn js_name(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut upper = false;
    for c in field.trim_end_matches('_').chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn variant_by_discriminant(d: u64) -> Option<&'static VariantMeta> {
    CollabFrame::META
        .variants
        .iter()
        .find(|v| u64::from(v.discriminant) == d)
}

fn variant_by_name(name: &str) -> Option<&'static VariantMeta> {
    CollabFrame::META.variants.iter().find(|v| v.name == name)
}

fn enum_name(wire: &str) -> Option<&str> {
    wire.strip_prefix("Enum<")?.strip_suffix('>')
}

fn bare_wire(f: &FieldMeta) -> &'static str {
    f.wire
        .strip_prefix("Option<")
        .and_then(|w| w.strip_suffix('>'))
        .unwrap_or(f.wire)
}

/// Projects a key-mapped struct (`Inline<X>` of `ALL_MESSAGE_STRUCTS`) to an
/// object with the camelCase field names, like a frame's own fields.
fn project_struct(v: &Value, fields: &[FieldMeta]) -> Result<JsValue, String> {
    let Value::Map(entries) = v else {
        return Err("expected a map".into());
    };
    let obj = js_sys::Object::new();
    for (k, item) in entries {
        let field = match k {
            Value::U64(n) => fields.iter().find(|f| u64::from(f.key) == *n),
            _ => None,
        }
        .ok_or("unknown key")?;
        set_js(
            &obj,
            &JsValue::from_str(&js_name(field.name)),
            &project_value(item, bare_wire(field))?,
        );
    }
    Ok(obj.into())
}

fn project_value(v: &Value, wire: &str) -> Result<JsValue, String> {
    if let Some(name) = enum_name(wire) {
        let Value::U64(n) = v else {
            return Err(format!("{name} must be a uint"));
        };
        let meta = ALL_WIRE_ENUMS
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| format!("unknown enum {name}"))?;
        return meta
            .variants
            .iter()
            .find(|x| u64::from(x.number) == *n)
            .map(|x| interned(x.name))
            .ok_or_else(|| format!("unknown {name} number {n}"));
    }
    if let Some(name) = wire
        .strip_prefix("Inline<")
        .and_then(|w| w.strip_suffix('>'))
    {
        let meta = ALL_MESSAGE_STRUCTS
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| format!("unknown struct {name}"))?;
        return project_struct(v, meta.fields).map_err(|e| format!("{name}: {e}"));
    }
    if let Some(inner) = wire
        .strip_prefix("Array<")
        .and_then(|w| w.strip_suffix('>'))
    {
        let Value::Array(items) = v else {
            return Err(format!("expected an array for {wire}"));
        };
        let arr = js_sys::Array::new();
        for item in items {
            arr.push(&project_value(item, inner)?);
        }
        return Ok(arr.into());
    }
    match v {
        Value::U64(n) => Ok(u64_to_js(*n)),
        Value::Bool(b) => Ok(JsValue::from_bool(*b)),
        Value::Text(s) => Ok(JsValue::from_str(s)),
        Value::Bytes(b) => Ok(js_sys::Uint8Array::from(&b[..]).into()),
        other => Err(format!("unexpected value {other:?} for {wire}")),
    }
}

/// Decodes the bytes of `MessageBody::CollabEnvelope` (one `CollabFrame`).
/// The typed decoder runs first, so a frame the room would refuse is refused
/// here too, with the same message.
#[wasm_bindgen(js_name = decodeCollabFrame)]
pub fn decode_collab_frame(bytes: &[u8]) -> Result<JsValue, JsError> {
    let mut d = minicbor::Decoder::new(bytes);
    d.decode::<CollabFrame>()
        .map_err(|e| JsError::new(&format!("CollabFrame: {e}")))?;
    if d.position() != bytes.len() {
        return Err(JsError::new("CollabFrame: trailing bytes"));
    }
    let value: Value =
        minicbor::decode(bytes).map_err(|e| JsError::new(&format!("CollabFrame: {e}")))?;
    let Value::Map(entries) = value else {
        return Err(JsError::new("CollabFrame: not a map"));
    };
    let variant = match entries.first() {
        Some((Value::U64(0), Value::U64(d))) => variant_by_discriminant(*d),
        _ => None,
    }
    .ok_or_else(|| JsError::new("CollabFrame: unknown variant"))?;
    let obj = js_sys::Object::new();
    set_js(&obj, &interned("kind"), &interned(variant.name));
    for (k, v) in &entries[1..] {
        let field = match k {
            Value::U64(n) => variant.fields.iter().find(|f| u64::from(f.key) == *n),
            _ => None,
        }
        .ok_or_else(|| JsError::new("CollabFrame: unknown key"))?;
        let projected = project_value(v, bare_wire(field)).map_err(|e| JsError::new(&e))?;
        set_js(&obj, &JsValue::from_str(&js_name(field.name)), &projected);
    }
    Ok(obj.into())
}

/// A safe JS integer (Number) or a BigInt in the u64 range as u64 (the
/// decoder gives a BigInt past 2^53); anything else is refused, never
/// rounded.
fn js_uint(v: &JsValue, max: u64) -> Result<u64, String> {
    if v.is_bigint() {
        let n = u64::try_from(v.clone()).map_err(|_| "BigInt outside 0..2^64".to_string())?;
        if n > max {
            return Err(format!("{n} is not an integer in 0..={max}"));
        }
        return Ok(n);
    }
    let n = v.as_f64().ok_or("expected a Number or a BigInt")?;
    if n.fract() != 0.0 || !(0.0..=9_007_199_254_740_991.0).contains(&n) || n as u64 > max {
        return Err(format!("{n} is not an integer in 0..={max}"));
    }
    Ok(n as u64)
}

fn encode_field(
    e: &mut minicbor::Encoder<&mut Vec<u8>>,
    v: &JsValue,
    wire: &str,
) -> Result<(), String> {
    let err = |x: minicbor::encode::Error<core::convert::Infallible>| x.to_string();
    if let Some(name) = enum_name(wire) {
        let s = v.as_string().ok_or(format!("{name} must be a name"))?;
        let meta = ALL_WIRE_ENUMS
            .iter()
            .find(|m| m.name == name)
            .ok_or(format!("unknown enum {name}"))?;
        let number = meta
            .variants
            .iter()
            .find(|x| x.name == s)
            .ok_or(format!("unknown {name} '{s}'"))?
            .number;
        e.u16(number).map_err(err)?;
        return Ok(());
    }
    if let Some(inner) = wire
        .strip_prefix("Array<")
        .and_then(|w| w.strip_suffix('>'))
    {
        let arr: &js_sys::Array = v.dyn_ref().ok_or(format!("{wire} must be an array"))?;
        e.array(u64::from(arr.length())).map_err(err)?;
        for item in arr.iter() {
            encode_field(e, &item, inner)?;
        }
        return Ok(());
    }
    match wire {
        "u64" => e.u64(js_uint(v, u64::MAX)?).map_err(err)?,
        "u32" => e.u32(js_uint(v, u32::MAX.into())? as u32).map_err(err)?,
        "u16" => e.u16(js_uint(v, u16::MAX.into())? as u16).map_err(err)?,
        "u8" => e.u8(js_uint(v, u8::MAX.into())? as u8).map_err(err)?,
        "bool" => e
            .bool(v.as_bool().ok_or("expected a boolean")?)
            .map_err(err)?,
        "tstr" => e
            .str(&v.as_string().ok_or("expected a string")?)
            .map_err(err)?,
        "bstr" => {
            let bytes: &js_sys::Uint8Array =
                v.dyn_ref().ok_or(format!("{wire} must be a Uint8Array"))?;
            e.bytes(&bytes.to_vec()).map_err(err)?
        }
        other => return Err(format!("unsupported wire {other}")),
    };
    Ok(())
}

fn encode_frame(frame: &JsValue) -> Result<Vec<u8>, String> {
    let get = |key: &str| {
        js_sys::Reflect::get(frame, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
    };
    let kind = get("kind")
        .as_string()
        .ok_or("frame.kind must be a string")?;
    let variant = variant_by_name(&kind).ok_or(format!("unknown collab frame kind '{kind}'"))?;
    let mut present = Vec::with_capacity(variant.fields.len());
    for f in variant.fields {
        let v = get(&js_name(f.name));
        if v.is_undefined() || v.is_null() {
            if f.required {
                return Err(format!("{kind}: missing {}", js_name(f.name)));
            }
            continue;
        }
        present.push((f, v));
    }
    let mut buf = Vec::new();
    let mut e = minicbor::Encoder::new(&mut buf);
    let err = |x: minicbor::encode::Error<core::convert::Infallible>| x.to_string();
    e.map(present.len() as u64 + 1).map_err(err)?;
    e.u8(0)
        .map_err(err)?
        .u16(variant.discriminant)
        .map_err(err)?;
    for (f, v) in &present {
        e.u8(f.key).map_err(err)?;
        encode_field(&mut e, v, bare_wire(f))
            .map_err(|m| format!("{kind}.{}: {m}", js_name(f.name)))?;
    }
    // The typed decoder is the contract: what it refuses never leaves the page.
    let typed: CollabFrame = minicbor::decode(&buf).map_err(|x| format!("{kind}: {x}"))?;
    if !typed.from_client() {
        return Err(format!("{kind} is not a browser frame"));
    }
    Ok(buf)
}

fn collab_body(frame: &[u8]) -> Result<Vec<u8>, String> {
    tentaflow_codec_core::encode_body_with(
        &[],
        "CollabCbor",
        &serde_json::json!({ "$bytes": 0 }),
        &[frame],
    )
    .map_err(|e| format!("body encode failed: {e}"))
}

/// Encodes a browser frame (`{kind: "join", handle, stateVector, ...}`) as
/// one or more `MessageBody::CollabCbor` bodies, in send order. A frame over
/// 256 KiB is split into `Part` frames of message number `msg`, which the
/// caller keeps unique per connection.
#[wasm_bindgen(js_name = encodeCollabFrame)]
pub fn encode_collab_frame(frame: JsValue, msg: u32) -> Result<js_sys::Array, JsError> {
    let encoded = encode_frame(&frame).map_err(|e| JsError::new(&e))?;
    let out = js_sys::Array::new();
    let frames = match CollabFrame::split_into_parts(&encoded, msg) {
        None if encoded.len() > COLLAB_FRAME_MAX_BYTES => {
            return Err(JsError::new("collab frame too large to split"));
        }
        None => vec![encoded],
        Some(parts) => parts
            .iter()
            .map(|p| minicbor::to_vec(p).map_err(|e| JsError::new(&e.to_string())))
            .collect::<Result<_, _>>()?,
    };
    for f in frames {
        let body = collab_body(&f).map_err(|e| JsError::new(&e))?;
        out.push(&js_sys::Uint8Array::from(&body[..]).into());
    }
    Ok(out)
}
