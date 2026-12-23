//! Storage engine: volume layout, data path, checksums, metadata, listing.

pub mod checksum;
pub(crate) mod clock;
pub mod cors;
pub mod engine;
pub mod events;
pub mod feed;
pub mod fields;
pub mod inventory;
pub mod io;
pub mod keeping;
pub mod kind;
pub mod lifecycle;
pub mod list;
pub mod lock;
pub mod meta;
pub mod naming;
pub mod occupancy;
pub mod quota;
pub mod security;
pub mod sse;
pub mod states;
pub mod sweep;
pub mod token;
pub mod transfer;
pub mod volume;

pub use engine::{Engine, EngineConfig, OrphanBucket, VolumeScan};

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod transfer_tests;
