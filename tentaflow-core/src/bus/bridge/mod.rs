// =============================================================================
// File: bus/bridge/mod.rs - TentaBus bridges to external brokers
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md, sections 12 and 13. This is the foundation
// only: the configuration model (`model`), and its storage and lifecycle
// (`store`): the bridge row, the dedicated key that acts for it, its secrets.
// Runtime, drivers, wire and dispatch come with later packages.
// =============================================================================

pub mod model;
pub mod store;

/// Prefix of the name of the general API key a bridge owns ("Mostek: <name>").
pub const KEY_NAME_PREFIX: &str = "Mostek: ";

pub use crate::db::repository::bus_bridges::{BridgeRepoError, NO_TOKEN_VERIFIER_PREFIX};
