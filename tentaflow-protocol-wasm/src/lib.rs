// =============================================================================
// Plik: tentaflow-protocol-wasm/src/lib.rs
// Opis: WASM bindings for the browser codec: Envelope helpers, the generic
//       schema-driven body encoder/decoder (`encodeBody`, `decodeMessageBody`)
//       and the UI-channel / LiDAR decoders. Request shapes are built in JS
//       (`js/protocol/requests.js`); no typed protocol `Deserialize` is linked.
// =============================================================================

use tentaflow_protocol::{
    envelope::{message_kind, Envelope, EnvelopeFlags, Routing},
    SCHEMA_VERSION as PROTOCOL_SCHEMA_VERSION,
};
mod body;
use wasm_bindgen::prelude::*;

mod identity;
pub use identity::*;

mod collab;
pub use collab::*;

mod ui_plan;
use ui_plan::{interned, with_plans, FieldPlans, Plans, UnionPlan, WireTy};

// =============================================================================
// Init
// =============================================================================

/// Inicjalizacja modulu - ustawia panic hook dla lepszych bledow w console.
/// Wolane raz po zaladowaniu .wasm w przegladarce.
#[wasm_bindgen(start)]
pub fn wasm_main() {
    #[cfg(feature = "console_error_panic_hook")]
    console_error_panic_hook::set_once();
}

/// Wersja schematu protokolu. MUSI byc zgodna ze `tentaflow_protocol::SCHEMA_VERSION`
/// po stronie serwera - handshake sprawdza match, mismatch = reject connection.
#[wasm_bindgen(js_name = SCHEMA_VERSION)]
pub fn schema_version() -> u16 {
    PROTOCOL_SCHEMA_VERSION
}

// =============================================================================
// Message kind constants (exported as JS object)
// =============================================================================

/// Stale discriminantow message_kind dla dispatchu po stronie JS.
/// Wolac `messageKind()` raz, cachowac result.
#[wasm_bindgen(js_name = messageKind)]
pub fn message_kind_map() -> JsValue {
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &obj,
        &"META_SCHEMA_VERSION_CHECK".into(),
        &(message_kind::META_SCHEMA_VERSION_CHECK as u32).into(),
    );
    let _ = js_sys::Reflect::set(
        &obj,
        &"META_PROTOCOL_ERROR".into(),
        &(message_kind::META_PROTOCOL_ERROR as u32).into(),
    );
    let _ = js_sys::Reflect::set(
        &obj,
        &"META_HEARTBEAT".into(),
        &(message_kind::META_HEARTBEAT as u32).into(),
    );
    let _ = js_sys::Reflect::set(
        &obj,
        &"META_CANCEL_STREAM".into(),
        &(message_kind::META_CANCEL_STREAM as u32).into(),
    );
    obj.into()
}

// =============================================================================
// Envelope encode / decode
// =============================================================================

/// Pure-Rust implementacja (testowalna bez wasm-bindgen shima).
fn encode_envelope_direct_inner(
    correlation_id: u64,
    sequence: u64,
    message_kind: u16,
    body: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let env = Envelope::new_direct(correlation_id, sequence, message_kind, body);
    tentaflow_protocol::cbor::encode(&env)
        .map(|v| v.to_vec())
        .map_err(|e| format!("envelope encode failed: {e}"))
}

/// Buduje Envelope (routing=Direct) z podanymi polami + body bytes; zwraca
/// CBOR-zakodowany frame jako Uint8Array.
///
/// `correlation_id` przekazywany jako u64 (BigInt po stronie JS).
#[wasm_bindgen(js_name = encodeEnvelopeDirect)]
pub fn encode_envelope_direct(
    correlation_id: u64,
    sequence: u64,
    message_kind: u16,
    body: Vec<u8>,
) -> Result<Vec<u8>, JsError> {
    encode_envelope_direct_inner(correlation_id, sequence, message_kind, body)
        .map_err(|e| JsError::new(&e))
}

/// Przepina gotowy frame na Routing::Forward do wskazanego wezla (64-znakowy
/// hex Ed25519 node id). Jedna funkcja zamiast wariantu Forward w kazdym
/// encoderze: klient buduje frame jak zwykle i opcjonalnie go adresuje.
/// Serwer (wezel dashboardu) mintuje asercje i przekazuje body przez mesh -
/// klient nie niesie zadnego materialu kryptograficznego.
#[wasm_bindgen(js_name = envelopeSetForward)]
pub fn envelope_set_forward(frame: &[u8], target_node_hex: &str) -> Result<Vec<u8>, JsError> {
    let decoded = hex::decode(target_node_hex)
        .map_err(|e| JsError::new(&format!("target node id is not hex: {e}")))?;
    let target: [u8; 32] = decoded
        .try_into()
        .map_err(|_| JsError::new("target node id must be 32 bytes of hex"))?;
    let mut env = tentaflow_protocol::cbor::decode::<Envelope>(frame)
        .map_err(|e| JsError::new(&format!("envelope decode failed: {e}")))?;
    env.routing = Routing::Forward {
        target_node_id: target,
    };
    tentaflow_protocol::cbor::encode(&env)
        .map(|v| v.to_vec())
        .map_err(|e| JsError::new(&format!("envelope encode failed: {e}")))
}

/// Widok zdekodowanego envelope'u wystawiony do JS. Body wyciete jako osobny
/// Uint8Array zeby call-site mogl zdekodowac MessageBody osobno.
#[wasm_bindgen]
pub struct EnvelopeView {
    #[wasm_bindgen(readonly)]
    pub schema_version: u16,
    #[wasm_bindgen(readonly)]
    pub correlation_id: u64,
    #[wasm_bindgen(readonly)]
    pub sequence: u64,
    #[wasm_bindgen(readonly)]
    pub message_kind: u16,
    #[wasm_bindgen(readonly)]
    pub flags: u8,
    #[wasm_bindgen(readonly)]
    pub is_forward: bool,
    target_node_id: Option<Vec<u8>>,
    body: Vec<u8>,
}

#[wasm_bindgen]
impl EnvelopeView {
    /// 32-byte target node id jesli Routing::Forward, inaczej None.
    #[wasm_bindgen(getter, js_name = targetNodeId)]
    pub fn target_node_id(&self) -> Option<Vec<u8>> {
        self.target_node_id.clone()
    }

    /// CBOR-zakodowany MessageBody - przekazac do `decodeMessageBody()`.
    #[wasm_bindgen(getter)]
    pub fn body(&self) -> Vec<u8> {
        self.body.clone()
    }

    /// True jesli flaga `IS_ERROR` ustawiona (body = `MessageBody::Error`).
    #[wasm_bindgen(getter, js_name = isError)]
    pub fn is_error(&self) -> bool {
        (self.flags & EnvelopeFlags::IS_ERROR.bits()) != 0
    }

    /// True jesli flaga `IS_STREAM_CHUNK` ustawiona.
    #[wasm_bindgen(getter, js_name = isStreamChunk)]
    pub fn is_stream_chunk(&self) -> bool {
        (self.flags & EnvelopeFlags::IS_STREAM_CHUNK.bits()) != 0
    }

    /// True jesli flaga `IS_STREAM_END` ustawiona.
    #[wasm_bindgen(getter, js_name = isStreamEnd)]
    pub fn is_stream_end(&self) -> bool {
        (self.flags & EnvelopeFlags::IS_STREAM_END.bits()) != 0
    }
}

/// Decode + bytecheck (NIGDY `access_unchecked`) pelnego envelope'u z WSS input.
/// Zwraca strukturalny widok; body wciaz zakodowany (lazy decode przez
/// `decodeMessageBody`).
#[wasm_bindgen(js_name = decodeEnvelope)]
pub fn decode_envelope(bytes: &[u8]) -> Result<EnvelopeView, JsError> {
    let env = tentaflow_protocol::cbor::decode::<Envelope>(bytes)
        .map_err(|e| JsError::new(&format!("envelope decode failed: {e}")))?;

    let (is_forward, target_node_id) = match env.routing {
        Routing::Direct => (false, None),
        Routing::Forward { target_node_id } => (true, Some(target_node_id.to_vec())),
    };

    Ok(EnvelopeView {
        schema_version: env.schema_version,
        correlation_id: env.correlation_id,
        sequence: env.sequence,
        message_kind: env.message_kind,
        flags: env.flags.bits(),
        is_forward,
        target_node_id,
        body: env.body,
    })
}

/// Szybka walidacja ze bajty maja prawidlowy ksztalt (pelny bytecheck envelope)
/// bez zwracania widoku. Uzyte do wczesnego odrzucenia malformed frames przed
/// enqueue do dispatch queue.
#[wasm_bindgen(js_name = validateFrame)]
pub fn validate_frame(bytes: &[u8]) -> bool {
    tentaflow_protocol::cbor::decode::<Envelope>(bytes).is_ok()
}

// =============================================================================
// MessageBody encode helpers (bootstrap typed constructors)
// =============================================================================

/// Wraps CBOR bytes of the UI channel as `MessageBody::UiChannelCbor` through the
/// wire schema, so the typed `MessageBody` serializer is not linked into the wasm.
fn encode_ui_channel_body(cbor_bytes: &[u8]) -> Result<Vec<u8>, JsError> {
    encode_ui_channel_body_native(cbor_bytes).map_err(|e| JsError::new(&e))
}

fn encode_ui_channel_body_native(cbor_bytes: &[u8]) -> Result<Vec<u8>, String> {
    tentaflow_codec_core::encode_body_with(
        &[],
        "UiChannelCbor",
        &serde_json::json!({ "$bytes": 0 }),
        &[cbor_bytes],
    )
    .map_err(|e| format!("body encode failed: {e}"))
}

fn parse_json(text: &str, what: &str) -> Result<serde_json::Value, JsError> {
    serde_json::from_str(text).map_err(|e| JsError::new(&format!("invalid {what} json: {e}")))
}

/// Encodes a request the browser holds as JSON through the wire schema, so no
/// typed `Deserialize` of the protocol is linked into the wasm. `path` lists
/// the enclosing variants outermost first, `variant` is the leaf.
fn json_body(path: &[&str], variant: &str, fields: &serde_json::Value) -> Result<Vec<u8>, JsError> {
    tentaflow_codec_core::encode_body(path, variant, fields)
        .map_err(|e| JsError::new(&format!("invalid {variant}: {e}")))
}

/// Encodes a request body from its JSON fields (snake_case wire names).
/// `path` is the dot-joined chain of enclosing variants, outermost first
/// (empty for a top-level `MessageBody` variant); `variant` is the leaf.
#[wasm_bindgen(js_name = encodeBody)]
pub fn encode_body(path: &str, variant: &str, fields_json: &str) -> Result<Vec<u8>, JsError> {
    let path: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    json_body(&path, variant, &parse_json(fields_json, variant)?)
}

/// `encodeBody` for a request with binary fields: the JSON refers to the n-th entry of
/// `blobs` as `{"$bytes": n}`, so a file crosses as a Uint8Array and never as a JSON array.
#[wasm_bindgen(js_name = encodeBodyWithBytes)]
pub fn encode_body_with_bytes(
    path: &str,
    variant: &str,
    fields_json: &str,
    blobs: js_sys::Array,
) -> Result<Vec<u8>, JsError> {
    let path: Vec<&str> = path.split('.').filter(|s| !s.is_empty()).collect();
    let blobs: Vec<Vec<u8>> = blobs
        .iter()
        .map(|blob| js_sys::Uint8Array::new(&blob).to_vec())
        .collect();
    let blob_refs: Vec<&[u8]> = blobs.iter().map(Vec::as_slice).collect();
    tentaflow_codec_core::encode_body_with(
        &path,
        variant,
        &parse_json(fields_json, variant)?,
        &blob_refs,
    )
    .map_err(|e| JsError::new(&format!("invalid {variant}: {e}")))
}

// ---- Mesh read-only views (FAZA 1a) ----

// ---- Sync baseline-adopt admin (FAZA C krok 3 - donor list/start/status/clear) ----

// ---- Mesh write ops (FAZA 1b - pairing/trust/connect/command/network-config) ----

// ---- Catalog + aliasy ----

// ---- SSO / TLS / NGC (FAZA 4) ----

// ---- Catalog: NIM + manifest deploy (FAZA 5) ----

// ---- Meeting VNC tunnel (same-node websockify bridge) ----

// ---- Meeting browser capture (screenshot / DOM snapshot) ----

// ---- Addons + Users (FAZA 6) ----

// ---- Multi-instance: katalog pakietow + operacje na instancjach ----

// =============================================================================
// Addon permissions + OAuth (migracja 38) - encodery request variantow
// =============================================================================

// ---- Audit log screen (Admin only) -------------------------------------

// ----- Benchmark Studio -----

// ----- TentaBus (SUM/tentabus/PLAN.md §6.2) -----

// ----- M2 replication (SUM/tentabus/PLAN-M2.md §1f) -----

// ----- Field policies (SUM/tentabus/POLITYKI-POL.md - F0) -----

// ----- Schema registry (SUM/tentabus/PLAN-F3.md §6) -----

// -----------------------------------------------------------------------------
// Storage admin (Ustawienia → Magazyn danych) - MessageBody::StorageAdminBody.
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Events browser (Zarzadzanie -> Zdarzenia) - MessageBody::EventsBody.
//
// The browse filter is all-optional with a nested keyset cursor, so it crosses
// the boundary as a JSON object (the RoleCatalog precedent) instead of a dozen
// positional `Option<_>` parameters. `origins` keeps its three states apart:
// an absent/null key is NO constraint, an empty array matches NOTHING - the UI
// with every chip switched off must not be read as "show everything".
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// TF→ONNX model conversion (deploy wizard step, ROADMAP Z11) -
// MessageBody::ModelConversionBody.
// -----------------------------------------------------------------------------

// -----------------------------------------------------------------------------
// Node environment identity + config-bundle pull (ROADMAP Z12) -
// MessageBody::EnvironmentPromotionBody.
// -----------------------------------------------------------------------------

// --- Models ---------------------------------------------------------------

// --- Hub ------------------------------------------------------------------

// --- Flows ----------------------------------------------------------------

// --- Services (Krok N2 - packed in `MessageBody::ServiceBody`) -----------

// --- Prompts --------------------------------------------------------------

// --- Meeting Bot ----------------------------------------------------------

// --- Registries -----------------------------------------------------------

// --- TTS rules ------------------------------------------------------------

// --- PII rules ------------------------------------------------------------

// --- Fast-path ------------------------------------------------------------

// --- Settings (multi-entry) -----------------------------------------------

// --- Model / alias access control (F1a §6.6) ------------------------------

// =============================================================================
// MessageBody decode (zwraca JS object z variant tag + polami)
// =============================================================================

