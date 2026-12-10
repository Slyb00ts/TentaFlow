// =============================================================================
// File: services/models/mod.rs
// Alias domain logic invoked from binary RPC handlers in `dispatch::handlers`.
// The unified mesh-model view used to live here too - that role is now served
// by `services::catalog::CatalogProvider`, which `/v1/models`, `catalog.list`,
// and the GUI all share.
// =============================================================================

use std::sync::Arc;

use crate::db::models::DbModelAlias;
use crate::db::{self, DbPool};
use anyhow::Result;

/// All aliases stored in the local DB.
pub fn list_aliases(pool: &DbPool) -> Result<Vec<DbModelAlias>> {
    db::repository::list_model_aliases(pool)
}

/// Creates an alias. Rejects when `alias` is empty after trimming or when the
/// alias name would collide with a published flow or another existing alias.
/// A blank `target_model` is allowed and creates the alias *unbound*
/// (`is_active = 0`): it exists in the catalog but the router skips it until an
/// admin binds a model. When `target_model` is non-blank the chain guard rejects
/// a target/fallback that is itself an active alias (no alias-of-alias chains).
///
/// Chain check + insert run under a single SQLite transaction inside
/// `create_model_alias_with_chain_check`, so two concurrent admin writes
/// cannot pass the validation independently and then jointly create a chain.
pub fn create_alias(
    pool: &DbPool,
    alias: &str,
    target_model: &str,
    strategy: Option<&str>,
    fallback_targets: Option<&str>,
) -> Result<i64> {
    if alias.trim().is_empty() {
        anyhow::bail!("alias must be non-empty");
    }
    crate::services::catalog::guards::check_alias_collision(pool, alias, None)?;
    db::repository::create_model_alias_with_chain_check(
        pool,
        alias,
        target_model,
        fallback_targets,
        strategy,
    )
}

/// Updates an existing alias by id. Returns `Ok(false)` when the row does not
/// exist so the caller can map it to a 404-style response. Re-validates the
/// chosen name against the catalog (published flows, other aliases) so that
/// renaming an alias cannot smuggle in a collision.
///
/// Clearing `target_model` (blank after trimming) unbinds the alias: the row is
/// forced to `is_active = 0` regardless of the requested flag, so an operator
/// who empties the target parks the alias instead of leaving a dangling active
/// binding. The alias name itself must stay non-empty.
pub fn update_alias(
    pool: &DbPool,
    id: i64,
    alias: &str,
    target_model: &str,
    is_active: bool,
    strategy: Option<&str>,
    fallback_targets: Option<&str>,
) -> Result<bool> {
    if db::repository::get_model_alias(pool, id)?.is_none() {
        return Ok(false);
    }
    if alias.trim().is_empty() {
        anyhow::bail!("alias must be non-empty");
    }
    // Unbound alias cannot route, so it is always parked.
    let effective_active = is_active && !target_model.trim().is_empty();
    crate::services::catalog::guards::check_alias_collision(pool, alias, Some(id))?;
    db::repository::update_model_alias_with_chain_check(
        pool,
        id,
        alias,
        target_model,
        effective_active,
        fallback_targets,
        strategy,
    )?;
    Ok(true)
}

/// Deletes an alias by id. Returns `Ok(false)` when the row does not exist.
pub fn delete_alias(pool: &DbPool, id: i64) -> Result<bool> {
    if db::repository::get_model_alias(pool, id)?.is_none() {
        return Ok(false);
    }
    db::repository::delete_model_alias(pool, id)?;
    Ok(true)
}

/// Reloads the router's alias cache and rebuilds the public catalog after a
/// local alias mutation. Other nodes receive the change through the Sync
/// Ledger, whose apply path performs the same refresh.
pub fn refresh_router_aliases(router: &Arc<crate::routing::router::Router>) {
    router.reload_alias_cache();
    router.rebuild_catalog();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fresh_db() -> DbPool {
        crate::db::init(Path::new(":memory:")).expect("test DB init")
    }

    /// R4.C: Plan v7 D.17 only models a single resolution layer; an
    /// alias whose `target_model` is itself an existing alias must be
    /// rejected at write time so the catalog never has to expand a
    /// chain at dispatch.
    #[test]
    fn create_alias_rejects_alias_of_alias() {
        let db = fresh_db();
        // Stage 1 - primary alias: smart-chat → llama-cpp model.
        create_alias(&db, "smart-chat", "qwen-base", None, None)
            .expect("primary alias should be created");

        // Stage 2 - try to chain: meta → smart-chat. Must fail.
        let err = create_alias(&db, "meta", "smart-chat", None, None)
            .expect_err("alias-of-alias must be rejected");
        let msg = format!("{err}");
        assert!(
            msg.contains("alias"),
            "error must mention the chain rule, got: {msg}"
        );
    }
}
