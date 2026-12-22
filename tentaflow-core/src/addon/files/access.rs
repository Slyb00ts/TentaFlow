// =============================================================================
// File: addon/files/access.rs - browser read grants of addon files
// Purpose: the browser never names a file. An addon that decided a user may
//          see a file mints a grant during that user's live action or panel
//          open (`file_grant_v1`); the grant is bound to the connection, the
//          user, the instance and the exact file and digest, lives 10 minutes
//          and only in this process. A revoked scope drops its grants at once.
// Example: let grant = access::mint(&binding)?;
// =============================================================================

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::FileError;

/// How long a grant reads.
pub const GRANT_TTL: Duration = Duration::from_secs(10 * 60);
/// Live grants one connection may hold.
pub(crate) const MAX_GRANTS_PER_CONNECTION: usize = 512;

/// What one grant reads, for whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantBinding {
    pub connection_id: u64,
    pub user_id: String,
    pub org_id: String,
    pub addon_id: String,
    pub store: String,
    pub file_id: String,
    pub scope_id: String,
    pub sha256: String,
    /// The collab handle the grant was minted through: it reads only while
    /// that handle is open ([`revoke_handle`]).
    pub collab_handle: Option<u64>,
}

struct Grant {
    binding: GrantBinding,
    expires: Instant,
}

fn grants() -> &'static Mutex<HashMap<String, Grant>> {
    static GRANTS: OnceLock<Mutex<HashMap<String, Grant>>> = OnceLock::new();
    GRANTS.get_or_init(Default::default)
}

/// A missing answer cannot authorize a row. Check archive scopes in bounded
/// batches without holding the grant registry over a call into the addon.
pub(crate) fn user_may_read(
    addon_id: &str,
    org_id: &str,
    store: &str,
    user_id: &str,
    scopes: &[&str],
) -> bool {
    use tentaflow_sdk_spec::{FileAccess, FileAccessInput, FileAccessQuery};
    let Some(exports) = crate::collab::hooks::exports() else {
        return false;
    };
    scopes.chunks(256).all(|batch| {
        let input = FileAccessInput {
            store: store.into(),
            queries: batch
                .iter()
                .map(|&scope| FileAccessQuery {
                    scope_id: scope.into(),
                    user_id: user_id.into(),
                })
                .collect(),
        };
        match exports.file_access(addon_id, org_id, &input) {
            Ok(output) => {
                let read = output
                    .answers
                    .into_iter()
                    .filter(|a| a.user_id == user_id && a.access == Some(FileAccess::Read))
                    .map(|a| a.scope_id)
                    .collect::<std::collections::HashSet<_>>();
                batch.iter().all(|&scope| read.contains(scope))
            }
            Err(e) => {
                tracing::warn!(addon_id, error = %e, "on_file_access failed");
                false
            }
        }
    })
}

/// Mints a grant; returns it with its expiry in Unix milliseconds.
pub fn mint(binding: GrantBinding) -> Result<(String, i64), FileError> {
    let mut map = grants().lock();
    let now = Instant::now();
    map.retain(|_, g| g.expires > now);
    let held = map
        .values()
        .filter(|g| g.binding.connection_id == binding.connection_id)
        .count();
    if held >= MAX_GRANTS_PER_CONNECTION {
        return Err(FileError::RateLimited);
    }
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| FileError::Io)?;
    let grant = format!("fg-{}", hex::encode(raw));
    map.insert(
        grant.clone(),
        Grant {
            binding,
            expires: now + GRANT_TTL,
        },
    );
    let expires_ms = super::store::now_ms() + GRANT_TTL.as_millis() as i64;
    Ok((grant, expires_ms))
}

/// The file a grant reads, when it was minted for this connection and user
/// and has not expired or been revoked.
pub fn resolve(grant: &str, connection_id: u64, user_id: &str) -> Option<GrantBinding> {
    let map = grants().lock();
    let found = map.get(grant)?;
    (found.expires > Instant::now()
        && found.binding.connection_id == connection_id
        && found.binding.user_id == user_id)
        .then(|| found.binding.clone())
}

/// Drops the grants of a scope of a store (every user, or one).
pub fn revoke_scope(
    org_id: &str,
    addon_id: &str,
    store: &str,
    scope_id: &str,
    user_id: Option<&str>,
) {
    super::archive::revoke(org_id, addon_id, store, user_id, Some(scope_id), None);
    grants().lock().retain(|_, g| {
        let b = &g.binding;
        !(b.org_id == org_id
            && b.addon_id == addon_id
            && b.store == store
            && b.scope_id == scope_id
            && user_id.is_none_or(|user| b.user_id == user))
    });
}

/// Drops one grant.
pub fn revoke(grant: &str) {
    grants().lock().remove(grant);
}

/// Drops the grants minted through a collab handle that closed.
pub fn revoke_handle(handle: u64) {
    grants()
        .lock()
        .retain(|_, g| g.binding.collab_handle != Some(handle));
}

/// Drops the grants of one file (it was deleted).
pub fn revoke_file(org_id: &str, addon_id: &str, store: &str, file_id: &str) {
    super::archive::revoke(org_id, addon_id, store, None, None, Some(file_id));
    grants().lock().retain(|_, g| {
        let b = &g.binding;
        !(b.org_id == org_id && b.addon_id == addon_id && b.store == store && b.file_id == file_id)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grant reads only on the connection and for the user it was minted
    /// for, and a revoked scope reads nothing at once.
    #[test]
    fn grant_is_bound_to_connection_user_and_scope() {
        let binding = GrantBinding {
            connection_id: 7,
            user_id: "u-1".into(),
            org_id: "org-default".into(),
            addon_id: "notes-grant-test".into(),
            store: "attachments".into(),
            file_id: "f1".into(),
            scope_id: "n1".into(),
            sha256: "a".repeat(64),
            collab_handle: None,
        };
        let (grant, _) = mint(binding.clone()).expect("mint");
        assert_eq!(resolve(&grant, 7, "u-1"), Some(binding));
        assert_eq!(resolve(&grant, 8, "u-1"), None);
        assert_eq!(resolve(&grant, 7, "u-2"), None);
        assert_eq!(
            resolve("fg-00000000000000000000000000000000", 7, "u-1"),
            None
        );
        revoke_scope(
            "org-default",
            "notes-grant-test",
            "attachments",
            "n1",
            Some("u-1"),
        );
        assert_eq!(resolve(&grant, 7, "u-1"), None);
    }
}
