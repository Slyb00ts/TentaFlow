// ============ File: services/org/mod.rs - F2 P1.a multi-tenant org module ============
//
// Foundation for the F2 RBAC + org-isolation work. This chunk (P1.a) covers
// schema, public types and the CRUD repository only. Middleware that scopes
// incoming requests by org and the CLI surface land in P1.b / P1.c.
//
// The `org-default` row is seeded by migration v32 so every pre-existing
// row (cameras, addons, audit log, ...) backfills cleanly to a single
// tenant. New nodes start with the same single-tenant row; multi-tenant
// deployments add more via the CLI in P1.c.

pub mod erasure;
pub mod error;
pub mod repo;

pub use error::{OrgError, Result};
pub use repo::{
    add_membership, confirm_database_cleared, create_organization, delete_organization,
    get_organization, get_user_role_in_org, list_memberships_for_org, list_memberships_for_user,
    list_organizations, list_roles, organization_deletion_blockers, remove_membership,
    set_membership_role, update_organization, OrgDeletionBlocker, OrgPatch,
};

/// Slug of the default organization created by migration v32. All historical
/// rows are backfilled to this org so an upgrade-in-place node keeps working
/// without operator action. The slug is also the bootstrap target for the
/// admin CLI in P1.c - `tentaflow-cli org create` requires a different slug.
pub const DEFAULT_ORG_ID: &str = "org-default";
pub const DEFAULT_ORG_SLUG: &str = "default";

/// The roles every node creates and extends with its own migrations. Nothing
/// else edits them, so their permissions are those of the build that runs here:
/// a list that arrives from another node can only be one an older build wrote,
/// and storing it would undo the migrations that came after.
pub(crate) const BUILT_IN_ROLE_IDS: [&str; 10] = [
    "role-org-admin",
    "role-org-operator",
    "role-org-viewer",
    "role-dpo",
    "role-supervisor",
    // Those of the ready roles (`auth::ready_roles`).
    "role-analyst",
    "role-researcher",
    "role-biobank-operator",
    "role-auditor",
    "role-member",
];

/// The roles a member is given by name, by the command line and by the page
/// "Organizations": the five seeded by migration v32.
pub const MEMBER_ROLES: &[&str] = &[
    "org_admin",
    "org_operator",
    "org_viewer",
    "dpo",
    "supervisor",
];

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Organization {
    pub org_id: String,
    pub name: String,
    pub slug: String,
    pub contact_email: Option<String>,
    pub dpo_contact: Option<String>,
    pub retention_policy_json: Option<String>,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Role {
    pub role_id: String,
    pub name: String,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct OrgMembership {
    pub org_id: String,
    pub user_id: String,
    pub role_id: String,
    pub granted_at: String,
    pub granted_by: String,
}
