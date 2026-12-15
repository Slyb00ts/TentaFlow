//! tentaflow-s3: S3-compatible object storage engine (plan LH-01).
//!
//! s3s types are confined to `service/`, `auth.rs`, `access.rs` and
//! `server.rs`; the storage engine (`store/`) works on its own types.

pub mod access;
pub mod auth;
pub mod error;
pub mod platform;
pub mod server;
pub mod service;
pub mod store;

pub use error::{Error, Result};
pub use platform::{
    AccessRecord, AuditEvent, AuthzRequest, BucketRecord, KeyEntry, Platform, Principal,
    StaticPlatform,
};
