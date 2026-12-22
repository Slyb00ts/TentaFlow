//! Storage engine: volume layout, data path, checksums, metadata, listing.

pub mod checksum;
pub mod cors;
pub mod engine;
pub mod events;
pub mod inventory;
pub mod io;
pub mod lifecycle;
pub mod list;
pub mod lock;
pub mod meta;
pub mod quota;
pub mod security;
pub mod sse;
pub mod states;
pub mod sweep;
pub mod token;
pub mod volume;

pub use engine::{Engine, EngineConfig, OrphanBucket, VolumeScan};

#[cfg(test)]
mod tests;
