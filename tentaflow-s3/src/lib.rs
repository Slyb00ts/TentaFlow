//! tentaflow-s3: S3-compatible object storage engine (plan LH-01).
//!
//! s3s types are confined to `service/`, `auth.rs`, `access.rs`, `carry.rs`,
//! `relay.rs`, `search.rs`, `local.rs` and `server.rs`; the storage engine
//! (`store/`) works on its own types, and so do the policy engine (`policy.rs`, `authz.rs`) and STS sessions
//! (`sts.rs`).

pub mod access;
pub mod auth;
pub mod authz;
pub mod carry;
pub mod error;
pub mod forward;
pub mod local;
pub mod platform;
pub mod policy;
pub mod relay;
pub mod search;
pub mod server;
pub mod service;
pub mod sign;
pub mod store;
pub mod sts;

pub use error::{Error, Result};
pub use platform::{
    AccessRecord, AuditEvent, AuthzRequest, BucketRecord, Grant, InstanceKey, KeyEntry,
    OutboxEntry, Platform, Principal, SecuritySettings, StaticPlatform,
};