/// Sets a fixed property name; the name crosses the boundary once per page.
fn set(obj: &js_sys::Object, key: &'static str, value: JsValue) {
    let _ = js_sys::Reflect::set(obj, &interned(key), &value);
}

/// Sets a property whose name comes from the data (map keys, i18n keys).
fn set_dyn(obj: &js_sys::Object, key: &str, value: JsValue) {
    let _ = js_sys::Reflect::set(obj, &JsValue::from_str(key), &value);
}

fn set_js(obj: &js_sys::Object, key: &JsValue, value: &JsValue) {
    let _ = js_sys::Reflect::set(obj, key, value);
}

/// Project a RAW canonical LiDAR frame (36-byte LE header + packed f32 body - the
/// bytes carried verbatim in a `StreamFrame.data` push) into the JS shape the
/// dashboard LiDAR consumer (L3a freshness) and the wgpu renderer (L4) expect.
/// The frame is parsed via the single source-of-truth header decoder
/// (`tentaflow_sdk_spec::LidarFrameHeader::decode_header`) so the fixed header
/// layout is never duplicated in JS. The returned object carries both the parsed
/// scalar fields and the raw/typed-array bodies: L3a reads `frameSeq`/`pointCount`
/// for freshness, L4 uploads `points` (world-space XYZ as a Float32Array, decoded
/// from whichever body layout the header declares) / `raw` (the full frame) to the
/// GPU. A malformed/short frame yields `{hasFrame: false}` rather than a fabricated
/// partial cloud.
fn lidar_frame_to_js(bytes: &[u8]) -> JsValue {
    use tentaflow_sdk_spec::{LidarFrameHeader, LIDAR_HEADER_LEN};
    let obj = js_sys::Object::new();
    let Some(header) = LidarFrameHeader::decode_header(bytes) else {
        set(&obj, "hasFrame", false.into());
        return obj.into();
    };
    // A frame is only "present" if the FULL declared body is actually here. An
    // unknown layout / overflowing `point_count` (`body_len() == None`) or a
    // short read (buffer ends before the declared frame) is treated as NO frame
    // rather than fabricating a clamped, mismatched cloud - `pointCount` must
    // always equal `points.length / layout`. Attacker-controlled bytes can only
    // reach the `{hasFrame:false}` path here; no `unwrap`/panic.
    let Some(body_len) = header.body_len() else {
        set(&obj, "hasFrame", false.into());
        return obj.into();
    };
    // Cap the inflate target derived from the (untrusted) header. The LZ4 path
    // allocates `body_len` zeroed bytes BEFORE validating the compressed input, so
    // a hostile header (huge point_count, tiny body) could otherwise OOM the tab.
    // 64 MiB covers any real frame (~0.5 MB) with vast headroom; larger = reject.
    const LIDAR_MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
    if body_len > LIDAR_MAX_BODY_BYTES {
        set(&obj, "hasFrame", false.into());
        return obj.into();
    }
    // Acquire the UNCOMPRESSED body: inflate the LZ4 block when flagged, else take
    // the declared slice. Either way `body.len() == body_len` afterward; a corrupt
    // block or short buffer yields `{hasFrame:false}` (never a partial cloud).
    let inflated;
    let body: &[u8] = if header.lz4_body() {
        match lz4_flex::block::decompress(&bytes[LIDAR_HEADER_LEN..], body_len) {
            Ok(d) if d.len() == body_len => {
                inflated = d;
                &inflated
            }
            _ => {
                set(&obj, "hasFrame", false.into());
                return obj.into();
            }
        }
    } else {
        let frame_end = LIDAR_HEADER_LEN + body_len;
        if bytes.len() < frame_end {
            set(&obj, "hasFrame", false.into());
            return obj.into();
        }
        &bytes[LIDAR_HEADER_LEN..frame_end]
    };
    set(&obj, "hasFrame", true.into());
    set(&obj, "frameSeq", header.frame_seq.into());
    set(&obj, "pointCount", header.point_count.into());
    set(&obj, "layout", header.layout.into());
    set(&obj, "resolution", header.resolution.into());
    let origin = js_sys::Array::new();
    for v in &header.origin {
        origin.push(&JsValue::from(*v as f64));
    }
    set(&obj, "origin", origin.into());
    set(&obj, "timestampUs", (header.timestamp_us as f64).into());
    set(&obj, "hostSendUs", (header.host_send_us as f64).into());
    // World-space XYZ as a Float32Array (what the renderer uploads). We build a
    // Rust `Vec<f32>` first and hand it over with a SINGLE bulk `Float32Array::from`
    // copy - per-element `set_index` across the wasm/JS boundary was the dominant
    // decode cost. For the packed-i16 grid layout we reconstruct world meters here
    // (`idx * resolution + origin`); for the f32 layouts the body is copied as-is.
    let floats: Vec<f32> = if header.layout == tentaflow_sdk_spec::LIDAR_LAYOUT_XYZ_I16_PLANAR {
        // Planar i16 grid: all ix, then all iy, then all iz. Reconstruct world
        // meters as `idx * resolution + origin` into interleaved XYZ for the GPU.
        let n = header.point_count as usize;
        let res = header.resolution;
        let [ox, oy, oz] = header.origin;
        let iy_base = n * 2;
        let iz_base = n * 4;
        let rd = |o: usize| i16::from_le_bytes([body[o], body[o + 1]]) as f32;
        let mut v = Vec::with_capacity(n * 3);
        for p in 0..n {
            v.push(rd(p * 2) * res + ox);
            v.push(rd(iy_base + p * 2) * res + oy);
            v.push(rd(iz_base + p * 2) * res + oz);
        }
        v
    } else {
        // f32 layouts (XYZ / XYZI): body is already little-endian f32 scalars.
        let count = body_len / 4;
        let mut v = Vec::with_capacity(count);
        for i in 0..count {
            let off = i * 4;
            v.push(f32::from_le_bytes([
                body[off],
                body[off + 1],
                body[off + 2],
                body[off + 3],
            ]));
        }
        v
    };
    set(
        &obj,
        "points",
        js_sys::Float32Array::from(&floats[..]).into(),
    );
    obj.into()
}

/// Decode the RAW canonical LiDAR frame bytes pushed in a `StreamFrame.data`
/// (L3a real-time PUSH stream `streamId = "lidar:<robot_id>"`) into the JS frame
/// projection. Reuses the sdk-spec header layout via `lidar_frame_to_js`; a
/// malformed/short frame returns `{hasFrame: false}` (no panic).
#[wasm_bindgen(js_name = decodeLidarFrame)]
pub fn decode_lidar_frame(bytes: &[u8]) -> JsValue {
    lidar_frame_to_js(bytes)
}

// =============================================================================
// Testy native - wolaja pure-Rust inner functions (bez wasm-bindgen JS shimow).
// Testy WASM-specyficzne (wasm-bindgen-test) doda sie pozniej gdy w CI bedziemy
// mieli wasm-pack test runner.
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::message_body::MessageBody;

    #[test]
    fn protocol_schema_version_matches() {
        assert_eq!(PROTOCOL_SCHEMA_VERSION, tentaflow_protocol::SCHEMA_VERSION);
    }

    #[test]
    fn roundtrip_envelope_with_model_list_request() {
        let body = tentaflow_protocol::cbor::encode(&MessageBody::ModelListRequest).unwrap();
        let frame = encode_envelope_direct_inner(42, 1, message_kind::META_HEARTBEAT, body.clone())
            .unwrap();
        let env = tentaflow_protocol::cbor::decode::<Envelope>(&frame).unwrap();
        assert_eq!(env.correlation_id, 42);
        assert_eq!(env.sequence, 1);
        assert!(matches!(env.routing, Routing::Direct));
        assert_eq!(env.body, body);
    }

    #[test]
    fn validate_frame_accepts_good_and_rejects_bad() {
        let body = tentaflow_protocol::cbor::encode(&MessageBody::ModelListRequest).unwrap();
        let frame = encode_envelope_direct_inner(1, 1, 0xF001, body).unwrap();
        assert!(tentaflow_protocol::cbor::decode::<Envelope>(&frame).is_ok());
        assert!(tentaflow_protocol::cbor::decode::<Envelope>(&[]).is_err());
        assert!(tentaflow_protocol::cbor::decode::<Envelope>(&[0u8; 8]).is_err());
        assert!(tentaflow_protocol::cbor::decode::<Envelope>(&frame[..frame.len() / 2]).is_err());
    }

    #[test]
    fn ui_channel_body_matches_the_typed_encoding() {
        let raw = [1u8, 2, 3, 250];
        let schema = encode_ui_channel_body_native(&raw).unwrap();
        let typed =
            tentaflow_protocol::cbor::encode(&MessageBody::UiChannelCbor(raw.to_vec())).unwrap();
        assert_eq!(schema, typed);
    }

    /// The Batch projection walks `batch_payloads`; a CollectionDelta inside
    /// a Batch must survive the decode the wasm export runs, in member order.
    #[test]
    fn batch_payloads_keep_collection_delta_in_member_order() {
        use tentaflow_sdk_spec::protocol::ui::collection::CollectionDelta;
        use tentaflow_sdk_spec::protocol::ui::state::StateReset;
        use tentaflow_sdk_spec::protocol::value::Value;
        use tentaflow_sdk_spec::{Batch, BatchMember, UiPayload, UiTag};

        let delta = UiPayload::CollectionDelta(CollectionDelta {
            addon_id: "notes".into(),
            panel_id: "main".into(),
            panel_epoch: 3,
            collection_id: "notes".into(),
            base_seq: 4,
            seq: 5,
            upserts: vec![Value::Map(vec![(
                Value::Text("id".into()),
                Value::Text("n1".into()),
            )])],
            removes: vec!["n2".into()],
            reset: false,
            final_chunk: true,
        });
        let reset = UiPayload::StateReset(StateReset {
            addon_id: "notes".into(),
            panel_id: "main".into(),
            panel_epoch: 3,
            new_revision: 0,
        });
        let batch = UiPayload::Batch(Batch {
            atomic: true,
            members: vec![
                BatchMember {
                    tag: UiTag::StateReset,
                    body: reset.clone(),
                },
                BatchMember {
                    tag: UiTag::CollectionDelta,
                    body: delta.clone(),
                },
            ],
        });
        let bytes = minicbor::to_vec(&batch).unwrap();
        // Same decode as `decodeUiPayload`.
        let UiPayload::Batch(decoded) = minicbor::decode::<UiPayload>(&bytes).unwrap() else {
            panic!("expected a Batch");
        };
        assert!(decoded.atomic);
        assert_eq!(batch_payloads(decoded), vec![reset, delta]);
    }

    /// An atomic Batch is refused whole for a template no layout renders yet
    /// (a later patch may instantiate it) and for one component count over
    /// layout and templates together.
    #[test]
    fn atomic_batch_check_walks_every_declared_template() {
        use tentaflow_sdk_spec::protocol::ui::component::{Component, FieldMap};
        use tentaflow_sdk_spec::protocol::ui::layout::atomic::Spacer;
        use tentaflow_sdk_spec::protocol::ui::panel::{PanelShell, TemplateDecl};
        use tentaflow_sdk_spec::protocol::ui::tokens::{Spacing, SpacerAxis};
        use tentaflow_sdk_spec::{Batch, BatchMember, UiPayload, UiTag};

        let spacer = |id: &str| {
            Spacer { size: Spacing::Sm, axis: SpacerAxis::Both }
                .into_component(id)
                .unwrap()
        };
        let batch = |templates: Vec<Component>| Batch {
            atomic: true,
            members: vec![BatchMember {
                tag: UiTag::PanelShell,
                body: UiPayload::PanelShell(PanelShell {
                    addon_id: "a".into(),
                    panel_id: "p".into(),
                    panel_epoch: 1,
                    layout: spacer("root"),
                    slots: vec![],
                    initial_state: vec![],
                    initial_commands: vec![],
                    ui: None,
                    templates: templates
                        .into_iter()
                        .enumerate()
                        .map(|(i, root)| TemplateDecl { id: format!("t{i}"), root })
                        .collect(),
                    collections: vec![],
                    i18n: None,
                    shortcuts: vec![],
                    palette: None,
                    client: None,
                    client_unavailable: None,
                }),
            }],
        };
        assert_eq!(atomic_batch_check(&batch(vec![spacer("s")])), Ok(()));
        let without_size = Component { fields: FieldMap(vec![]), ..spacer("s") };
        assert!(atomic_batch_check(&batch(vec![without_size])).is_err());
        let many: Vec<Component> = (0..1000).map(|i| spacer(&format!("s{i}"))).collect();
        assert!(atomic_batch_check(&batch(many)).is_err());
    }

    #[test]
    fn body_encode_decode_round_trip_native() {
        let body = MessageBody::MetaHeartbeat {
            sent_at_epoch: 1_700_000_000,
        };
        let bytes = tentaflow_protocol::cbor::encode(&body).unwrap();
        let decoded = tentaflow_protocol::cbor::decode::<MessageBody>(&bytes).unwrap();
        assert_eq!(decoded, body);
    }
}

// =============================================================================
// UI Channel CBOR (Faza 6 Krok 4) - `MessageBody::UiChannelCbor(Vec<u8>)`.
// The CBOR bytes are opaque to the outer MessageBody; the browser JS codec encodes
// the UiPayload as CBOR itself and wraps it in this variant for transport.
// =============================================================================

/// Wraps raw CBOR bytes in `MessageBody::UiChannelCbor` for binary WS transport.
#[wasm_bindgen(js_name = encodeUiChannelCbor)]
pub fn encode_ui_channel_cbor(cbor_bytes: &[u8]) -> Result<Vec<u8>, JsError> {
    encode_ui_channel_body(cbor_bytes)
}

/// Encode PanelOpen into MessageBody::UiChannelCbor frame. `resume_json`
/// is what this page kept of the panel: `{"cursors": [...], "ui": {...}}`,
/// either key optional (see [`parse_collection_cursors`], [`parse_ui_state`]).
#[wasm_bindgen(js_name = encodeUiPanelOpen)]
pub fn encode_ui_panel_open(
    addon_id: String,
    panel_id: String,
    locale: String,
    theme: String,
    viewport_width: u32,
    viewport_height: u32,
    resume_json: Option<String>,
) -> Result<Vec<u8>, JsError> {
    use tentaflow_sdk_spec::protocol::ui::panel::{PanelOpen, PanelOpenContext, Viewport};
    use tentaflow_sdk_spec::UiPayload;

    let resume: serde_json::Value = match resume_json.as_deref() {
        Some(text) => {
            serde_json::from_str(text).map_err(|e| JsError::new(&format!("panel resume: {e}")))?
        }
        None => serde_json::Value::Null,
    };
    let collection_cursors = match resume.get("cursors") {
        Some(v) => parse_collection_cursors(v).map_err(|e| JsError::new(&e))?,
        None => Vec::new(),
    };
    let ui_state = match resume.get("ui") {
        Some(v) => parse_ui_state(v).map_err(|e| JsError::new(&e))?,
        None => Vec::new(),
    };

    let payload = UiPayload::PanelOpen(PanelOpen {
        addon_id,
        panel_id,
        ctx: PanelOpenContext {
            user_id: String::new(),
            locale,
            theme,
            viewport: Viewport {
                width_px: viewport_width,
                height_px: viewport_height,
                density: 1.0,
            },
            deep_link: None,
            prefers_reduced_motion: false,
            prefers_high_contrast: false,
            assigned_epoch: 0,
            collection_cursors,
            ui_state,
        },
    });

    encode_ui_payload_inner(&payload)
}

