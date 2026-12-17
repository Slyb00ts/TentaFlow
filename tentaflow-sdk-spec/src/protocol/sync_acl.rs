// =============================================================================
// File: protocol/sync_acl.rs - sync ACL and explicit-share host-function ABI payloads
// Purpose: CBOR inputs of `sync_acl_upsert_v1`, `sync_acl_delete_v1`,
// `sync_share_grant_v1` and `sync_share_revoke_v1`. The ACL metadata decides
// which nodes and users receive an addon's synced resource; the closed
// vocabularies (scope, subject kind, action) are numbers on the wire.
// Example: `SyncShareInput { subject_type: SyncShareSubject::User, action: SyncShareAction::Read, .. }`
// =============================================================================

use minicbor::{Decode, Encode};

wire_enum! {
    /// Who may see a synced resource, besides its owner.
    pub enum SyncVisibilityScope {
        Private = 0 => "private",
        Own = 1 => "own",
        Assigned = 2 => "assigned",
        Department = 3 => "department",
        ManagerSubtree = 4 => "manager_subtree",
        ExplicitShare = 5 => "explicit_share",
        All = 6 => "all",
    }
}

wire_enum! {
    /// What an explicit share is granted to.
    pub enum SyncShareSubject {
        User = 0 => "user",
        Node = 1 => "node",
    }
}

wire_enum! {
    /// What an explicit share allows.
    pub enum SyncShareAction {
        Read = 0 => "read",
        Write = 1 => "write",
        SyncReceive = 2 => "sync_receive",
        Admin = 3 => "admin",
    }
}

/// Input of `sync_acl_upsert_v1`. `resource_type` (1-128 bytes) and
/// `resource_id` (1-256 bytes) are the addon's own names.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SyncAclUpsertInput {
    #[n(0)]
    pub resource_type: String,
    #[n(1)]
    pub resource_id: String,
    #[n(2)]
    pub owner_user_id: Option<String>,
    #[n(3)]
    pub assigned_user_id: Option<String>,
    #[n(4)]
    pub department_id: Option<String>,
    #[n(5)]
    pub manager_user_id: Option<String>,
    #[n(6)]
    pub visibility_scope: SyncVisibilityScope,
}

/// Input of `sync_acl_delete_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SyncAclDeleteInput {
    #[n(0)]
    pub resource_type: String,
    #[n(1)]
    pub resource_id: String,
}

/// Input of `sync_share_grant_v1` and `sync_share_revoke_v1`. `subject_id`
/// (1-256 bytes) is a user id or a node id, as `subject_type` says.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct SyncShareInput {
    #[n(0)]
    pub resource_type: String,
    #[n(1)]
    pub resource_id: String,
    #[n(2)]
    pub subject_type: SyncShareSubject,
    #[n(3)]
    pub subject_id: String,
    #[n(4)]
    pub action: SyncShareAction,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNC_ACL_UPSERT_GOLDEN: &str = "a50067636f6e746163740163632d310263752d370463642d320604";

    /// Pins the bytes addons built against this crate send: a renumbered
    /// scope would silently widen or narrow who receives a resource.
    #[test]
    fn sync_acl_upsert_input_bytes_are_pinned() {
        let input = SyncAclUpsertInput {
            resource_type: "contact".into(),
            resource_id: "c-1".into(),
            owner_user_id: Some("u-7".into()),
            assigned_user_id: None,
            department_id: Some("d-2".into()),
            manager_user_id: None,
            visibility_scope: SyncVisibilityScope::ManagerSubtree,
        };
        let bytes = minicbor::to_vec(&input).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, SYNC_ACL_UPSERT_GOLDEN);
        let back: SyncAclUpsertInput = minicbor::decode(&bytes).expect("decode");
        assert_eq!(back, input);
    }
}
