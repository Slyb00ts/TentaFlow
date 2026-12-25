// =============================================================================
// Plik: api/mod.rs
// Opis: Handlery API - OpenAI-compatible API i Dashboard REST API.
// =============================================================================

use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Empty};
use hyper::body::Bytes;

/// The body of an answer of the HTTP server.
pub type AnswerBody = UnsyncBoxBody<Bytes, Box<dyn std::error::Error + Send + Sync>>;

pub fn no_body() -> AnswerBody {
    let never = |e: std::convert::Infallible| -> Box<dyn std::error::Error + Send + Sync> {
        match e {}
    };
    AnswerBody::new(Empty::new().map_err(never))
}

pub mod openai;

pub mod frame_pickup;

pub mod rate_limit;

pub mod frames;

#[cfg(feature = "camera")]
pub mod recording;

pub mod legal;

pub mod model_bundle;

pub mod ml_studio_export;
pub mod project_studio_export;
pub mod tentaquant_artifact;

pub mod ml_studio_share;

pub mod dashboard;

/// Thin external REST endpoint for TentaBus (PLAN §6.5/M4).
pub mod bus_rest;
pub mod bus_schema_rest;

/// Published flows as REST services with an address of their own.
pub mod flow_jobs;
pub mod flow_service;
/// The same flows as SOAP services, described by WSDL.
pub mod soap_service;

/// The published schemas of FHIR R4.
pub mod fhir_schemas;

/// Results that other systems send to a one-time address.
pub mod callbacks;
pub mod request_log;
pub mod addresses;
pub mod sites;

pub mod unified_server;

/// Per-installation HTTPS certificate generation and reuse.
pub mod tls_check;
pub mod tls_identity;
pub mod tls_pem;
pub mod tls_store;

pub mod mtls;