/// `{"__ui.active_tab": "n1", ...}` - the panel's persisted `__ui` values
/// keyed by their dotted path (the spelling `include_state` uses); every
/// segment travels as a map key. Core filters and caps them.
fn parse_ui_state(
    v: &serde_json::Value,
) -> Result<Vec<tentaflow_sdk_spec::protocol::ui::slot::StateEntry>, String> {
    use tentaflow_sdk_spec::protocol::ui::bind::{PathSegment, StatePath};
    use tentaflow_sdk_spec::protocol::ui::slot::StateEntry;
    let map = v.as_object().ok_or("ui state: expected an object")?;
    Ok(map
        .iter()
        .map(|(dotted, value)| StateEntry {
            path: StatePath::new(
                dotted
                    .split('.')
                    .map(|s| PathSegment::Key(s.to_string()))
                    .collect(),
            ),
            value: json_value_to_cbor_value(value.clone()),
        })
        .collect())
}

/// `[{"collectionId": "notes", "seq": 42}, ...]` - the client's last seen
/// seq per collection, as kept by its collection store.
fn parse_collection_cursors(
    v: &serde_json::Value,
) -> Result<Vec<tentaflow_sdk_spec::protocol::ui::collection::CollectionCursor>, String> {
    use tentaflow_sdk_spec::protocol::ui::collection::CollectionCursor;
    let items = v
        .as_array()
        .ok_or("collection cursors: expected an array")?;
    items
        .iter()
        .map(|item| {
            let collection_id = item
                .get("collectionId")
                .and_then(serde_json::Value::as_str)
                .ok_or("collection cursor: collectionId must be a string")?;
            let seq = item
                .get("seq")
                .and_then(serde_json::Value::as_u64)
                .ok_or("collection cursor: seq must be a non-negative integer")?;
            Ok(CollectionCursor {
                collection_id: collection_id.to_owned(),
                seq,
            })
        })
        .collect()
}

/// Diacritic fold table shared with Core: `[[letter, folded], ...]`, sorted
/// by code point. The client folds item text and the search query with it,
/// so a search for "zolw" finds "Żółw" exactly as server-side search does.
#[wasm_bindgen(js_name = foldTable)]
pub fn fold_table() -> JsValue {
    let arr = js_sys::Array::new();
    for (c, folded) in tentaflow_sdk_spec::fold::FOLD_TABLE {
        let pair = js_sys::Array::new();
        pair.push(&c.to_string().into());
        pair.push(&(*folded).into());
        arr.push(&pair.into());
    }
    arr.into()
}

/// Encode PanelClose into MessageBody::UiChannelCbor frame. `open_intent`
/// (undefined/null = absent) withdraws a PanelOpen that has no shell yet.
#[wasm_bindgen(js_name = encodeUiPanelClose)]
pub fn encode_ui_panel_close(
    addon_id: String,
    panel_id: String,
    panel_epoch: u64,
    open_intent: Option<u64>,
) -> Result<Vec<u8>, JsError> {
    use tentaflow_sdk_spec::protocol::ui::panel::{CloseReason, PanelClose};
    use tentaflow_sdk_spec::UiPayload;

    let payload = UiPayload::PanelClose(PanelClose {
        addon_id,
        panel_id,
        panel_epoch,
        reason: CloseReason::UserNavigated,
        open_intent,
    });

    encode_ui_payload_inner(&payload)
}

/// Encode Action into MessageBody::UiChannelCbor frame.
#[wasm_bindgen(js_name = encodeUiAction)]
pub fn encode_ui_action(
    addon_id: String,
    panel_id: String,
    panel_epoch: u64,
    action_id: String,
    params_json: String,
) -> Result<Vec<u8>, JsError> {
    use tentaflow_sdk_spec::protocol::ui::action::Action;
    use tentaflow_sdk_spec::UiPayload;

    let payload = UiPayload::Action(Action {
        addon_id,
        panel_id,
        panel_epoch,
        action_id,
        params: json_to_cbor_map(&params_json)?,
        form_values: None,
        user_gesture: true,
        client_action_id: tentaflow_sdk_spec::protocol::ids::ClientActionId::from_bytes(
            random_16_bytes(),
        ),
    });

    encode_ui_payload_inner(&payload)
}

/// Encode ServerCall (§5.1) into MessageBody::UiChannelCbor frame. `args`
/// are the module's encoded arguments, passed through untouched;
/// `idempotency_key` (16 bytes, only for a mutating function) and
/// `user_gesture` are set by the page host, never by the module.
#[wasm_bindgen(js_name = encodeUiServerCall)]
pub fn encode_ui_server_call(
    addon_id: String,
    panel_id: String,
    panel_epoch: u64,
    name: String,
    args: Vec<u8>,
    idempotency_key: Option<Vec<u8>>,
    user_gesture: bool,
) -> Result<Vec<u8>, JsError> {
    use tentaflow_sdk_spec::protocol::ids::IdempotencyKey;
    use tentaflow_sdk_spec::protocol::ui::action::ServerCall;
    use tentaflow_sdk_spec::UiPayload;

    let idempotency_key = match idempotency_key {
        Some(key) => Some(IdempotencyKey::from_bytes(
            key.try_into()
                .map_err(|_| JsError::new("idempotency key must be 16 bytes"))?,
        )),
        None => None,
    };
    encode_ui_payload_inner(&UiPayload::ServerCall(ServerCall {
        addon_id,
        panel_id,
        panel_epoch,
        name,
        args,
        idempotency_key,
        user_gesture,
    }))
}

/// A `Handler` a client module hands `run_local`, projected like the
/// handlers of a shell. The client validator checked the bytes first.
#[wasm_bindgen(js_name = decodeUiHandler)]
pub fn decode_ui_handler(cbor_bytes: &[u8]) -> Result<JsValue, JsError> {
    let h: tentaflow_sdk_spec::protocol::ui::handler::Handler =
        minicbor::decode(cbor_bytes).map_err(|e| JsError::new(&format!("Handler: {e}")))?;
    handler_to_js(&h).map_err(|e| JsError::new(&e))
}

/// `Array<PatchOp>` of a client module's `state_write`, in the shape of a
/// StatePatch's ops. The client validator checked the bytes first.
#[wasm_bindgen(js_name = decodeUiPatchOps)]
pub fn decode_ui_patch_ops(cbor_bytes: &[u8]) -> Result<JsValue, JsError> {
    let ops: Vec<tentaflow_sdk_spec::protocol::ui::patch::PatchOp> =
        minicbor::decode(cbor_bytes).map_err(|e| JsError::new(&format!("PatchOp: {e}")))?;
    patch_ops_to_js(&ops)
}

/// `ClientCollectionQuery` of a client module's `collection_query`, read
/// strictly: `{collection, limit, query}` with `query` in the List query
/// shape the collection store reads.
#[wasm_bindgen(js_name = decodeClientCollectionQuery)]
pub fn decode_client_collection_query(cbor_bytes: &[u8]) -> Result<JsValue, JsError> {
    use tentaflow_sdk_spec::protocol::ui::client_module::{decode_exact, ClientCollectionQuery};
    let q: ClientCollectionQuery =
        decode_exact(cbor_bytes).map_err(|e| JsError::new(&format!("collection query: {e}")))?;
    let query = tentaflow_sdk_spec::protocol::ui::typed_field::encode_to_value(&q.query)
        .map_err(|e| JsError::new(&format!("collection query: {e}")))?;
    let projected = with_plans(|plans| {
        let ty = plans.wire("Inline<CollectionQuery>")?;
        project(&query, &ty, plans)
    })
    .map_err(|e| JsError::new(&e))?;
    let obj = js_sys::Object::new();
    set(&obj, "collection", q.collection.into());
    set(&obj, "limit", q.limit.into());
    set(&obj, "query", projected);
    Ok(obj.into())
}

/// Convert Vec<StateEntry> directly to JS array (no CBOR round-trip).
fn state_entries_to_js(
    entries: &[tentaflow_sdk_spec::protocol::ui::slot::StateEntry],
) -> Result<JsValue, JsError> {
    let arr = js_sys::Array::new();
    for entry in entries {
        let obj = js_sys::Object::new();
        set(
            &obj,
            "path",
            state_path_to_js(&entry.path).map_err(|e| JsError::new(&e))?,
        );
        set(
            &obj,
            "value",
            value_to_js(&entry.value).map_err(|e| JsError::new(&e))?,
        );
        arr.push(&obj.into());
    }
    Ok(arr.into())
}

/// Convert Vec<PatchOp> directly to JS array (no CBOR round-trip).
fn patch_ops_to_js(
    ops: &[tentaflow_sdk_spec::protocol::ui::patch::PatchOp],
) -> Result<JsValue, JsError> {
    patch_ops_to_js_array(ops).map_err(|e| JsError::new(&e))
}

/// `{path, op: {kind, ...}}`: StateStore.applyOpInPlace expects `op` as the
/// PatchOpKind object with the variant payload nested inside it; a string
/// `op` with sibling fields is rejected client-side.
fn patch_op_to_js(
    op: &tentaflow_sdk_spec::protocol::ui::patch::PatchOp,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::patch::PatchOpKind;
    let obj = js_sys::Object::new();
    set(&obj, "path", state_path_to_js(&op.path)?);
    let op_obj = js_sys::Object::new();
    let kind = |name: &'static str| set(&op_obj, "kind", interned(name));
    match &op.op {
        PatchOpKind::Set { value } => {
            kind("set");
            set(&op_obj, "value", value_to_js(value)?);
        }
        PatchOpKind::Delete => kind("delete"),
        PatchOpKind::AppendArray { value } => {
            kind("append_array");
            set(&op_obj, "value", value_to_js(value)?);
        }
        PatchOpKind::PrependArray { value } => {
            kind("prepend_array");
            set(&op_obj, "value", value_to_js(value)?);
        }
        PatchOpKind::InsertArray { index, value } => {
            kind("insert_array");
            set(&op_obj, "index", u64::from(*index).into());
            set(&op_obj, "value", value_to_js(value)?);
        }
        PatchOpKind::RemoveArray { index } => {
            kind("remove_array");
            set(&op_obj, "index", u64::from(*index).into());
        }
        PatchOpKind::MergeMap { value } => {
            kind("merge_map");
            set(&op_obj, "value", cbor_map_to_js(value)?);
        }
        PatchOpKind::Increment { delta } => {
            kind("increment");
            set(&op_obj, "delta", (*delta).into());
        }
    }
    set(&obj, "op", op_obj.into());
    Ok(obj.into())
}

/// `{kind, ...}`; integers are BigInt like every other integer `value_to_js` projects.
fn validation_rule_to_js(
    r: &tentaflow_sdk_spec::protocol::ui::validation::ValidationRule,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::validation::ValidationRule;
    let obj = js_sys::Object::new();
    let kind = |name: &'static str| set(&obj, "kind", interned(name));
    let opt = |key: &'static str, v: &Option<String>| {
        if let Some(v) = v {
            set(&obj, key, v.as_str().into());
        }
    };
    match r {
        ValidationRule::Required => kind("required"),
        ValidationRule::MinLength { value } => {
            kind("min_length");
            set(&obj, "value", u64::from(*value).into());
        }
        ValidationRule::MaxLength { value } => {
            kind("max_length");
            set(&obj, "value", u64::from(*value).into());
        }
        ValidationRule::Min { value } => {
            kind("min");
            set(&obj, "value", (*value).into());
        }
        ValidationRule::Max { value } => {
            kind("max");
            set(&obj, "value", (*value).into());
        }
        ValidationRule::Pattern { regex } => {
            kind("pattern");
            set(&obj, "regex", regex.as_str().into());
        }
        ValidationRule::Email => kind("email"),
        ValidationRule::Url { schemes } => {
            kind("url");
            let arr = js_sys::Array::new();
            for scheme in schemes {
                arr.push(&scheme.as_str().into());
            }
            set(&obj, "schemes", arr.into());
        }
        ValidationRule::Iban => kind("iban"),
        ValidationRule::Phone { region } => {
            kind("phone");
            opt("region", region);
        }
        ValidationRule::Uuid => kind("uuid"),
        ValidationRule::DateRange { min, max } => {
            kind("date_range");
            opt("min", min);
            opt("max", max);
        }
        ValidationRule::Custom { id, params } => {
            kind("custom");
            set(&obj, "id", id.as_str().into());
            if let Some(params) = params {
                set(&obj, "params", cbor_map_to_js(params)?);
            }
        }
    }
    Ok(obj.into())
}

/// `{kind, ...}` with style enums as their names.
fn value_format_to_js(
    f: &tentaflow_sdk_spec::protocol::ui::value_format::ValueFormat,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::value_format::ValueFormat;
    let obj = js_sys::Object::new();
    let kind = |name: &'static str| set(&obj, "kind", interned(name));
    match f {
        ValueFormat::Number {
            decimals,
            thousands_sep,
        } => {
            kind("number");
            set(&obj, "decimals", u64::from(*decimals).into());
            set(&obj, "thousands_sep", (*thousands_sep).into());
        }
        ValueFormat::Currency { code } => {
            kind("currency");
            set(&obj, "code", code.as_str().into());
        }
        ValueFormat::Percent { decimals } => {
            kind("percent");
            set(&obj, "decimals", u64::from(*decimals).into());
        }
        ValueFormat::Bytes { base } => {
            kind("bytes");
            set(&obj, "base", interned(base.as_str()));
        }
        ValueFormat::Duration { style } => {
            kind("duration");
            set(&obj, "style", interned(style.as_str()));
        }
        ValueFormat::Date { style } => {
            kind("date");
            set(&obj, "style", interned(style.as_str()));
        }
        ValueFormat::Time { style } => {
            kind("time");
            set(&obj, "style", interned(style.as_str()));
        }
        ValueFormat::DateTime { style } => {
            kind("datetime");
            set(&obj, "style", interned(style.as_str()));
        }
        ValueFormat::Relative => kind("relative"),
        ValueFormat::Plain => kind("plain"),
    }
    Ok(obj.into())
}

