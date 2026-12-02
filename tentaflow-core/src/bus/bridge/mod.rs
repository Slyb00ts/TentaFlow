// =============================================================================
// File: bus/bridge/mod.rs - TentaBus bridges to external brokers
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md, sections 12 and 13. This is the foundation
// only: the configuration model (`model`), and its storage and lifecycle
// (`store`): the bridge row, the dedicated key that acts for it, its secrets.
// Runtime, drivers, wire and dispatch come with later packages.
// =============================================================================
// M5-0d adds the runtime (PLAN-M5-MOSTKI section 14): `supervisor` decides
// which pumps run on this node, `pump_out` and `pump_in` move the messages,
// `driver` is what a protocol implements, and the rest are the pieces the
// pumps share (`mapping`, `backoff`, `status`, `addr_guard`, `tls`).
// =============================================================================

pub mod addr_guard;
pub mod audit;
pub mod backoff;
pub mod driver;
pub mod mapping;
pub mod model;
pub mod pump;
pub mod pump_in;
pub mod pump_out;
pub mod status;
pub mod store;
pub mod supervisor;
pub mod test_connection;
pub mod tls;

#[cfg(test)]
mod runtime_tests;
#[cfg(test)]
mod test_support;

/// Prefix of the name of the general API key a bridge owns ("Mostek: <name>").
pub const KEY_NAME_PREFIX: &str = "Mostek: ";

/// The `origin` of a call a bridge makes: `publish` stamps it as `tf.origin`.
pub const BRIDGE_ORIGIN: &str = "bridge";

pub use crate::db::repository::bus_bridges::{BridgeRepoError, NO_TOKEN_VERIFIER_PREFIX};
