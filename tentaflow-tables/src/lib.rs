//! "Tabele i zapytania": tables and queries over the files of the store.
//!
//! TentaFlow runs an Iceberg catalog (Lakekeeper on PostgreSQL), Trino and
//! Spark in containers of its own, in a network without a way out. They have
//! no accounts: TentaFlow gives them their tokens (`issuer.rs`), answers what
//! may be done (`decide.rs`) and serves the store to them (`service.rs`).

pub mod catalog;
pub mod copies;
pub mod decide;
pub mod door;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod files;
pub mod gate;
pub mod issuer;
pub mod jobs;
pub mod look;
pub mod runs;
pub mod secrets;
pub mod service;
pub mod stack;
pub mod trino;
pub mod trouble;
mod wire;
