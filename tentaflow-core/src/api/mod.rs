// =============================================================================
// Plik: api/mod.rs
// Opis: Handlery API - OpenAI-compatible API i Dashboard REST API.
// =============================================================================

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
pub mod flow_service;

/// Results that other systems send to a one-time address.
pub mod callbacks;

pub mod unified_server;

/// Per-installation HTTPS certificate generation and reuse.
pub mod tls_check;
pub mod tls_identity;
pub mod tls_pem;
pub mod tls_store;

pub mod mtls;