/// Decode UI channel CBOR payload into a JS-friendly object.
#[wasm_bindgen(js_name = decodeUiPayload)]
pub fn decode_ui_payload(cbor_bytes: &[u8]) -> Result<JsValue, JsError> {
    let payload: tentaflow_sdk_spec::UiPayload =
        minicbor::decode(cbor_bytes).map_err(|e| JsError::new(&format!("CBOR decode: {e}")))?;
    ui_payload_to_js(payload)
}

/// Decode the bytes of `MessageBody::UiChannelEnvelope` (an `Envelope<UiPayload>`)
/// into `{ msgId, correlationId, basisSeq, payload }`. `payload` has the shape of
/// `decodeUiPayload`; an absent `correlationId` / `basisSeq` is `null`. Integers
/// follow the body rule: Number up to 2^53-1, BigInt beyond.
#[wasm_bindgen(js_name = decodeUiEnvelope)]
pub fn decode_ui_envelope(cbor_bytes: &[u8]) -> Result<JsValue, JsError> {
    use tentaflow_sdk_spec::protocol::envelope::{Channel, Envelope};

    let envelope: Envelope<tentaflow_sdk_spec::UiPayload> =
        minicbor::decode(cbor_bytes).map_err(|e| JsError::new(&format!("CBOR decode: {e}")))?;
    if envelope.channel != Channel::Ui {
        return Err(JsError::new("UI envelope carries a non-UI channel"));
    }
    let optional_u64 = |v: Option<u64>| v.map_or(JsValue::NULL, u64_to_js);

    let obj = js_sys::Object::new();
    set(&obj, "msgId", u64_to_js(envelope.msg_id));
    set(&obj, "correlationId", optional_u64(envelope.correlation_id));
    set(&obj, "basisSeq", optional_u64(envelope.basis_seq));
    set(&obj, "payload", ui_payload_to_js(envelope.payload)?);
    Ok(obj.into())
}

/// Inner payloads of a Batch in wire order. The member tag is not kept: the
/// spec decoder already checked it against the body, and the projection of
/// the body carries the same `tag`.
fn batch_payloads(batch: tentaflow_sdk_spec::Batch) -> Vec<tentaflow_sdk_spec::UiPayload> {
    batch.members.into_iter().map(|m| m.body).collect()
}

/// An atomic Batch is committed whole or not at all (§5.3), so every tree it
/// carries goes through Core's schema walk first (`walk_shell` for a shell:
/// layout, static slots and every template in one 1000-component count;
/// `walk_component` for a slot fragment): depth, known tags and fields, enum
/// and union shapes, and the required fields of each component, which the
/// typed decoder and the renderers need. `validate_shell`'s own rules
/// (references, handlers, sibling ids, the catalog's field limits) stay
/// Core's: linking its validator would take the codec past its size budget,
/// and the renderers check the limits from the table generated out of the
/// same `limits.rs`. The first refusal is returned; the page then commits
/// nothing and resyncs.
fn atomic_batch_check(batch: &tentaflow_sdk_spec::Batch) -> Result<(), String> {
    use tentaflow_sdk_spec::protocol::ui::walk::{walk_component, walk_shell};
    use tentaflow_sdk_spec::UiPayload;
    for member in &batch.members {
        let mut required = TreeScan::default();
        match &member.body {
            UiPayload::PanelShell(shell) => {
                walk_shell(shell, &mut required).map_err(|e| e.to_string())?;
            }
            UiPayload::SlotContent(content) => {
                walk_component(&content.fragment, false, &mut required)
                    .map_err(|e| e.to_string())?;
            }
            _ => continue,
        }
        if let Some(missing) = required.missing {
            return Err(missing);
        }
    }
    Ok(())
}

/// One walk of a tree, for what the page needs from it: the first component
/// without a field its schema requires (`missing`) and, when `lanes` is set,
/// a `Map` of action id -> lane name for every backend action the tree
/// declares (a Map, since an id such as `__proto__` is a valid key), the
/// declaration read last deciding, as Core keeps them per panel
/// (`declared_actions`): the page waits for an action's ack by the lane Core
/// runs it on, not by the lane of the button that sent it. One visitor keeps
/// the walker monomorphized once (codec size budget).
#[derive(Default)]
struct TreeScan {
    missing: Option<String>,
    lanes: Option<js_sys::Map>,
}

impl TreeScan {
    fn lanes() -> Self {
        Self {
            missing: None,
            lanes: Some(js_sys::Map::new()),
        }
    }

    fn lane(&self, action_id: &str, lane: tentaflow_sdk_spec::protocol::ui::handler::ActionLane) {
        if let Some(lanes) = &self.lanes {
            if !action_id.is_empty() {
                lanes.set(&JsValue::from_str(action_id), &interned(lane.as_str()));
            }
        }
    }
}

impl tentaflow_sdk_spec::protocol::ui::walk::TreeVisitor for TreeScan {
    fn component(
        &mut self,
        c: &tentaflow_sdk_spec::protocol::ui::component::Component,
        _ctx: &tentaflow_sdk_spec::protocol::ui::walk::WalkContext,
    ) {
        if self.missing.is_some() {
            return;
        }
        let Some(meta) = tentaflow_sdk_spec::protocol::ui::schema::ALL_COMPONENTS
            .iter()
            .find(|m| m.tag == c.tag)
        else {
            return;
        };
        if let Some(f) = meta
            .fields
            .iter()
            .find(|f| f.required && !c.fields.0.iter().any(|(k, _)| *k == f.key))
        {
            self.missing = Some(format!("{} {:?} without {}", meta.name, c.id, f.name));
        }
    }

    fn handler(
        &mut self,
        h: &tentaflow_sdk_spec::protocol::ui::handler::Handler,
        _site: &tentaflow_sdk_spec::protocol::ui::walk::Site<'_>,
        _nested: bool,
        _ctx: &tentaflow_sdk_spec::protocol::ui::walk::WalkContext,
    ) {
        use tentaflow_sdk_spec::protocol::ui::handler::Handler;
        if let Handler::Backend {
            action_id, lane, ..
        }
        | Handler::Both {
            action_id, lane, ..
        } = h
        {
            self.lane(action_id, *lane);
        }
    }

    fn declared_action(
        &mut self,
        id: &str,
        lane: tentaflow_sdk_spec::protocol::ui::handler::ActionLane,
        _site: &tentaflow_sdk_spec::protocol::ui::walk::Site<'_>,
        _ctx: &tentaflow_sdk_spec::protocol::ui::walk::WalkContext,
    ) {
        self.lane(id, lane);
    }
}

fn u64_to_js(value: u64) -> JsValue {
    body::int_to_js(tentaflow_codec_core::int_repr(
        ciborium::value::Integer::from(value),
    ))
}

fn ui_payload_to_js(payload: tentaflow_sdk_spec::UiPayload) -> Result<JsValue, JsError> {
    use tentaflow_sdk_spec::UiPayload;

    let obj = js_sys::Object::new();
    let tag = payload.tag().as_u16();
    set(&obj, "tag", tag.into());

    match payload {
        UiPayload::PanelOpen(p) => {
            set(&obj, "addonId", p.addon_id.into());
            set(&obj, "panelId", p.panel_id.into());
            set(&obj, "assignedEpoch", p.ctx.assigned_epoch.into());
        }
        UiPayload::PanelShell(s) => {
            CLIENT_SCAN.with(|scan| *scan.borrow_mut() = Some(ClientScan::default()));
            {
                use tentaflow_sdk_spec::protocol::ui::walk::walk_shell;
                let mut scan = TreeScan::lanes();
                // A shell that fails the walk is refused by the renderer anyway.
                let _ = walk_shell(&s, &mut scan);
                set(
                    &obj,
                    "actionLanes",
                    scan.lanes.map_or(JsValue::NULL, JsValue::from),
                );
            }
            set(&obj, "addonId", s.addon_id.as_str().into());
            set(&obj, "panelId", s.panel_id.as_str().into());
            set(&obj, "panelEpoch", s.panel_epoch.into());
            // Layout Component decoded directly to JS - no re-encode round-trip
            set(
                &obj,
                "layout",
                component_to_js(&s.layout).map_err(|e| JsError::new(&e))?,
            );
            let slots = js_sys::Array::new();
            for slot in &s.slots {
                let s_obj = js_sys::Object::new();
                set(&s_obj, "id", slot.id.clone().into());
                // Emit the full slot policy so the JS SlotManager can apply
                // default-state/visibility/cache rules and so addon-app can
                // detect overlay slots (modal/drawer) and skip the static
                // container - id alone makes every slot look like main content.
                set(&s_obj, "semantics", slot.semantics.as_str().into());
                set(
                    &s_obj,
                    "default_state",
                    slot_default_to_js(&slot.default_state).map_err(|e| JsError::new(&e))?,
                );
                set(
                    &s_obj,
                    "cache_policy",
                    cache_policy_to_js(&slot.cache_policy)?,
                );
                set(
                    &s_obj,
                    "visibility",
                    slot_visibility_to_js(&slot.visibility)?,
                );
                if let Some(max) = slot.max_payload_bytes {
                    set(&s_obj, "max_payload_bytes", max.into());
                }
                if let Some(owner) = slot.owner {
                    set(&s_obj, "owner", owner.as_str().into());
                }
                slots.push(&s_obj.into());
            }
            set(&obj, "slots", slots.into());
            // Initial state entries decoded directly to JS array
            set(&obj, "initialState", state_entries_to_js(&s.initial_state)?);
            let commands = js_sys::Array::new();
            for c in &s.initial_commands {
                commands.push(&command_to_js(c).map_err(|e| JsError::new(&e))?);
            }
            set(&obj, "initialCommands", commands.into());
            panel_shell_n2_to_js(&obj, &s).map_err(|e| JsError::new(&e))?;
        }
        UiPayload::PanelReady(r) => {
            set(&obj, "addonId", r.addon_id.into());
            set(&obj, "panelId", r.panel_id.into());
            set(&obj, "panelEpoch", r.panel_epoch.into());
        }
        UiPayload::PanelError(e) => {
            set(&obj, "addonId", e.addon_id.into());
            set(&obj, "panelId", e.panel_id.into());
            set(&obj, "code", (e.code as u16).into());
            set(&obj, "message", e.message.into());
        }
        UiPayload::PanelClose(c) => {
            set(&obj, "addonId", c.addon_id.into());
            set(&obj, "panelId", c.panel_id.into());
            set(&obj, "panelEpoch", c.panel_epoch.into());
        }
        UiPayload::PanelReset(r) => {
            set(&obj, "addonId", r.addon_id.into());
            set(&obj, "panelId", r.panel_id.into());
            set(&obj, "newPanelEpoch", r.new_panel_epoch.into());
            set(&obj, "reason", r.reason.into());
        }
        UiPayload::SlotContent(sc) => {
            {
                use tentaflow_sdk_spec::protocol::ui::walk::walk_component;
                let mut scan = TreeScan::lanes();
                let _ = walk_component(&sc.fragment, false, &mut scan);
                set(
                    &obj,
                    "actionLanes",
                    scan.lanes.map_or(JsValue::NULL, JsValue::from),
                );
            }
            set(&obj, "addonId", sc.addon_id.into());
            set(&obj, "panelId", sc.panel_id.into());
            set(&obj, "panelEpoch", sc.panel_epoch.into());
            set(&obj, "slotId", sc.slot_id.into());
            set(
                &obj,
                "fragment",
                component_to_js(&sc.fragment).map_err(|e| JsError::new(&e))?,
            );
            // Atomic state seed shipped in the same wire frame as the fragment;
            // forwarded to SlotManager so bindings see seeded values before render.
            if let Some(overlay) = &sc.state_overlay {
                set(&obj, "stateOverlay", state_entries_to_js(overlay)?);
            }
        }
        UiPayload::SlotClear(c) => {
            set(&obj, "addonId", c.addon_id.into());
            set(&obj, "panelId", c.panel_id.into());
            set(&obj, "panelEpoch", c.panel_epoch.into());
            set(&obj, "slotId", c.slot_id.into());
        }
        UiPayload::SlotShow(s) => {
            set(&obj, "addonId", s.addon_id.into());
            set(&obj, "panelId", s.panel_id.into());
            set(&obj, "panelEpoch", s.panel_epoch.into());
            set(&obj, "slotId", s.slot_id.into());
        }
        UiPayload::SlotHide(h) => {
            set(&obj, "addonId", h.addon_id.into());
            set(&obj, "panelId", h.panel_id.into());
            set(&obj, "panelEpoch", h.panel_epoch.into());
            set(&obj, "slotId", h.slot_id.into());
        }
        UiPayload::StateSnapshot(ss) => {
            set(&obj, "addonId", ss.addon_id.into());
            set(&obj, "panelId", ss.panel_id.into());
            set(&obj, "panelEpoch", ss.panel_epoch.into());
            set(&obj, "stateRevision", ss.state_revision.into());
            set(&obj, "entries", state_entries_to_js(&ss.entries)?);
            set(&obj, "truncated", ss.truncated.into());
        }
        UiPayload::StatePatch(sp) => {
            set(&obj, "addonId", sp.addon_id.into());
            set(&obj, "panelId", sp.panel_id.into());
            set(&obj, "panelEpoch", sp.panel_epoch.into());
            set(&obj, "baseRevision", sp.base_revision.into());
            set(&obj, "newRevision", sp.new_revision.into());
            set(&obj, "ops", patch_ops_to_js(&sp.ops)?);
        }
        UiPayload::StateReset(sr) => {
            set(&obj, "addonId", sr.addon_id.into());
            set(&obj, "panelId", sr.panel_id.into());
            set(&obj, "panelEpoch", sr.panel_epoch.into());
            set(&obj, "newRevision", sr.new_revision.into());
        }
        UiPayload::PatchRejected(pr) => {
            set(&obj, "addonId", pr.addon_id.into());
            set(&obj, "panelId", pr.panel_id.into());
            set(&obj, "panelEpoch", pr.panel_epoch.into());
            set(&obj, "rejectedMsgId", pr.rejected_msg_id.into());
            if let Some(rev) = pr.current_revision {
                set(&obj, "currentRevision", rev.into());
            }
        }
        UiPayload::Action(a) => {
            set(&obj, "addonId", a.addon_id.into());
            set(&obj, "panelId", a.panel_id.into());
            set(&obj, "panelEpoch", a.panel_epoch.into());
            set(&obj, "actionId", a.action_id.into());
        }
        UiPayload::ActionAck(ack) => {
            set(&obj, "addonId", ack.addon_id.into());
            set(&obj, "panelId", ack.panel_id.into());
            set(&obj, "panelEpoch", ack.panel_epoch.into());
            set(&obj, "actionId", ack.action_id.into());
            set_action_status(&obj, &ack.status);
        }
        UiPayload::ServerCall(c) => {
            set(&obj, "addonId", c.addon_id.into());
            set(&obj, "panelId", c.panel_id.into());
            set(&obj, "panelEpoch", c.panel_epoch.into());
            set(&obj, "name", c.name.into());
        }
        UiPayload::ServerReply(r) => {
            set(&obj, "addonId", r.addon_id.into());
            set(&obj, "panelId", r.panel_id.into());
            set(&obj, "panelEpoch", r.panel_epoch.into());
            set(&obj, "name", r.name.into());
            set_action_status(&obj, &r.status);
            if let Some(result) = &r.result {
                set(&obj, "result", js_sys::Uint8Array::from(&result[..]).into());
            }
        }
        UiPayload::Command(c) => {
            set(
                &obj,
                "command",
                command_to_js(&c).map_err(|e| JsError::new(&e))?,
            );
        }
        UiPayload::CollectionDelta(d) => {
            set(&obj, "addonId", d.addon_id.into());
            set(&obj, "panelId", d.panel_id.into());
            set(&obj, "panelEpoch", d.panel_epoch.into());
            set(&obj, "collectionId", d.collection_id.into());
            // seq values are compared and stored by the client: Numbers up to
            // 2^53-1 like every other integer of the browser codec.
            set(&obj, "baseSeq", u64_to_js(d.base_seq));
            set(&obj, "seq", u64_to_js(d.seq));
            let upserts = js_sys::Array::new();
            for item in &d.upserts {
                upserts.push(&value_to_js(item).map_err(|e| JsError::new(&e))?);
            }
            set(&obj, "upserts", upserts.into());
            let removes = js_sys::Array::new();
            for id in &d.removes {
                removes.push(&id.as_str().into());
            }
            set(&obj, "removes", removes.into());
            set(&obj, "reset", d.reset.into());
            set(&obj, "finalChunk", d.final_chunk.into());
        }
        UiPayload::Event(ev) => {
            set(&obj, "sourceAddonId", ev.source_addon_id.into());
            // Encode topic as CBOR bytes for frontend topic matching
            let mut topic_cbor = Vec::new();
            let mut enc = minicbor::Encoder::new(&mut topic_cbor);
            let _ = minicbor::Encode::encode(&ev.topic, &mut enc, &mut ());
            set(
                &obj,
                "topicCbor",
                js_sys::Uint8Array::from(&topic_cbor[..]).into(),
            );
            set(&obj, "tsMs", ev.ts_ms.into());
        }
        UiPayload::Batch(batch) => {
            // Members in wire order, each projected exactly like a top-level
            // payload (own `tag` + fields), so the client dispatches them
            // through the same switch. The spec decoder refuses a nested
            // Batch, so this recursion is one level deep.
            set(&obj, "atomic", batch.atomic.into());
            if batch.atomic {
                if let Err(reason) = atomic_batch_check(&batch) {
                    set(&obj, "refused", reason.into());
                }
            }
            let members = js_sys::Array::new();
            for payload in batch_payloads(batch) {
                members.push(&ui_payload_to_js(payload)?);
            }
            set(&obj, "members", members.into());
        }
    }

    Ok(obj.into())
}

