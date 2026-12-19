// ============ File: services/rbac/middleware.rs - per-request OrgContext resolver ============
//
// `OrgContext` is the per-request snapshot of (user_id, org_id, role_id,
// permissions) that handlers consume to scope their work. It is materialised
// once at request entry (`resolve_org_context`) and threaded through the
// dispatch / host-fn boundary so the matrix is not re-queried on every
// permission check inside a single request.
//
// Resolution rules:
//   * `requested_org_id = Some(org)` - verify the user is a member of `org`,
//     emit `NotMemberOfOrg` otherwise. This is the case for browser sessions
//     that pin an org via `X-Org-Id` header (or the WS subprotocol payload).
//   * `requested_org_id = None` - pick the user's first / default org. When
//     a user belongs to several orgs and does not pin one explicitly, the
//     binding is non-deterministic from the caller's perspective; the
//     dashboard is responsible for sending `X-Org-Id` once it knows which
//     org the user picked in the org-switcher UI. Backward-compat: most
//     existing nodes are single-tenant (every user belongs to `org-default`
//     only) so this branch returns the only membership.
//   * No memberships at all → `NoMembership`. Handler maps to HTTP 403.

use std::collections::HashSet;
use std::sync::Arc;

use parking_lot::RwLock;
use thiserror::Error;

use super::permissions::PermissionMatrix;
use crate::db::DbPool;
use crate::services::org::repo;

#[derive(Debug, Clone)]
pub struct OrgContext {
    pub user_id: String,
    pub org_id: String,
    pub role_id: String,
    /// Snapshot of the role's permission list captured at resolve time. Stays
    /// stable for the duration of the request - a role grant change concurrent
    /// with an in-flight handler does not flip an Allow into a Deny mid-call.
    pub permissions: HashSet<String>,
}

impl OrgContext {
    pub fn has(&self, perm: &str) -> bool {
        self.permissions.contains(perm)
    }
}

#[derive(Debug, Error)]
pub enum OrgContextError {
    #[error("missing or invalid session")]
    NoSession,

    #[error("user '{0}' has no organization membership")]
    NoMembership(String),

    #[error("invalid org_id header: {0}")]
    InvalidOrgHeader(String),

    #[error("user '{user_id}' is not a member of org '{org_id}'")]
    NotMemberOfOrg { user_id: String, org_id: String },

    #[error("rbac db error: {0}")]
    Db(String),
}

/// Resolve the org context for a single request. The caller is responsible for
/// providing the authenticated `user_id` (extracted from the session by the
/// WS handshake or HTTP auth layer); this function does not authenticate.
///
/// `requested_org_id` carries the org pinned by the client (header /
/// subprotocol). When it is `None`, the user's only / first membership is
/// selected. Empty strings in `requested_org_id` are treated as malformed and
/// rejected - a downstream caller that sees an empty header must surface
/// `InvalidOrgHeader` rather than silently fall back to the default org.
pub fn resolve_org_context(
    db: &DbPool,
    user_id: &str,
    requested_org_id: Option<&str>,
) -> Result<OrgContext, OrgContextError> {
    if user_id.is_empty() {
        return Err(OrgContextError::NoSession);
    }
    if let Some(req) = requested_org_id {
        if req.is_empty() {
            return Err(OrgContextError::InvalidOrgHeader(
                "empty org_id".to_string(),
            ));
        }
    }

    let memberships = repo::list_memberships_for_user(db, user_id)
        .map_err(|e| OrgContextError::Db(e.to_string()))?;
    if memberships.is_empty() {
        return Err(OrgContextError::NoMembership(user_id.to_string()));
    }

    let chosen = match requested_org_id {
        Some(req) => memberships
            .into_iter()
            .find(|(org, _)| org.org_id == req)
            .ok_or_else(|| OrgContextError::NotMemberOfOrg {
                user_id: user_id.to_string(),
                org_id: req.to_string(),
            })?,
        // `list_memberships_for_user` orders by `created_at ASC, org_id ASC`,
        // so the default branch is deterministic for a given user.
        None => memberships.into_iter().next().expect("non-empty checked"),
    };

    let (org, role) = chosen;
    let permissions: HashSet<String> = role.permissions.into_iter().collect();
    Ok(OrgContext {
        user_id: user_id.to_string(),
        org_id: org.org_id,
        role_id: role.role_id,
        permissions,
    })
}

