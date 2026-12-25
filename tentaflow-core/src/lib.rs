// =============================================================================
// Plik: lib.rs
// Opis: TentaFlow Core - wspolna biblioteka dla Router, Desktop i Mobile.
// =============================================================================

// The async mesh dispatcher contains the shared HTTP pool through several
// service registries. Its Send proof exceeds the compiler's default depth.
#![recursion_limit = "256"]

// Self-alias umozliwia proc-macrom z `tentaflow-macros` uzywac bezwzglednej
// sciezki `::tentaflow_core::dispatch::*` zarowno w zewnetrznych crate'ach jak
// i w kodzie samego tentaflow-core (handlerom).
extern crate self as tentaflow_core;

pub mod benchmark;
pub mod bus;
pub mod code_studio;
pub mod collab;
pub mod compliance;
pub mod config;
pub mod crypto;
pub mod db;
pub mod elevation;
pub mod error;
pub mod events;
pub mod external_services;
pub mod flow_engine;
pub mod flow_runtime;
pub mod gpu_telemetry;
pub mod hub;
pub mod inference;
pub mod memory;
pub mod mesh;
pub mod metrics;
pub mod ml_studio;
pub mod model_history;
/// PostgreSQL client shared by the bridges and the lakehouse modules (TB-05).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod pg;
pub mod net;
pub mod project_studio;
pub mod prompts;
pub mod provider_accounts;
pub mod routing;
pub mod scheduler;
pub mod services;
pub mod services_repo;
pub mod sla;
pub mod skills;
pub mod skills_hub;
pub mod stt;
pub mod sync;
pub mod documents;
pub mod text_rules;
pub mod tts;
pub mod vision;
pub mod vision_models;
#[cfg(all(unix, feature = "camera", feature = "inference-vision-gpu"))]
pub mod vision_worker;
pub mod web_research;

// macos_ffi: dlopen helpery dla libMLXBridge.dylib. Zawsze aktywne na
// macOS/iOS (apple-tts), oraz pod feature flags mlx-whisper/mlx-kokoro
// gdziekolwiek indziej (te dwa featury wlaczaja go na desktop macOS,
// gdzie target gate i tak by go aktywował, ale zachowujemy explicit dla
// czytelnosci). Na Linux/Windows: niedostepne.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    feature = "inference-mlx-whisper",
    feature = "inference-mlx-kokoro"
))]
pub mod macos_ffi;

pub mod api;
pub mod audit;
pub mod auth;
pub mod dispatch;
pub mod util;

pub mod addon;
pub mod agents;
pub mod deploy;
pub mod license;
pub mod lifecycle_signal;
pub mod malloc_arenas;
pub mod meeting;
pub mod paths;
pub mod processes;
pub mod profiling;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod s3;
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub mod tables;
pub mod tentanas;
pub mod tentavm;
pub mod system_check;
pub mod tentaquant;
pub mod bootstrap;
pub mod upgrade;

#[cfg(target_os = "windows")]
pub mod firewall_check;