/// `status` plus what tells refusals apart: `errorCode` of a rejection or
/// error (after `QueueWaitExpired` the attempt did not run and may be retried
/// with the same key; `ActionSuperseded` and `StaleIdempotencyKey` may not,
/// §4.2) and `retryAfterMs` of a rate limit.
fn set_action_status(
    obj: &js_sys::Object,
    status: &tentaflow_sdk_spec::protocol::ui::action::ActionStatus,
) {
    use tentaflow_sdk_spec::protocol::ui::action::ActionStatus;
    set(obj, "status", action_status_name(status).into());
    match status {
        ActionStatus::Rejected { error_code, .. } | ActionStatus::Error { error_code, .. } => {
            set(obj, "errorCode", (*error_code).into());
        }
        ActionStatus::RateLimited { retry_after_ms } => {
            set(obj, "retryAfterMs", (*retry_after_ms).into());
        }
        _ => {}
    }
}

/// Wire name of an `ActionStatus` variant, as the browser compares it.
fn action_status_name(
    status: &tentaflow_sdk_spec::protocol::ui::action::ActionStatus,
) -> &'static str {
    use tentaflow_sdk_spec::protocol::ui::action::ActionStatus;
    match status {
        ActionStatus::Ok => "ok",
        ActionStatus::Error { .. } => "error",
        ActionStatus::Rejected { .. } => "rejected",
        ActionStatus::PermissionDenied { .. } => "permission_denied",
        ActionStatus::RateLimited { .. } => "rate_limited",
        ActionStatus::ValidationFailed { .. } => "validation_failed",
        ActionStatus::Redirected { .. } => "redirected",
    }
}

// -- Private helpers for UI channel encode/decode --

/// Encodes a UiPayload to CBOR then wraps in MessageBody::UiChannelCbor.
fn encode_ui_payload_inner(payload: &tentaflow_sdk_spec::UiPayload) -> Result<Vec<u8>, JsError> {
    let mut cbor_buf = Vec::with_capacity(128);
    let mut enc = minicbor::Encoder::new(&mut cbor_buf);
    minicbor::Encode::encode(payload, &mut enc, &mut ())
        .map_err(|e| JsError::new(&format!("CBOR encode error: {e}")))?;
    encode_ui_channel_body(&cbor_buf)
}

/// Converts a JSON string to CborMap (Vec<(String, Value)>).
fn json_to_cbor_map(
    json_str: &str,
) -> Result<tentaflow_sdk_spec::protocol::control::CborMap, JsError> {
    use tentaflow_sdk_spec::protocol::control::CborMap;
    use tentaflow_sdk_spec::protocol::value::Value;

    let parsed: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| JsError::new(&format!("JSON parse: {e}")))?;

    let obj = match parsed {
        serde_json::Value::Object(m) => m,
        _ => return Ok(CborMap(Vec::new())),
    };

    let entries: Vec<(String, Value)> = obj
        .into_iter()
        .map(|(k, v)| (k, json_value_to_cbor_value(v)))
        .collect();

    Ok(CborMap(entries))
}

fn json_value_to_cbor_value(v: serde_json::Value) -> tentaflow_sdk_spec::protocol::value::Value {
    use tentaflow_sdk_spec::protocol::value::Value;
    match v {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(b),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Value::U64(u)
            } else if let Some(i) = n.as_i64() {
                Value::I64(i)
            } else {
                Value::F64(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => Value::Text(s),
        serde_json::Value::Array(arr) => {
            Value::Array(arr.into_iter().map(json_value_to_cbor_value).collect())
        }
        serde_json::Value::Object(obj) => {
            let entries: Vec<(Value, Value)> = obj
                .into_iter()
                .map(|(k, v)| (Value::Text(k), json_value_to_cbor_value(v)))
                .collect();
            Value::Map(entries)
        }
    }
}

/// Generate 16 random bytes for ClientActionId using getrandom.
fn random_16_bytes() -> [u8; 16] {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).expect("Losowanie identyfikatora akcji");
    buf
}

// =============================================================================
// Component CBOR decoder - converts Component wire bytes to the JS shape
// expected by ComponentRenderer: { tag, id, fields, handlers, bind, a11y,
// visibility, test_id }.
// =============================================================================

/// Decode a CBOR-encoded Component into a JS object suitable for ComponentRenderer.
#[wasm_bindgen(js_name = decodeComponentCbor)]
pub fn decode_component_cbor(cbor_bytes: &[u8]) -> Result<JsValue, JsError> {
    use tentaflow_sdk_spec::protocol::ui::component::Component;
    let component: Component = minicbor::decode(cbor_bytes)
        .map_err(|e| JsError::new(&format!("Component CBOR decode: {e}")))?;
    component_to_js(&component).map_err(|e| JsError::new(&e))
}

/// Projects one field value by its compiled wire type: enum numbers become
/// their names, a union map `{0: d, 1..n}` becomes `{kind, <field>: ...}`,
/// an inline struct a FieldMap of `[key, value]` pairs - the object shapes
/// the renderers read.
fn project(
    v: &tentaflow_sdk_spec::protocol::value::Value,
    ty: &WireTy,
    plans: &Plans,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::value::Value;
    // An absent optional field is no key: an explicit null stands only where
    // the schema type is a free-form `Value` (catalog rule), as in the
    // typed decoder.
    if matches!(v, Value::Null) {
        return match ty {
            WireTy::Value => Ok(JsValue::NULL),
            _ => Err("explicit null where the schema type is not Value".into()),
        };
    }
    match ty {
        WireTy::Plain | WireTy::Value => value_to_js(v),
        WireTy::Enum(i) => match v {
            Value::U64(n) => plans.enums[*i]
                .names
                .get(wire_index(*n))
                .and_then(Option::as_ref)
                .cloned()
                .ok_or_else(|| format!("unknown enum number {n}")),
            other => Err(format!("enum value must be a uint, got {other:?}")),
        },
        WireTy::Union(i) => {
            if *i == plans.handler_client.0 {
                note_client_value(v, plans.handler_client.1)?;
            }
            project_union(v, &plans.unions[*i], plans)
        }
        WireTy::Inline(i) => project_fields(v, &plans.inlines[*i], plans),
        WireTy::Component => {
            use tentaflow_sdk_spec::protocol::ui::typed_field::decode_from_value;
            let comp: tentaflow_sdk_spec::Component = match v {
                Value::Bytes(b) => minicbor::decode(b).map_err(|e| format!("component: {e}"))?,
                other => decode_from_value(other).map_err(|e| format!("component: {e}"))?,
            };
            component_to_js_in(&comp, plans)
        }
        WireTy::BindRef => project_bind_ref(v, plans),
        WireTy::StatePath => match v {
            Value::Array(items) => {
                let arr = js_sys::Array::new();
                for seg in items {
                    arr.push(&project_path_segment(seg)?);
                }
                Ok(arr.into())
            }
            other => Err(format!("StatePath must be an array, got {other:?}")),
        },
        WireTy::PathSegment => project_path_segment(v),
        WireTy::Array(inner) => match v {
            Value::Array(items) => {
                let arr = js_sys::Array::new();
                for item in items {
                    arr.push(&project(item, inner, plans)?);
                }
                Ok(arr.into())
            }
            other => Err(format!("expected an array, got {other:?}")),
        },
    }
}

/// A wire number as a table index; a number past `usize` (32-bit wasm)
/// becomes one no table holds, never a truncated valid one.
fn wire_index(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// `{0: d, k: v, ...}` → `{kind: <variant name>, <field name>: ...}`.
fn project_union(
    v: &tentaflow_sdk_spec::protocol::value::Value,
    plan: &UnionPlan,
    plans: &Plans,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::value::Value;
    let Value::Map(entries) = v else {
        return Err(format!("union must be a map, got {v:?}"));
    };
    // The decoder refuses a union whose key 0 is not first.
    let variant = match entries.first() {
        Some((Value::U64(0), Value::U64(d))) => plan
            .variants
            .get(wire_index(*d))
            .and_then(Option::as_ref)
            .ok_or_else(|| format!("unknown union discriminant {d}"))?,
        _ => return Err("union map must start with the discriminant".into()),
    };
    let obj = js_sys::Object::new();
    set_js(&obj, &interned("kind"), &variant.kind);
    for (k, val) in &entries[1..] {
        let field = match k {
            Value::U64(n) => variant.fields.get(wire_index(*n)).and_then(Option::as_ref),
            _ => None,
        }
        .ok_or_else(|| format!("unknown union field key {k:?}"))?;
        set_js(&obj, &field.name, &project(val, &field.ty, plans)?);
    }
    Ok(obj.into())
}

/// A key-indexed struct as a FieldMap: `[[key, value], ...]`.
fn project_fields(
    v: &tentaflow_sdk_spec::protocol::value::Value,
    fields: &FieldPlans,
    plans: &Plans,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::value::Value;
    let Value::Map(entries) = v else {
        return Err(format!("inline struct must be a map, got {v:?}"));
    };
    let arr = js_sys::Array::new();
    for (k, val) in entries {
        let Value::U64(key) = k else {
            return Err(format!("inline struct key must be a uint, got {k:?}"));
        };
        let ty = fields
            .get(wire_index(*key))
            .and_then(Option::as_ref)
            .unwrap_or(&WireTy::Plain);
        let pair = js_sys::Array::new();
        pair.push(&JsValue::from(*key as u32));
        pair.push(&project(val, ty, plans)?);
        arr.push(&pair.into());
    }
    Ok(arr.into())
}

/// A bare tstr key or uint index → `{kind: "key"|"index", value}`.
fn project_path_segment(v: &tentaflow_sdk_spec::protocol::value::Value) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::value::Value;
    let obj = js_sys::Object::new();
    match v {
        Value::Text(s) => {
            set_js(&obj, &interned("kind"), &interned("key"));
            set_js(&obj, &interned("value"), &JsValue::from_str(s));
        }
        Value::U64(i) if *i <= u64::from(u32::MAX) => {
            set_js(&obj, &interned("kind"), &interned("index"));
            set_js(&obj, &interned("value"), &JsValue::from(*i as u32));
        }
        other => {
            return Err(format!(
                "path segment must be a tstr or uint, got {other:?}"
            ))
        }
    }
    Ok(obj.into())
}

/// Literal and bound refs (nearly every BindRef on the wire) are projected
/// straight from the value; the others through the typed decoder, so their
/// args, conditions and cases carry names.
fn project_bind_ref(
    v: &tentaflow_sdk_spec::protocol::value::Value,
    plans: &Plans,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::value::Value;
    if let Value::Map(entries) = v {
        if let [(Value::U64(0), Value::U64(d)), (Value::U64(k), payload)] = entries.as_slice() {
            let (lit_d, lit_k) = plans.bind_literal;
            let (bound_d, bound_k) = plans.bind_bound;
            if (*d, *k) == (lit_d, lit_k) {
                let obj = js_sys::Object::new();
                set_js(&obj, &interned("kind"), &interned("literal"));
                set_js(&obj, &interned("value"), &value_to_js(payload)?);
                return Ok(obj.into());
            }
            if (*d, *k) == (bound_d, bound_k) {
                let obj = js_sys::Object::new();
                set_js(&obj, &interned("kind"), &interned("bound"));
                set_js(
                    &obj,
                    &interned("path"),
                    &project(payload, &WireTy::StatePath, plans)?,
                );
                return Ok(obj.into());
            }
        }
    }
    let typed: tentaflow_sdk_spec::BindRef =
        tentaflow_sdk_spec::protocol::ui::typed_field::decode_from_value(v)
            .map_err(|e| format!("BindRef: {e}"))?;
    bind_ref_to_js(&typed)
}

fn component_to_js(
    c: &tentaflow_sdk_spec::protocol::ui::component::Component,
) -> Result<JsValue, String> {
    with_plans(|plans| component_to_js_in(c, plans))
}