/// The organization one open dashboard connection works in, with the rights the
/// user has there. The connection outlives changes of both, so what was resolved
/// holds only for the generation of the permission matrix it was read under;
/// every change of a membership or role, local or replicated, moves that on.
pub struct SessionOrgContext {
    /// `None` for a session nobody signed in to: what it starts with stays.
    account: Option<(DbPool, String)>,
    resolved: RwLock<Option<Resolved>>,
}

struct Resolved {
    generation: u64,
    /// `None` when the user belongs to no organization.
    context: Option<Arc<OrgContext>>,
}

impl SessionOrgContext {
    pub fn of_user(db: DbPool, user_id: String) -> Self {
        Self {
            account: Some((db, user_id)),
            resolved: RwLock::new(None),
        }
    }

    pub fn anonymous() -> Self {
        Self {
            account: None,
            resolved: RwLock::new(Some(Resolved {
                generation: 0,
                context: None,
            })),
        }
    }

    /// A session that stays in `org_id`, without rights. Only for tests, the
    /// integration ones included; a connection uses [`Self::of_user`].
    #[doc(hidden)]
    pub fn fixed(org_id: &str) -> Self {
        let session = Self::anonymous();
        let context = OrgContext {
            user_id: String::new(),
            org_id: org_id.to_owned(),
            role_id: String::new(),
            permissions: HashSet::new(),
        };
        if let Some(resolved) = session.resolved.write().as_mut() {
            resolved.context = Some(Arc::new(context));
        }
        session
    }

    /// The context, when nothing has changed since it was resolved. Reads no
    /// database: the answer costs one atomic load.
    pub fn cached(&self) -> Option<Option<Arc<OrgContext>>> {
        let resolved = self.resolved.read();
        let resolved = resolved.as_ref()?;
        let fresh = self.account.is_none()
            || resolved.generation == PermissionMatrix::global().generation();
        fresh.then(|| resolved.context.clone())
    }

    /// The context as it is now, read from the database when something has
    /// changed. A session stays in its organization for as long as the user
    /// belongs to it. `None` also when the database does not answer; that is not
    /// remembered.
    pub fn current(&self) -> Option<Arc<OrgContext>> {
        if let Some(context) = self.cached() {
            return context;
        }
        let (db, user_id) = self.account.as_ref()?;
        // Taken before the read: a change made during it leaves the result
        // behind, and not the other way round.
        let generation = PermissionMatrix::global().generation();
        let held = self.resolved.read().as_ref().and_then(|resolved| {
            let context = resolved.context.as_ref()?;
            Some(context.org_id.clone())
        });
        let found = match resolve_org_context(db, user_id, held.as_deref()) {
            Err(OrgContextError::NotMemberOfOrg { .. }) => resolve_org_context(db, user_id, None),
            found => found,
        };
        let context = match found {
            Ok(context) => Some(Arc::new(context)),
            // A user nobody has added to an organization yet.
            Err(OrgContextError::NoMembership(_)) => {
                tracing::warn!("session of user '{user_id}' has no org membership");
                None
            }
            Err(e) => {
                tracing::error!("org context of user '{user_id}' could not be resolved: {e}");
                return None;
            }
        };
        *self.resolved.write() = Some(Resolved {
            generation,
            context: context.clone(),
        });
        context
    }

    pub fn is_in(&self, org_id: &str) -> bool {
        self.current()
            .is_some_and(|context| context.org_id == org_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::org::repo as org_repo;
    use tempfile::TempDir;

    fn open_pool() -> (TempDir, DbPool) {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("rbac_mw_test.db");
        let pool = crate::db::init(&path).expect("init DB");
        (dir, pool)
    }

    fn role_id(pool: &DbPool, name: &str) -> String {
        org_repo::list_roles(pool)
            .unwrap()
            .into_iter()
            .find(|r| r.name == name)
            .unwrap()
            .role_id
    }

    #[test]
    fn resolve_org_context_with_requested_org_non_member() {
        let (_d, pool) = open_pool();
        let org_a = org_repo::create_organization(&pool, "A", "a", None, None, None, None).unwrap();
        let org_b = org_repo::create_organization(&pool, "B", "b", None, None, None, None).unwrap();
        let admin = role_id(&pool, "org_admin");
        org_repo::add_membership(&pool, &org_a.org_id, "u-1", &admin, "boot").unwrap();

        let err = resolve_org_context(&pool, "u-1", Some(&org_b.org_id)).unwrap_err();
        match err {
            OrgContextError::NotMemberOfOrg { user_id, org_id } => {
                assert_eq!(user_id, "u-1");
                assert_eq!(org_id, org_b.org_id);
            }
            other => panic!("expected NotMemberOfOrg, got {:?}", other),
        }
    }
}
