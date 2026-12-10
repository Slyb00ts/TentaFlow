// =============================================================================
// File: model_conversion.rs
// Purpose: Wire types for the TF→ONNX model-conversion wizard step (ROADMAP
//          Z11). Deploying a TensorFlow model (SavedModel/H5) first has to go
//          through the `tf-onnx-converter` python-bundle service; conversion
//          runs the same ASYNC START + POLL contract already used for the
//          PyTorch→ONNX LLM export (`MlStudioFtExportRequest` /
//          `MlStudioFtExportStatusRequest`, `dispatch/ml_studio.rs` +
//          `ml_studio/export_llm.rs`): the start handler kicks off a
//          background task and answers immediately with `status="converting"`;
//          the status handler is a cheap DB read the wizard polls.
//
// State lives in `services.config_json` of the TARGET service row - reused
// per the ZADANIA.md Z11 allocation, no new table. Packed into one
// `ModelConversionPayload` inner enum so the whole surface burns one
// `MessageBody` discriminant slot (same pack pattern as events.rs / storage.rs).
//
// Append-only: new variants go at the END of `ModelConversionPayload` and new
// struct fields carry `#[serde(default)]`, so a peer that predates a field
// still decodes the message instead of failing the frame.
//
// `tolerance` travels WITH the start request rather than living as a server
// default: the caller (wizard) picks the acceptable numeric drift for the
// specific model being converted, and the PASS/FAIL decision against it is
// made by Core (`dispatch/model_conversion.rs::evaluate_tolerance`), not by
// the converter service - the service only reports the measured
// `max_abs_diff` it computed against a REAL test input (a synthetic/random
// comparison would give a false sense of safety, see ZADANIA.md Z11 pitfalls).
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// Starts an async TF→ONNX conversion job for an existing `services` row
/// (`service_id`). `source_path` is a SavedModel directory or a `.h5` file on
/// the node's filesystem; `source_format` distinguishes the two so the
/// converter service does not have to sniff it. `tolerance` is the maximum
/// acceptable `max_abs_diff` between the original TF model and the converted
/// ONNX model on the converter's real test input.
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelConversionStartRequest {
    pub service_id: i64,
    pub source_path: String,
    /// "tensorflow_savedmodel" | "tensorflow_h5".
    pub source_format: String,
    /// "fp32" | "fp16".
    pub precision: String,
    pub tolerance: f64,
    /// Path to a `.npy` file holding ONE real sample input, used by the
    /// converter to run a numeric-compatibility check between the original TF
    /// model and the converted ONNX model. `None` skips the check entirely -
    /// the conversion may still finish `succeeded`, but
    /// `ModelConversionStatusResponse::validated` is then explicitly `false`,
    /// never a silent pass (ZADANIA.md Z11 pitfall #2: a placeholder/absent
    /// comparison must not read as "close enough"). Added at the end of the
    /// struct, wire-compatible via `#[serde(default)]` - no `SCHEMA_VERSION`
    /// bump needed.
    #[serde(default)]
    pub test_input_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelConversionStartResponse {
    pub service_id: i64,
    /// Always "converting" on a successful start - the wizard polls
    /// `StatusRequest` for the terminal state.
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelConversionStatusRequest {
    pub service_id: i64,
}

/// `status`: "none" (never started) | "converting" | "succeeded" | "failed"
/// (conversion itself errored, OR it converted but the measured
/// `max_abs_diff` exceeded the requested `tolerance` - both are a real
/// failure requiring the TF-serving fallback, not a warning; `error` carries
/// the reason either way).
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct ModelConversionStatusResponse {
    pub service_id: i64,
    pub status: String,
    #[serde(default)]
    pub onnx_path: Option<String>,
    #[serde(default)]
    pub max_abs_diff: Option<f64>,
    #[serde(default)]
    pub tolerance_passed: Option<bool>,
    #[serde(default)]
    pub error: Option<String>,
    /// Whether this conversion was actually numerically compared against the
    /// original TF model on a REAL test input and passed tolerance
    /// (`ModelConversionStartRequest::test_input_path` supplied AND
    /// `tolerance_passed == Some(true)`). A `succeeded` conversion with
    /// `validated=false` means an ONNX file exists but nobody compared it to
    /// the original model - the wizard must never render that the same as a
    /// validated pass.
    #[serde(default)]
    pub validated: bool,
}

/// The whole TF→ONNX conversion surface behind one
/// `MessageBody::ModelConversionBody`.
#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub enum ModelConversionPayload {
    StartRequest(ModelConversionStartRequest),
    StartResponse(ModelConversionStartResponse),
    StatusRequest(ModelConversionStatusRequest),
    StatusResponse(ModelConversionStatusResponse),
}
