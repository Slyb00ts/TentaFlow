// ============ File: access.rs - Show and change what one member may do with the catalogue, registers and AI evidence. ============

use super::{Actor, Error, Result, REGISTER_PERMISSIONS};
use crate::services::org::repo::{member_permissions, set_compliance_permissions_tx};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use tentaflow_protocol::compliance::{DataResult, MemberRights};

/// The right of an organization to decide about its members, held by its
/// administrators. The register rights themselves never let anybody pass them on.
const MANAGE: &str = "user.assign_role";

struct Member {
    organization: String,
    role: String,
    from_role: BTreeSet<String>,
    own: Option<BTreeSet<String>>,
}

impl Member {
    fn in_force(&self) -> &BTreeSet<String> {
        self.own.as_ref().unwrap_or(&self.from_role)
    }

    fn rights(&self) -> MemberRights {
        MemberRights {
            role: self.role.clone(),
            from_role: self.from_role.iter().cloned().collect(),
            own: self.own.as_ref().map(|own| own.iter().cloned().collect()),
        }
    }
}

fn register_rights(role: &str, own: Option<&str>) -> Result<BTreeSet<String>> {
    Ok(member_permissions(role, own)
        .map_err(anyhow::Error::from)?
        .into_iter()
        .filter(|p| REGISTER_PERMISSIONS.contains(&p.as_str()))
        .collect())
}

/// `Missing` for an account of another organization as for one that does not exist.
fn member(conn: &Connection, actor: &Actor, user: &str) -> Result<Member> {
    let (organization, role, rights, own): (String, String, String, Option<String>) = conn
        .query_row(
            "SELECT o.name,r.name,r.permissions_json,m.compliance_permissions_json
             FROM org_memberships m JOIN roles r ON r.role_id=m.role_id
             JOIN organizations o ON o.org_id=m.org_id
             JOIN user_accounts u ON u.id=m.user_id
             WHERE m.org_id=?1 AND m.user_id=?2",
            params![actor.org, user],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or(Error::Missing)?;
    Ok(Member {
        organization,
        role,
        from_role: register_rights(&rights, None)?,
        own: own
            .map(|own| register_rights(&rights, Some(&own)))
            .transpose()?,
    })
}

/// A right that works only together with another one: every operation needs the
/// reading of its section, and a correction is a kind of completing.
fn needs(permission: &str) -> Vec<String> {
    let Some((section, operation)) = permission.rsplit_once('.') else {
        return vec![];
    };
    match operation {
        "read" => vec![],
        "correct" => vec![format!("{section}.read"), format!("{section}.write")],
        _ => vec![format!("{section}.read")],
    }
}

fn selection(permissions: &[String]) -> Result<BTreeSet<String>> {
    let chosen: BTreeSet<String> = permissions.iter().cloned().collect();
    if chosen.iter().any(|p| {
        !REGISTER_PERMISSIONS.contains(&p.as_str())
            || needs(p).iter().any(|needed| !chosen.contains(needed))
    }) {
        return Err(Error::Invalid("permissions"));
    }
    Ok(chosen)
}

pub(super) fn get(conn: &Connection, actor: &Actor, user: &str) -> Result<DataResult> {
    actor.require(MANAGE)?;
    let member = member(conn, actor, user)?;
    let grantable = REGISTER_PERMISSIONS
        .iter()
        .filter(|p| actor.has(p) || member.from_role.contains(**p))
        .map(|p| p.to_string())
        .collect();
    Ok(DataResult::MemberAccess {
        user_id: user.to_owned(),
        rights: member.rights(),
        organization: member.organization,
        grantable,
        editable: user != actor.id,
    })
}

pub(super) fn set(
    tx: &Transaction,
    actor: &Actor,
    user: &str,
    previous: &MemberRights,
    permissions: Option<&[String]>,
) -> Result<DataResult> {
    actor.require(MANAGE)?;
    if user == actor.id {
        return Err(Error::Denied);
    }
    let current = member(tx, actor, user)?;
    let own = permissions.map(selection).transpose()?;
    if *previous != current.rights() {
        return Err(Error::Conflict);
    }
    let before = current.in_force();
    let after = own.as_ref().unwrap_or(&current.from_role);
    // Nobody hands on a right taken away from them, but what the role gives may
    // always come back: two administrators who limited each other would
    // otherwise leave the organization with nobody able to restore it.
    if after
        .difference(before)
        .any(|p| !actor.has(p) && !current.from_role.contains(p))
    {
        return Err(Error::Denied);
    }
    // An own set equal to the role's stays the member's own until somebody gives
    // it back: a later role would otherwise return what was taken away here.
    if own != current.own {
        let stored = own
            .as_ref()
            .map(|own| own.iter().cloned().collect::<Vec<_>>());
        let saved = set_compliance_permissions_tx(tx, actor.org, user, stored.as_deref(), actor.id)
            .map_err(anyhow::Error::from)?;
        if !saved {
            return Err(Error::Missing);
        }
        let list = |rights: Vec<&String>| {
            let names: Vec<&str> = rights.into_iter().map(String::as_str).collect();
            names.join(",")
        };
        let source = |own: &Option<BTreeSet<String>>| if own.is_some() { "own" } else { "role" };
        crate::db::repository::log_audit_tx(
            tx,
            Some(actor.id),
            None,
            "compliance.access.changed",
            Some(user),
            Some(&format!(
                "org={} from={} to={} added={} removed={}",
                actor.org,
                source(&current.own),
                source(&own),
                list(after.difference(before).collect()),
                list(before.difference(after).collect()),
            )),
            None,
            Some(actor.node),
        )?;
    }
    get(tx, actor, user)
}

#[cfg(test)]
mod tests;