fn component_to_js_in(
    c: &tentaflow_sdk_spec::protocol::ui::component::Component,
    plans: &Plans,
) -> Result<JsValue, String> {
    let obj = js_sys::Object::new();
    set(&obj, "tag", c.tag.into());
    set(&obj, "id", c.id.clone().into());

    // fields: Array<[u8, Value]>, each value projected by its catalog wire type.
    let field_plans = plans.components.get(&c.tag);
    let fields_arr = js_sys::Array::new();
    for (k, v) in &c.fields.0 {
        let ty = field_plans
            .and_then(|f| f.get(*k as usize))
            .and_then(Option::as_ref)
            .unwrap_or(&WireTy::Plain);
        let pair = js_sys::Array::new();
        pair.push(&JsValue::from(*k));
        pair.push(&project(v, ty, plans)?);
        fields_arr.push(&pair.into());
    }
    set(&obj, "fields", fields_arr.into());

    // handlers: Array<[EventKind(string), Handler(object)]> | null
    match &c.handlers {
        Some(hm) => {
            let handlers_arr = js_sys::Array::new();
            for (ek, h) in &hm.0 {
                let pair = js_sys::Array::new();
                pair.push(&ek.as_str().into());
                pair.push(&handler_to_js(h)?);
                handlers_arr.push(&pair.into());
            }
            set(&obj, "handlers", handlers_arr.into());
        }
        None => {
            set(&obj, "handlers", JsValue::NULL);
        }
    }

    // bind: BindSpec object | null
    match &c.bind {
        Some(bs) => set(&obj, "bind", bind_spec_to_js(bs)?),
        None => set(&obj, "bind", JsValue::NULL),
    }

    // a11y: object | null
    match &c.a11y {
        Some(a) => set(&obj, "a11y", accessibility_to_js(a)?),
        None => set(&obj, "a11y", JsValue::NULL),
    }

    // visibility: object | null
    match &c.visibility {
        Some(v) => set(&obj, "visibility", visibility_to_js(v)?),
        None => set(&obj, "visibility", JsValue::NULL),
    }

    // test_id: string | null
    match &c.test_id {
        Some(tid) => set(&obj, "test_id", tid.as_str().into()),
        None => set(&obj, "test_id", JsValue::NULL),
    }

    Ok(obj.into())
}

fn value_to_js(v: &tentaflow_sdk_spec::protocol::value::Value) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::value::Value;

    match v {
        Value::Null => Ok(JsValue::NULL),
        Value::Bool(b) => Ok((*b).into()),
        Value::U64(n) => Ok((*n).into()),
        Value::I64(n) => Ok((*n).into()),
        Value::F64(f) => Ok((*f).into()),
        Value::Bytes(b) => {
            // Without wire-type context, bytes are opaque binary data.
            Ok(js_sys::Uint8Array::from(&b[..]).into())
        }
        Value::Text(s) => Ok(s.as_str().into()),
        Value::Array(items) => {
            let arr = js_sys::Array::new();
            for item in items {
                arr.push(&value_to_js(item)?);
            }
            Ok(arr.into())
        }
        Value::Map(entries) => {
            // Without wire-type context, maps are plain JS objects.
            if entries.iter().all(|(k, _)| matches!(k, Value::Text(_))) {
                let obj = js_sys::Object::new();
                for (k, val) in entries {
                    if let Value::Text(key) = k {
                        set_dyn(&obj, key, value_to_js(val)?);
                    }
                }
                Ok(obj.into())
            } else {
                // Integer-keyed map without wire-type context: numeric
                // string keys.
                let obj = js_sys::Object::new();
                for (k, val) in entries {
                    let key_str = match k {
                        Value::U64(n) => n.to_string(),
                        Value::I64(n) => n.to_string(),
                        _ => format!("{k:?}"),
                    };
                    set_dyn(&obj, &key_str, value_to_js(val)?);
                }
                Ok(obj.into())
            }
        }
    }
}

/// Client handlers of the `PanelShell` being projected; `None` outside one.
#[derive(Default)]
struct ClientScan {
    names: std::collections::BTreeSet<String>,
    /// The first client handler `Handler::validate` refused.
    error: Option<String>,
}

thread_local! {
    static CLIENT_SCAN: std::cell::RefCell<Option<ClientScan>> =
        const { std::cell::RefCell::new(None) };
}

fn note_client_handler(h: &tentaflow_sdk_spec::protocol::ui::handler::Handler) {
    use tentaflow_sdk_spec::protocol::ui::handler::Handler;
    let Handler::Client { handler, .. } = h else {
        return;
    };
    CLIENT_SCAN.with(|scan| {
        if let Some(scan) = scan.borrow_mut().as_mut() {
            scan.names.insert(handler.clone());
            if scan.error.is_none() {
                // The same two checks Core's shell walk runs on a handler.
                let refused = match (h.validate(), h.validate_paths()) {
                    (Err(e), _) => Some(e.to_string()),
                    (Ok(()), Err(e)) => Some(e.to_string()),
                    (Ok(()), Ok(())) => None,
                };
                if let Some(e) = refused {
                    scan.error = Some(format!("client handler {handler:?}: {e}"));
                }
            }
        }
    });
}

/// A `Handler` inside a component field arrives as a union value; only a
/// client one is decoded to the typed handler and noted.
fn note_client_value(
    v: &tentaflow_sdk_spec::protocol::value::Value,
    client: u64,
) -> Result<(), String> {
    use tentaflow_sdk_spec::protocol::value::Value;
    let Value::Map(entries) = v else {
        return Ok(());
    };
    if !matches!(entries.first(), Some((Value::U64(0), Value::U64(d))) if *d == client) {
        return Ok(());
    }
    let h: tentaflow_sdk_spec::protocol::ui::handler::Handler =
        tentaflow_sdk_spec::protocol::ui::typed_field::decode_from_value(v)
            .map_err(|e| format!("client handler: {e}"))?;
    note_client_handler(&h);
    Ok(())
}

fn handler_to_js(
    h: &tentaflow_sdk_spec::protocol::ui::handler::Handler,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::handler::Handler;
    note_client_handler(h);
    let obj = js_sys::Object::new();
    match h {
        Handler::Local(action) => {
            set(&obj, "kind", interned("local"));
            set(&obj, "action", local_action_to_js(action)?);
        }
        Handler::Backend {
            action_id,
            params,
            optimistic,
            on_failure,
            lane,
            include_state,
        } => {
            set(&obj, "kind", interned("backend"));
            set(&obj, "lane", lane.as_str().into());
            set(&obj, "action_id", action_id.as_str().into());
            set(&obj, "params", cbor_map_to_js(params)?);
            if let Some(ops) = optimistic {
                set(&obj, "optimistic", patch_ops_to_js_array(ops)?);
            }
            set(&obj, "on_failure", failure_policy_to_js(on_failure)?);
            set_include_state(&obj, include_state)?;
        }
        Handler::Both {
            action_id,
            params,
            optimistic,
            on_failure,
            lane,
            include_state,
        } => {
            set(&obj, "kind", interned("both"));
            set(&obj, "lane", lane.as_str().into());
            set(&obj, "action_id", action_id.as_str().into());
            set(&obj, "params", cbor_map_to_js(params)?);
            set(&obj, "optimistic", patch_ops_to_js_array(optimistic)?);
            set(&obj, "on_failure", failure_policy_to_js(on_failure)?);
            set_include_state(&obj, include_state)?;
        }
        Handler::Client {
            handler,
            params,
            include_state,
        } => {
            set(&obj, "kind", interned("client"));
            set(&obj, "handler", handler.as_str().into());
            set(&obj, "params", cbor_map_to_js(params)?);
            set_include_state(&obj, include_state)?;
        }
    }
    Ok(obj.into())
}

/// `include_state` only when the handler names paths, so a handler object
/// without it looks exactly as before.
fn set_include_state(
    obj: &js_sys::Object,
    paths: &[tentaflow_sdk_spec::protocol::ui::bind::StatePath],
) -> Result<(), String> {
    if !paths.is_empty() {
        let arr = js_sys::Array::new();
        for p in paths {
            arr.push(&state_path_to_js(p)?);
        }
        set(obj, "include_state", arr.into());
    }
    Ok(())
}

