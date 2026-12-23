// =============================================================================
// File: org_history.rs
// Purpose: Types of the organizational structure's history and planned
//          reorganizations (docs/ORG_STRUCTURE_PLAN.md §2.4, §3.4, §6.3). The
//          requests and responses themselves are variants of
//          `OrgStructurePayload` (org_structure.rs); the shapes they carry are
//          here so that file stays readable.
//
//          History is read by every member of the organization, but the
//          position history of a person is an administrator's and the
//          person's own: `personal_visible` in an answer says whether the
//          caller got it, so the screen can say what is left out instead of
//          showing a gap. A planned reorganization is an administrator's
//          document from its first draft to its approval.
//
//          Append-only, like the payload: a field added later MUST carry
//          `#[serde(default)]`; a rename breaks every deployed peer.
// =============================================================================

use serde::{Deserialize, Serialize};

use crate::org_structure::OrgSubject;
use crate::org_structure::OrgWriteOp;

/// One field of an entity that changed. Values are the stored ones (an id for a
/// reference); the `*_label` is what the screen shows in its place (a unit or
/// position name) and is absent for plain values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OrgFieldChange {
    pub field: String,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub before_label: Option<String>,
    #[serde(default)]
    pub after_label: Option<String>,
}

/// One operation of a batch or an import, as the audit trail lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OrgHistoryOp {
    pub action: String,
    /// `unit`, `position`, `assignment`, `unit_type`, `external_person` ...
    pub target_kind: String,
    pub target_id: String,
    #[serde(default)]
    pub target_name: Option<String>,
}

/// One entry of the audit trail of the structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OrgHistoryEntry {
    /// The id of the audit row.
    pub id: i64,
    /// When it was written (UTC, `YYYY-MM-DD HH:MM:SS`).
    pub at: String,
    #[serde(default)]
    pub actor_user_id: Option<String>,
    #[serde(default)]
    pub actor_name: Option<String>,
    /// The audit action, e.g. `org.unit.move`.
    pub action: String,
    /// `unit`, `position`, `assignment`, `unit_type`, `external_person`,
    /// `structure` (a batch or an import), `change_set`, `settings`.
    pub target_kind: String,
    pub target_id: String,
    #[serde(default)]
    pub target_name: Option<String>,
    /// The unit the change belongs to, when it belongs to one.
    #[serde(default)]
    pub unit_id: Option<String>,
    #[serde(default)]
    pub unit_name: Option<String>,
    /// The day the change takes (took) effect; the day it was written when the
    /// change has no date of its own.
    #[serde(default)]
    pub effective_date: Option<String>,
    #[serde(default)]
    pub changes: Vec<OrgFieldChange>,
    /// The operations of a batch or an import, in order.
    #[serde(default)]
    pub ops: Vec<OrgHistoryOp>,
    /// Operations of a batch left out because they are personal data the
    /// caller may not see.
    #[serde(default)]
    pub hidden_ops: u32,
    /// Who holds (held) the position, for an assignment entry.
    #[serde(default)]
    pub subject: Option<OrgSubject>,
    #[serde(default)]
    pub subject_name: Option<String>,
    /// The position an assignment entry is about.
    #[serde(default)]
    pub position_id: Option<String>,
    #[serde(default)]
    pub position_name: Option<String>,
    /// `batch` or `import` when the entry summarises many operations.
    #[serde(default)]
    pub source: Option<String>,
}

/// One difference between two states of the structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OrgDiffItem {
    /// `added`, `removed` or `changed`.
    pub change: String,
    /// `unit`, `position` or `assignment`.
    pub entity: String,
    /// `unit_id`, `position_id` or the assignment's position id.
    pub id: String,
    /// The unit's or the position's name (the position's for an assignment).
    pub name: String,
    /// The unit the entity belongs to (its own id for a unit).
    #[serde(default)]
    pub unit_id: Option<String>,
    /// The field of a `changed` item.
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub before_label: Option<String>,
    #[serde(default)]
    pub after_label: Option<String>,
    /// The person of an assignment item.
    #[serde(default)]
    pub subject: Option<OrgSubject>,
    #[serde(default)]
    pub subject_name: Option<String>,
}

/// A planned reorganization: a named set of dated operations that waits for one
/// approval by an administrator other than its author, then takes effect on its
/// day (the operations are dated writes, so nothing switches over at night).
///
/// States: `draft` (being written), `pending` (waits for the approval),
/// `approved` (approved, not applied - transient), `applied` (its operations are
/// in the structure, dated), `withdrawn`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct OrgChangeSet {
    pub id: String,
    pub name: String,
    pub effective_date: String,
    pub state: String,
    /// The administrator who last changed the content: the one who may not approve it.
    pub author_user_id: String,
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub approver_user_id: Option<String>,
    #[serde(default)]
    pub approver_name: Option<String>,
    pub created_at_ms: i64,
    pub op_count: u32,
    /// The operations; only in the answers that ask for one change set.
    #[serde(default)]
    pub ops: Vec<OrgWriteOp>,
    /// Why the author plans it.
    #[serde(default)]
    pub note: Option<String>,
    /// Set on a `draft` another administrator sent back (`approver_name`).
    #[serde(default)]
    pub reject_reason: Option<String>,
}
