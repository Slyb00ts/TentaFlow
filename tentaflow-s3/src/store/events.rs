//! Object events of a bucket (plan §7.9): which changes a bucket reports,
//! and the outbox rows the writer adds in the transaction of the change. The
//! host delivers them (TentaBus in `tentaflow-core`) and acknowledges what it
//! delivered, so an event is delivered at least once, also across a crash.

use serde::{Deserialize, Serialize};

pub const CREATED_PUT: &str = "ObjectCreated:Put";
pub const CREATED_COPY: &str = "ObjectCreated:Copy";
pub const CREATED_COMPLETE: &str = "ObjectCreated:CompleteMultipartUpload";
pub const REMOVED_DELETE: &str = "ObjectRemoved:Delete";
pub const REMOVED_MARKER: &str = "ObjectRemoved:DeleteMarkerCreated";
pub const LIFECYCLE_DELETE: &str = "LifecycleExpiration:Delete";
pub const LIFECYCLE_MARKER: &str = "LifecycleExpiration:DeleteMarkerCreated";

/// Which events a bucket reports, and where to (the host's own target,
/// opaque to the engine).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsConfig {
    /// `ObjectCreated:*`.
    pub created: bool,
    /// `ObjectRemoved:*` and `LifecycleExpiration:*`.
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
    pub target: serde_json::Value,
}

impl EventsConfig {
    pub fn wants(&self, kind: &str, key: &str) -> bool {
        let category = if kind.starts_with("ObjectCreated:") {
            self.created
        } else {
            self.removed
        };
        category
            && self.prefix.as_deref().is_none_or(|p| key.starts_with(p))
            && self.suffix.as_deref().is_none_or(|s| key.ends_with(s))
    }
}

/// How a change came about: the event kind it reports and who made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Via {
    #[default]
    Put,
    Copy,
    Complete,
    Delete,
    Lifecycle,
}

/// Who made a change (`Principal::owner_id`), for the event; the lifecycle
/// has none.
#[derive(Debug, Clone, Default)]
pub struct Origin {
    pub via: Via,
    pub actor: Option<String>,
    /// What the sender said of a new version, compared already.
    pub checked: Option<super::transfer::Checked>,
    /// The new version is a copy of one the file has: it is no repeat, and
    /// nobody sent it.
    pub in_place: bool,
}

impl Origin {
    pub fn new(via: Via, actor: Option<&str>) -> Self {
        Self {
            via,
            actor: actor.map(str::to_string),
            ..Self::default()
        }
    }

    pub fn created_kind(&self) -> &'static str {
        match self.via {
            Via::Copy => CREATED_COPY,
            Via::Complete => CREATED_COMPLETE,
            _ => CREATED_PUT,
        }
    }

    pub fn removed_kind(&self, marker_created: bool) -> &'static str {
        match (self.via, marker_created) {
            (Via::Lifecycle, true) => LIFECYCLE_MARKER,
            (Via::Lifecycle, false) => LIFECYCLE_DELETE,
            (_, true) => REMOVED_MARKER,
            (_, false) => REMOVED_DELETE,
        }
    }
}

/// One outbox row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectEvent {
    /// Outbox sequence number, increasing; acknowledged up to a number.
    pub seq: i64,
    pub time_ms: i64,
    pub kind: String,
    pub key: String,
    pub version_id: Option<String>,
    pub size: u64,
    pub etag: Option<String>,
    pub actor: Option<String>,
}