fn local_action_to_js(
    a: &tentaflow_sdk_spec::protocol::ui::handler::LocalAction,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::handler::LocalAction;
    let obj = js_sys::Object::new();
    match a {
        LocalAction::ShowModal { slot_id } => {
            set(&obj, "kind", interned("show_modal"));
            set(&obj, "slot_id", slot_id.as_str().into());
        }
        LocalAction::HideModal { slot_id } => {
            set(&obj, "kind", interned("hide_modal"));
            set(&obj, "slot_id", slot_id.as_str().into());
        }
        LocalAction::ToggleSlot { slot_id } => {
            set(&obj, "kind", interned("toggle_slot"));
            set(&obj, "slot_id", slot_id.as_str().into());
        }
        LocalAction::SetState { path, value } => {
            set(&obj, "kind", interned("set_state"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "value", value_to_js(value)?);
        }
        LocalAction::DeleteState { path } => {
            set(&obj, "kind", interned("delete_state"));
            set(&obj, "path", state_path_to_js(path)?);
        }
        LocalAction::Toggle { path } => {
            set(&obj, "kind", interned("toggle"));
            set(&obj, "path", state_path_to_js(path)?);
        }
        LocalAction::Increment { path, delta } => {
            set(&obj, "kind", interned("increment"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "delta", (*delta).into());
        }
        LocalAction::Navigate { panel_id } => {
            set(&obj, "kind", interned("navigate"));
            set(&obj, "panel_id", panel_id.as_str().into());
        }
        LocalAction::Focus { component_id } => {
            set(&obj, "kind", interned("focus"));
            set(&obj, "component_id", component_id.as_str().into());
        }
        LocalAction::Scroll {
            component_id,
            behavior,
        } => {
            set(&obj, "kind", interned("scroll"));
            set(&obj, "component_id", component_id.as_str().into());
            set(&obj, "behavior", behavior.as_str().into());
        }
        LocalAction::Copy { value } => {
            set(&obj, "kind", interned("copy"));
            set(&obj, "value", value.as_str().into());
        }
        LocalAction::Confirm {
            title,
            message,
            destructive,
            then,
        } => {
            set(&obj, "kind", interned("confirm"));
            set(&obj, "title", title.as_str().into());
            set(&obj, "message", message.as_str().into());
            set(&obj, "destructive", (*destructive).into());
            set(&obj, "then", handler_to_js(then)?);
        }
        LocalAction::Validate {
            field_component_id,
            rules,
            on_invalid,
        } => {
            set(&obj, "kind", interned("validate"));
            set(
                &obj,
                "field_component_id",
                field_component_id.as_str().into(),
            );
            let rules_arr = js_sys::Array::new();
            for r in rules {
                rules_arr.push(&validation_rule_to_js(r)?);
            }
            set(&obj, "rules", rules_arr.into());
            set(&obj, "on_invalid", local_action_to_js(on_invalid)?);
        }
        LocalAction::Debounce { ms, then } => {
            set(&obj, "kind", interned("debounce"));
            set(&obj, "ms", (*ms).into());
            set(&obj, "then", handler_to_js(then)?);
        }
        LocalAction::Sequence { steps } => {
            set(&obj, "kind", interned("sequence"));
            let steps_arr = js_sys::Array::new();
            for s in steps {
                steps_arr.push(&handler_to_js(s)?);
            }
            set(&obj, "steps", steps_arr.into());
        }
        LocalAction::Conditional {
            when,
            then,
            else_branch,
        } => {
            set(&obj, "kind", interned("conditional"));
            set(&obj, "when", state_condition_to_js(when)?);
            set(&obj, "then", handler_to_js(then)?);
            if let Some(eb) = else_branch {
                set(&obj, "else", handler_to_js(eb)?);
            }
        }
        LocalAction::Noop => {
            set(&obj, "kind", interned("noop"));
        }
        LocalAction::ListAdd {
            path,
            value,
            max_len,
            select_path,
        } => {
            set(&obj, "kind", interned("list_add"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "value", bind_ref_to_js(value)?);
            set(&obj, "max_len", (*max_len).into());
            if let Some(sp) = select_path {
                set(&obj, "select_path", state_path_to_js(sp)?);
            }
        }
        LocalAction::ListRemove {
            path,
            value,
            select_path,
        } => {
            set(&obj, "kind", interned("list_remove"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "value", bind_ref_to_js(value)?);
            if let Some(sp) = select_path {
                set(&obj, "select_path", state_path_to_js(sp)?);
            }
        }
        LocalAction::ListMove { path, value, delta } => {
            set(&obj, "kind", interned("list_move"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "value", bind_ref_to_js(value)?);
            set(&obj, "delta", (*delta).into());
        }
        LocalAction::FlushDebounce => {
            set(&obj, "kind", interned("flush_debounce"));
        }
        LocalAction::ListReplace {
            path,
            old,
            value,
            max_len,
            select_path,
        } => {
            set(&obj, "kind", interned("list_replace"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "old", bind_ref_to_js(old)?);
            set(&obj, "value", bind_ref_to_js(value)?);
            set(&obj, "max_len", (*max_len).into());
            if let Some(sp) = select_path {
                set(&obj, "select_path", state_path_to_js(sp)?);
            }
        }
    }
    Ok(obj.into())
}

fn failure_policy_to_js(
    fp: &tentaflow_sdk_spec::protocol::ui::handler::FailurePolicy,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::handler::FailurePolicy;
    let obj = js_sys::Object::new();
    match fp {
        FailurePolicy::Toast => {
            set(&obj, "kind", interned("toast"));
        }
        FailurePolicy::RevertOptimistic => {
            set(&obj, "kind", interned("revert_optimistic"));
        }
        FailurePolicy::Custom { action } => {
            set(&obj, "kind", interned("custom"));
            set(&obj, "action", local_action_to_js(action)?);
        }
    }
    Ok(obj.into())
}

fn slot_default_to_js(
    sd: &tentaflow_sdk_spec::protocol::ui::slot::SlotDefault,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::slot::SlotDefault;
    let obj = js_sys::Object::new();
    match sd {
        SlotDefault::Empty => {
            set(&obj, "kind", interned("empty"));
        }
        SlotDefault::Loading => {
            set(&obj, "kind", interned("loading"));
        }
        SlotDefault::Static { fragment } => {
            set(&obj, "kind", interned("static"));
            set(&obj, "fragment", component_to_js(fragment)?);
        }
    }
    Ok(obj.into())
}

fn cache_policy_to_js(
    cp: &tentaflow_sdk_spec::protocol::ui::slot::CachePolicy,
) -> Result<JsValue, JsError> {
    use tentaflow_sdk_spec::protocol::ui::slot::CachePolicy;
    let obj = js_sys::Object::new();
    match cp {
        CachePolicy::None => {
            set(&obj, "kind", interned("none"));
        }
        CachePolicy::OnNavigateBack => {
            set(&obj, "kind", interned("on_navigate_back"));
        }
        CachePolicy::TtlSeconds { value } => {
            set(&obj, "kind", interned("ttl_seconds"));
            set(&obj, "value", (*value).into());
        }
    }
    Ok(obj.into())
}

fn slot_visibility_to_js(
    vis: &tentaflow_sdk_spec::protocol::ui::slot::SlotVisibility,
) -> Result<JsValue, JsError> {
    use tentaflow_sdk_spec::protocol::ui::slot::SlotVisibility;
    let obj = js_sys::Object::new();
    match vis {
        SlotVisibility::Always => {
            set(&obj, "kind", interned("always"));
        }
        SlotVisibility::Hidden => {
            set(&obj, "kind", interned("hidden"));
        }
        SlotVisibility::Conditional { path } => {
            set(&obj, "kind", interned("conditional"));
            // JS visibility.conditional expects a StatePath array (same shape
            // as state_path_to_js) so the SlotManager can subscribe to it.
            set(
                &obj,
                "path",
                state_path_to_js(path).map_err(|e| JsError::new(&e))?,
            );
        }
    }
    Ok(obj.into())
}

fn state_path_to_js(
    sp: &tentaflow_sdk_spec::protocol::ui::bind::StatePath,
) -> Result<JsValue, String> {
    let arr = js_sys::Array::new();
    for seg in &sp.segments {
        arr.push(&path_segment_to_js(seg)?);
    }
    Ok(arr.into())
}

fn path_segment_to_js(
    seg: &tentaflow_sdk_spec::protocol::ui::bind::PathSegment,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::bind::PathSegment;
    let obj = js_sys::Object::new();
    match seg {
        PathSegment::Key(s) => {
            set(&obj, "kind", interned("key"));
            set(&obj, "value", s.as_str().into());
        }
        PathSegment::Index(i) => {
            set(&obj, "kind", interned("index"));
            set(&obj, "value", (*i).into());
        }
    }
    Ok(obj.into())
}

fn state_condition_to_js(
    sc: &tentaflow_sdk_spec::protocol::ui::validation::StateCondition,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::validation::StateCondition;
    let obj = js_sys::Object::new();
    match sc {
        StateCondition::IsTruthy { path } => {
            set(&obj, "kind", interned("is_truthy"));
            set(&obj, "path", state_path_to_js(path)?);
        }
        StateCondition::IsFalsy { path } => {
            set(&obj, "kind", interned("is_falsy"));
            set(&obj, "path", state_path_to_js(path)?);
        }
        StateCondition::Equals { path, value } => {
            set(&obj, "kind", interned("equals"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "value", value_to_js(value)?);
        }
        StateCondition::NotEquals { path, value } => {
            set(&obj, "kind", interned("not_equals"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "value", value_to_js(value)?);
        }
        StateCondition::EqualsPath { path, other } => {
            set(&obj, "kind", interned("equals_path"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "other", state_path_to_js(other)?);
        }
        StateCondition::NotEqualsPath { path, other } => {
            set(&obj, "kind", interned("not_equals_path"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "other", state_path_to_js(other)?);
        }
    }
    Ok(obj.into())
}

fn cbor_map_to_js(m: &tentaflow_sdk_spec::protocol::control::CborMap) -> Result<JsValue, String> {
    let obj = js_sys::Object::new();
    for (k, v) in &m.0 {
        set_dyn(&obj, k, value_to_js(v)?);
    }
    Ok(obj.into())
}

fn patch_ops_to_js_array(
    ops: &[tentaflow_sdk_spec::protocol::ui::patch::PatchOp],
) -> Result<JsValue, String> {
    let arr = js_sys::Array::new();
    for op in ops {
        arr.push(&patch_op_to_js(op)?);
    }
    Ok(arr.into())
}

fn bind_spec_to_js(
    bs: &tentaflow_sdk_spec::protocol::ui::bind::BindSpec,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::bind::BindSpec;
    let obj = js_sys::Object::new();
    match bs {
        BindSpec::Text { path, format } => {
            set(&obj, "kind", interned("text"));
            set(&obj, "path", state_path_to_js(path)?);
            if let Some(fmt) = format {
                set(&obj, "format", value_format_to_js(fmt)?);
            }
        }
        BindSpec::Attr { name, path } => {
            set(&obj, "kind", interned("attr"));
            set(&obj, "name", name.as_str().into());
            set(&obj, "path", state_path_to_js(path)?);
        }
        BindSpec::ClassToggle {
            class_name,
            path,
            negate,
        } => {
            set(&obj, "kind", interned("class_toggle"));
            set(&obj, "class_name", class_name.as_str().into());
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "negate", (*negate).into());
        }
        BindSpec::Show { path, negate } => {
            set(&obj, "kind", interned("show"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "negate", (*negate).into());
        }
        BindSpec::List {
            path,
            item_template_id,
            key_field,
        } => {
            set(&obj, "kind", interned("list"));
            set(&obj, "path", state_path_to_js(path)?);
            set(&obj, "item_template_id", item_template_id.as_str().into());
            if let Some(kf) = key_field {
                set(&obj, "key_field", kf.as_str().into());
            }
        }
        BindSpec::TwoWay { path } => {
            set(&obj, "kind", interned("two_way"));
            set(&obj, "path", state_path_to_js(path)?);
        }
    }
    Ok(obj.into())
}

fn accessibility_to_js(
    a: &tentaflow_sdk_spec::protocol::ui::a11y::Accessibility,
) -> Result<JsValue, String> {
    let obj = js_sys::Object::new();
    if let Some(r) = &a.role {
        set(&obj, "role", r.as_str().into());
    }
    if let Some(l) = &a.label {
        set(&obj, "label", bind_ref_to_js(l)?);
    }
    if let Some(lf) = &a.label_for {
        set(&obj, "label_for", lf.as_str().into());
    }
    if let Some(db) = &a.described_by {
        set(&obj, "described_by", db.as_str().into());
    }
    if let Some(live) = &a.live {
        set(&obj, "live", live.as_str().into());
    }
    if let Some(exp) = &a.expanded {
        set(&obj, "expanded", bind_ref_to_js(exp)?);
    }
    if let Some(dis) = &a.disabled {
        set(&obj, "disabled", bind_ref_to_js(dis)?);
    }
    if let Some(req) = &a.required {
        set(&obj, "required", bind_ref_to_js(req)?);
    }
    if let Some(inv) = &a.invalid {
        set(&obj, "invalid", bind_ref_to_js(inv)?);
    }
    if let Some(pr) = &a.pressed {
        set(&obj, "pressed", bind_ref_to_js(pr)?);
    }
    if let Some(sel) = &a.selected {
        set(&obj, "selected", bind_ref_to_js(sel)?);
    }
    Ok(obj.into())
}

fn visibility_to_js(
    v: &tentaflow_sdk_spec::protocol::ui::a11y::Visibility,
) -> Result<JsValue, String> {
    let obj = js_sys::Object::new();
    if let Some(vis) = &v.visible {
        set(&obj, "visible", bind_ref_to_js(vis)?);
    }
    if let Some(bp) = &v.display_above_breakpoint {
        set(&obj, "display_above_breakpoint", bp.as_str().into());
    }
    if let Some(bp) = &v.display_below_breakpoint {
        set(&obj, "display_below_breakpoint", bp.as_str().into());
    }
    if v.hidden_for_assistive {
        set(&obj, "hidden_for_assistive", true.into());
    }
    Ok(obj.into())
}

/// `Command` as `{kind, ...fields}` with the wire kind and snake_case field
/// names, like the LocalAction projection, so the browser runs a command
/// from `initialCommands` or a 0x0140 message without decoding CBOR itself.
fn command_to_js(
    c: &tentaflow_sdk_spec::protocol::ui::command::Command,
) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::command::Command;
    let obj = js_sys::Object::new();
    let opt = |obj: &js_sys::Object, key: &'static str, v: &Option<String>| {
        if let Some(v) = v {
            set(obj, key, v.as_str().into());
        }
    };
    match c {
        Command::ShowModal { slot_id } => {
            set(&obj, "kind", interned("show_modal"));
            set(&obj, "slot_id", slot_id.as_str().into());
        }
        Command::HideModal { slot_id } => {
            set(&obj, "kind", interned("hide_modal"));
            set(&obj, "slot_id", slot_id.as_str().into());
        }
        Command::ShowDrawer { slot_id, side } => {
            set(&obj, "kind", interned("show_drawer"));
            set(&obj, "slot_id", slot_id.as_str().into());
            set(&obj, "side", side.as_str().into());
        }
        Command::HideDrawer { slot_id } => {
            set(&obj, "kind", interned("hide_drawer"));
            set(&obj, "slot_id", slot_id.as_str().into());
        }
        Command::Toast {
            tone,
            title,
            body,
            duration_ms,
            action_label,
            action_id,
        } => {
            set(&obj, "kind", interned("toast"));
            set(&obj, "tone", tone.as_str().into());
            set(&obj, "title", title.as_str().into());
            opt(&obj, "body", body);
            if let Some(ms) = duration_ms {
                set(&obj, "duration_ms", (*ms).into());
            }
            opt(&obj, "action_label", action_label);
            opt(&obj, "action_id", action_id);
        }
        Command::Navigate {
            panel_id,
            deep_link,
        } => {
            set(&obj, "kind", interned("navigate"));
            set(&obj, "panel_id", panel_id.as_str().into());
            opt(&obj, "deep_link", deep_link);
        }
        Command::NavigateAddon { addon_id, panel_id } => {
            set(&obj, "kind", interned("navigate_addon"));
            set(&obj, "addon_id", addon_id.as_str().into());
            set(&obj, "panel_id", panel_id.as_str().into());
        }
        Command::NavigateExternal { url, target } => {
            set(&obj, "kind", interned("navigate_external"));
            set(&obj, "url", url.as_str().into());
            set(&obj, "target", target.as_str().into());
        }
        Command::Focus { component_id } => {
            set(&obj, "kind", interned("focus"));
            set(&obj, "component_id", component_id.as_str().into());
        }
        Command::Scroll {
            component_id,
            behavior,
        } => {
            set(&obj, "kind", interned("scroll"));
            set(&obj, "component_id", component_id.as_str().into());
            set(&obj, "behavior", behavior.as_str().into());
        }
        Command::Copy { value } => {
            set(&obj, "kind", interned("copy"));
            set(&obj, "value", value.as_str().into());
        }
        Command::Download {
            signed_url_ref,
            filename,
        } => {
            set(&obj, "kind", interned("download"));
            set(&obj, "signed_url_ref", signed_url_ref.as_str().into());
            set(&obj, "filename", filename.as_str().into());
        }
        Command::SetTitle { value } => {
            set(&obj, "kind", interned("set_title"));
            set(&obj, "value", value.as_str().into());
        }
        Command::Confirm {
            title,
            message,
            confirm_label,
            cancel_label,
            destructive,
            on_confirm_action,
            on_confirm_params,
        } => {
            set(&obj, "kind", interned("confirm"));
            set(&obj, "title", title.as_str().into());
            set(&obj, "message", message.as_str().into());
            set(&obj, "confirm_label", confirm_label.as_str().into());
            set(&obj, "cancel_label", cancel_label.as_str().into());
            set(&obj, "destructive", (*destructive).into());
            opt(&obj, "on_confirm_action", on_confirm_action);
            if let Some(params) = on_confirm_params {
                set(&obj, "on_confirm_params", cbor_map_to_js(params)?);
            }
        }
        Command::ResetForm { component_id } => {
            set(&obj, "kind", interned("reset_form"));
            set(&obj, "component_id", component_id.as_str().into());
        }
        Command::SetFormFieldValue {
            component_id,
            value,
        } => {
            set(&obj, "kind", interned("set_form_field_value"));
            set(&obj, "component_id", component_id.as_str().into());
            set(&obj, "value", value_to_js(value)?);
        }
        Command::DismissToasts { tag } => {
            set(&obj, "kind", interned("dismiss_toasts"));
            opt(&obj, "tag", tag);
        }
    }
    Ok(obj.into())
}

/// PanelShell keys 7-12: `ui`, `templates`, `collections` (with `derive`),
/// `i18n`, `shortcuts` and `palette`. Always present on the projected object
/// (null / empty when the shell has none), so the client never tells
/// "absent" from "empty".
fn panel_shell_n2_to_js(
    obj: &js_sys::Object,
    s: &tentaflow_sdk_spec::protocol::ui::panel::PanelShell,
) -> Result<(), String> {
    // Core's own rules for what the page acts on: it persists `__ui` values
    // by the shapes (§4.6) and runs client handlers only against an
    // admitted module's exports (§3.2). The client handlers are collected
    // while the shell is projected (checked at the end, once every part was
    // projected), so no second walk of the tree is linked.
    if let Some(ui) = &s.ui {
        ui.validate()?;
    }
    match &s.ui {
        Some(ui) => {
            let u = js_sys::Object::new();
            set(
                &u,
                "defaults",
                state_entries_to_js(&ui.defaults).map_err(|e| format!("{e:?}"))?,
            );
            let persist = js_sys::Array::new();
            for p in &ui.persist {
                persist.push(&state_path_to_js(p)?);
            }
            set(&u, "persist", persist.into());
            let shapes = js_sys::Array::new();
            for shape in &ui.persist_shapes {
                shapes.push(&persist_shape_to_js(shape));
            }
            set(&u, "persistShapes", shapes.into());
            set(obj, "ui", u.into());
        }
        None => set(obj, "ui", JsValue::NULL),
    }
    let templates = js_sys::Array::new();
    for t in &s.templates {
        let o = js_sys::Object::new();
        set(&o, "id", t.id.as_str().into());
        set(&o, "root", component_to_js(&t.root)?);
        templates.push(&o.into());
    }
    set(obj, "templates", templates.into());
    let collections = js_sys::Array::new();
    for c in &s.collections {
        let o = js_sys::Object::new();
        set(&o, "id", c.id.as_str().into());
        set(&o, "maxItems", c.max_items.into());
        match &c.derive {
            Some(d) => {
                let dobj = js_sys::Object::new();
                set(&dobj, "source", d.source.as_str().into());
                set(&dobj, "field", d.field.as_str().into());
                set(&dobj, "conditions", conditions_to_js(&d.conditions)?);
                set(&o, "derive", dobj.into());
            }
            None => set(&o, "derive", JsValue::NULL),
        }
        collections.push(&o.into());
    }
    set(obj, "collections", collections.into());
    match &s.i18n {
        Some(table) => {
            let o = js_sys::Object::new();
            set(&o, "locale", table.locale.as_str().into());
            let texts = js_sys::Object::new();
            for (k, v) in &table.texts.0 {
                set_dyn(&texts, k, v.as_str().into());
            }
            set(&o, "texts", texts.into());
            set(obj, "i18n", o.into());
        }
        None => set(obj, "i18n", JsValue::NULL),
    }
    let shortcuts = js_sys::Array::new();
    for sc in &s.shortcuts {
        let o = js_sys::Object::new();
        set(&o, "chord", sc.chord.as_str().into());
        set(&o, "handler", handler_to_js(&sc.handler)?);
        set(&o, "inEditable", sc.in_editable.into());
        shortcuts.push(&o.into());
    }
    set(obj, "shortcuts", shortcuts.into());
    match &s.palette {
        Some(p) => set(obj, "palette", palette_to_js(p)?),
        None => set(obj, "palette", JsValue::NULL),
    }
    match &s.client {
        Some(m) => set(obj, "client", client_module_to_js(m)),
        None => set(obj, "client", JsValue::NULL),
    }
    // Present only when Core refused the module, so a shell of a panel
    // without any client module carries no such key at all.
    if let Some(reason) = s.client_unavailable {
        set(obj, "clientUnavailable", reason.as_str().into());
    }
    let scan = CLIENT_SCAN
        .with(|scan| scan.borrow_mut().take())
        .ok_or("PanelShell: client handlers were not collected")?;
    if let Some(error) = scan.error {
        return Err(error);
    }
    let report = tentaflow_sdk_spec::protocol::ui::walk::TreeReport {
        client_handlers: scan.names,
        ..Default::default()
    };
    tentaflow_sdk_spec::protocol::ui::walk::check_client_declarations(s, &report)
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// `UiDecl.persist_shapes[i]` as `{kind, ...}` with camelCase fields.
fn persist_shape_to_js(shape: &tentaflow_sdk_spec::protocol::ui::panel::PersistShape) -> JsValue {
    use tentaflow_sdk_spec::protocol::ui::panel::{PersistField, PersistShape};
    let fields_to_js = |fields: &[PersistField]| {
        let arr = js_sys::Array::new();
        for f in fields {
            let o = js_sys::Object::new();
            set(&o, "key", f.key.as_str().into());
            set(&o, "shape", persist_shape_to_js(&f.shape));
            set(&o, "optional", f.optional.into());
            arr.push(&o.into());
        }
        JsValue::from(arr)
    };
    let obj = js_sys::Object::new();
    match shape {
        PersistShape::Bool => set(&obj, "kind", interned("bool")),
        PersistShape::Int { min, max } => {
            set(&obj, "kind", interned("int"));
            set(&obj, "min", (*min as f64).into());
            set(&obj, "max", (*max as f64).into());
        }
        PersistShape::Enum { values } => {
            set(&obj, "kind", interned("enum"));
            let arr = js_sys::Array::new();
            for v in values {
                arr.push(&v.as_str().into());
            }
            set(&obj, "values", arr.into());
        }
        PersistShape::Id => set(&obj, "kind", interned("id")),
        PersistShape::List { max_len, element } => {
            set(&obj, "kind", interned("list"));
            set(&obj, "maxLen", (*max_len).into());
            set(&obj, "element", persist_shape_to_js(element));
        }
        PersistShape::Records { max_len, fields } => {
            set(&obj, "kind", interned("records"));
            set(&obj, "maxLen", (*max_len).into());
            set(&obj, "fields", fields_to_js(fields));
        }
        PersistShape::Record { fields } => {
            set(&obj, "kind", interned("record"));
            set(&obj, "fields", fields_to_js(fields));
        }
        PersistShape::OneOf { shapes } => {
            set(&obj, "kind", interned("one_of"));
            let arr = js_sys::Array::new();
            for s in shapes {
                arr.push(&persist_shape_to_js(s));
            }
            set(&obj, "shapes", arr.into());
        }
    }
    obj.into()
}

/// `PanelShell.client`: the descriptor of the panel's client module.
fn client_module_to_js(m: &tentaflow_sdk_spec::protocol::ui::panel::ClientModuleRef) -> JsValue {
    let obj = js_sys::Object::new();
    set(
        &obj,
        "sha256",
        js_sys::Uint8Array::from(&m.sha256.as_bytes()[..]).into(),
    );
    set(&obj, "size", m.size.into());
    set(&obj, "wireRev", m.wire_rev.into());
    set(&obj, "generation", u64_to_js(m.generation));
    let caps = js_sys::Array::new();
    for c in &m.local_caps {
        caps.push(&(*c).into());
    }
    set(&obj, "localCaps", caps.into());
    set(&obj, "maxMemoryMb", m.max_memory_mb.into());
    let server_fns = js_sys::Array::new();
    for f in &m.server_fns {
        let o = js_sys::Object::new();
        set(&o, "name", f.name.as_str().into());
        set(&o, "lane", f.lane.as_str().into());
        set(&o, "mutates", f.mutates.into());
        set(&o, "maxArgBytes", f.max_arg_bytes.into());
        set(&o, "maxReplyBytes", f.max_reply_bytes.into());
        server_fns.push(&o.into());
    }
    set(&obj, "serverFns", server_fns.into());
    let client_fns = js_sys::Array::new();
    for f in &m.client_fns {
        client_fns.push(&f.as_str().into());
    }
    set(&obj, "clientFns", client_fns.into());
    obj.into()
}

/// `PanelShell.palette` with camelCase keys like the rest of the shell;
/// labels are typed BindRefs, conditions `{field, op, value}` objects.
fn palette_to_js(
    p: &tentaflow_sdk_spec::protocol::ui::palette::PaletteDecl,
) -> Result<JsValue, String> {
    let obj = js_sys::Object::new();
    let sources = js_sys::Array::new();
    for src in &p.sources {
        let o = js_sys::Object::new();
        set(&o, "id", src.id.as_str().into());
        set(&o, "label", bind_ref_to_js(&src.label)?);
        set(&o, "collectionId", src.collection_id.as_str().into());
        set(&o, "titleField", src.title_field.as_str().into());
        set(
            &o,
            "subtitleField",
            src.subtitle_field
                .as_deref()
                .map_or(JsValue::NULL, JsValue::from),
        );
        set(&o, "conditions", conditions_to_js(&src.conditions)?);
        set(&o, "handler", handler_to_js(&src.handler)?);
        sources.push(&o.into());
    }
    set(&obj, "sources", sources.into());
    let commands = js_sys::Array::new();
    for c in &p.commands {
        let o = js_sys::Object::new();
        set(&o, "id", c.id.as_str().into());
        set(&o, "label", bind_ref_to_js(&c.label)?);
        set(&o, "handler", handler_to_js(&c.handler)?);
        commands.push(&o.into());
    }
    set(&obj, "commands", commands.into());
    match &p.backend {
        Some(b) => {
            let o = js_sys::Object::new();
            set(&o, "label", bind_ref_to_js(&b.label)?);
            set(&o, "actionId", b.action_id.as_str().into());
            set(&o, "resultsPath", state_path_to_js(&b.results_path)?);
            set(&o, "minQueryChars", b.min_query_chars.into());
            set(&o, "handler", handler_to_js(&b.handler)?);
            set(&obj, "backend", o.into());
        }
        None => set(&obj, "backend", JsValue::NULL),
    }
    Ok(obj.into())
}

fn conditions_to_js(
    conditions: &[tentaflow_sdk_spec::protocol::ui::inline::QueryCondition],
) -> Result<JsValue, String> {
    let arr = js_sys::Array::new();
    for c in conditions {
        let o = js_sys::Object::new();
        set(&o, "field", c.field.as_str().into());
        set(&o, "op", c.op.as_str().into());
        set(&o, "value", bind_ref_to_js(&c.value)?);
        arr.push(&o.into());
    }
    Ok(arr.into())
}

fn bind_ref_to_js(br: &tentaflow_sdk_spec::protocol::ui::bind::BindRef) -> Result<JsValue, String> {
    use tentaflow_sdk_spec::protocol::ui::bind::BindRef;
    let obj = js_sys::Object::new();
    match br {
        BindRef::Literal(v) => {
            set(&obj, "kind", interned("literal"));
            set(&obj, "value", value_to_js(v)?);
        }
        BindRef::Bound(path) => {
            set(&obj, "kind", interned("bound"));
            set(&obj, "path", state_path_to_js(path)?);
        }
        BindRef::I18n { key, args } => {
            set(&obj, "kind", interned("i18n"));
            set(&obj, "key", key.as_str().into());
            let arr = js_sys::Array::new();
            for arg in args {
                let a = js_sys::Object::new();
                set(&a, "name", arg.name.as_str().into());
                set(&a, "value", bind_ref_to_js(&arg.value)?);
                arr.push(&a.into());
            }
            set(&obj, "args", arr.into());
        }
        BindRef::CollectionCount {
            collection_id,
            conditions,
        } => {
            set(&obj, "kind", interned("collection_count"));
            set(&obj, "collection_id", collection_id.as_str().into());
            set(&obj, "conditions", conditions_to_js(conditions)?);
        }
        BindRef::CollectionField {
            collection_id,
            id_path,
            field,
        } => {
            set(&obj, "kind", interned("collection_field"));
            set(&obj, "collection_id", collection_id.as_str().into());
            set(&obj, "id_path", state_path_to_js(id_path)?);
            set(&obj, "field", field.as_str().into());
        }
        BindRef::Match {
            on,
            cases,
            otherwise,
        } => {
            set(&obj, "kind", interned("match"));
            set(&obj, "on", bind_ref_to_js(on)?);
            let arr = js_sys::Array::new();
            for c in cases {
                let item = js_sys::Object::new();
                set(&item, "when", value_to_js(&c.when)?);
                set(&item, "then", bind_ref_to_js(&c.then)?);
                arr.push(&item.into());
            }
            set(&obj, "cases", arr.into());
            set(&obj, "otherwise", bind_ref_to_js(otherwise)?);
        }
        BindRef::Record { fields } => {
            set(&obj, "kind", interned("record"));
            let arr = js_sys::Array::new();
            for f in fields {
                let item = js_sys::Object::new();
                set(&item, "name", f.name.as_str().into());
                set(&item, "value", bind_ref_to_js(&f.value)?);
                arr.push(&item.into());
            }
            set(&obj, "fields", arr.into());
        }
    }
    Ok(obj.into())
}

// ----- Robots core app -----

// ----- Project Studio ("Projekty") -----
// One encoder per ProjectStudioPayload request variant. Requests carrying
// arrays/maps of structs take a JSON string parsed via serde (same pattern as
// encode_benchmark_save_request); simple fields are explicit parameters.
// i64 fields (ActivityList.before_id) cross the JS boundary as Option<String>
// and are parsed here - JS numbers cannot represent the full i64 range.

// ----- Project Studio F2: tests, runs, tasks, generation, notifications -----
// Multi-field mutating requests (CaseSave, RunCreate, TaskSave, ...) take ONE
// snake_case JSON string deserialized straight into the enum variant via its
// external tag - serde enforces field types and applies #[serde(default)], so
// the wasm signature never drifts from the protocol. Simple requests keep
// explicit parameters like the F1 section above.

#[wasm_bindgen]
pub struct ProjectStudioSha256 {
    inner: Option<sha2::Sha256>,
}

#[wasm_bindgen]
impl ProjectStudioSha256 {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Some(sha2::Sha256::default()),
        }
    }

    pub fn update(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        use sha2::Digest;
        self.inner
            .as_mut()
            .ok_or_else(|| JsError::new("hash is finalized"))?
            .update(bytes);
        Ok(())
    }

    #[wasm_bindgen(js_name = digestHex)]
    pub fn digest_hex(&mut self) -> Result<String, JsError> {
        use sha2::Digest;
        let inner = self
            .inner
            .take()
            .ok_or_else(|| JsError::new("hash is finalized"))?;
        Ok(hex::encode(inner.finalize()))
    }
}

// ----- Project Studio F3: test environments, build profiles, runners,
// automated runs, try-run, git/zip/api_spec sources, artifacts, code assist -----
// Same convention as F2: multi-field mutating requests (EnvironmentSave,
// BuildProfileSave, RunStartAuto, TryRunStart) take ONE snake_case JSON string
// parsed by serde; simple requests keep explicit parameters.

// ----- Project Studio F4: run schedules, ML Studio links, kanban status,
// project export/import -----
// Same convention as F2/F3: multi-field mutating requests (ScheduleSave,
// MlProjectCreateFromProject, MlLinkAttach, MlLinkUpdate, ProjectExportStart,
// ProjectImportApply) take ONE snake_case JSON string parsed by serde; simple
// requests keep explicit parameters. Every F4 response decodes through the
// generic ProjectStudio path - none of them carries raw bytes (the export
// archive is fetched over a signed URL, not the binary protocol).

// =============================================================================
// Code Studio - workspace'y, czlonkowie, sesje robocze.
//
// Kazdy wariant ma wlasny, typowany enkoder: argumenty przechodza przez granice
// JS -> WASM jako konkretne typy, a rama idzie na drut jako CBOR
// (`MessageBody::CodeStudioBody`). Jedyne pole podawane jako JSON to lista
// czlonkow w kreatorze - dokladnie tak samo jak `members_json` w Project Studio,
// bo wasm-bindgen nie przenosi `Vec<struct>` bez recznego mostu.
// =============================================================================

// -----------------------------------------------------------------------------
// Code Studio - session surface: filesystem, git broker, patch review, timeline,
// operations, approvals and grants, runs, exec and terminal, settings, index.
//
// Every request here crosses as ONE snake_case JSON string parsed straight into
// the enum variant through serde's external tag. That is the Project Studio F2
// policy (`encode_project_studio_json_request`) and it is the right one for this
// family: fields are append-only with `#[serde(default)]`, so a later field
// needs no change on this side of the bridge, and serde - not a hand-kept
// argument list - enforces the types.
// -----------------------------------------------------------------------------

// =============================================================================
// TentaQuant - the quantum lab app (`MessageBody::TentaQuantBody`). Requests
// are built from a JSON object of their fields, same as TentaNas: the module
// passes the payload it already holds, the enum is deserialized from
// `{ variant: fields }`, and a new variant needs no hand-written encoder.
// Every request but `LabList` carries `instance_id` - the laboratory it means -
// because the package is multi-instance.
//
// `FileUploadChunkRequest` is the one exception: its `bytes` are a Uint8Array,
// which has no place in a JSON object, so it takes typed arguments.
// =============================================================================

// TentaVM - the virtualization app (`MessageBody::TentaVmBody`). Every request
// is built from a JSON object of its fields, same as TentaNas: the dashboard
// passes the payload it already holds, the enum is deserialized from
// `{ variant: fields }`, and new variants need no hand-written encoder.
// `instance_id` is a REQUIRED field of every request - a dashboard that omits
// it fails here instead of addressing the wrong environment.
// =============================================================================
