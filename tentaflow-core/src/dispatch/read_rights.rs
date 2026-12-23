// =============================================================================
// File: dispatch/read_rights.rs - what a person reads about the node and the rest
//
// The settings of the node, its nodes, services and pairings, the accounts and
// their rights and the audit log are for an administrator, and for whoever has
// the right to read them without changing anything (`auth::ready_roles::right`,
// the auditor). Of flows, agents, prompts, aliases and models a person sees
// those they may use.
// =============================================================================

use rusqlite::Connection;
use tentaflow_protocol::{ProtocolError, ProtocolErrorCode};

use super::handlers::session_is_admin;
use super::model_rights::person;
use super::HandlerContext;
use crate::auth::ready_roles::right;

/// Whether the caller may read what the right opens.
pub(crate) fn may_read(ctx: &HandlerContext, right: &str) -> bool {
    session_is_admin(ctx) || ctx.org_context.as_ref().is_some_and(|org| org.has(right))
}

/// Refuses who may not read what the right opens.
pub(crate) fn require(ctx: &HandlerContext, right: &str) -> Result<(), ProtocolError> {
    if may_read(ctx, right) {
        return Ok(());
    }
    Err(ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        format!("only an administrator or a role with the right '{right}' may read this"),
    ))
}

/// Of `rows`, those the caller may see: all of them for an administrator and an
/// auditor, for anybody else those `may` allows (the connection, the person,
/// the row). An error of the database is an error, not a shorter list.
pub(crate) fn visible<T>(
    ctx: &HandlerContext,
    rows: Vec<T>,
    may: impl Fn(&Connection, &str, &T) -> anyhow::Result<bool>,
) -> Result<Vec<T>, ProtocolError> {
    if may_read(ctx, right::SYSTEM_READ) {
        return Ok(rows);
    }
    let Some(person) = person(ctx) else {
        return Ok(Vec::new());
    };
    let failed = |e: anyhow::Error| ProtocolError::internal(format!("rights: {e}"));
    let conn = ctx.state.db.read().map_err(|e| failed(e.into()))?;
    let mut seen = Vec::with_capacity(rows.len());
    for row in rows {
        if may(&conn, &person, &row).map_err(failed)? {
            seen.push(row);
        }
    }
    Ok(seen)
}
