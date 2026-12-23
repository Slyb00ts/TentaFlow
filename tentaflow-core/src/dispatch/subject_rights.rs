// =============================================================================
// File: dispatch/subject_rights.rs - what a person or a group may do, and why
//
// Whether a person may use a thing is asked of the gate that lets them in or
// refuses (`auth::acl`, the permission checker of the modules, the authorizer
// of the bus). This file only looks up the entry behind the answer. Of a group
// it tells what its own entries say: its members may have others besides.
// =============================================================================

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use tentaflow_protocol::{ProtocolError, RightHolder, SubjectRight, SubjectRights, SubjectThing};

use super::HandlerContext;
use crate::addon::permissions::PermissionChecker;
use crate::auth::acl;
use crate::auth::actor::ActorKind;
use crate::bus::instance::BusInstanceId;
use crate::bus::{BusAction, BusAuthorizer, BusCallContext};
use crate::db::repository::{
    self,
    resource_permissions::{rule, EVERY},
};
use crate::db::DbPool;
use crate::services::bus_authorizer::{topic_acl_resource_id, InstanceBusAuthorizer};

/// Every action: the rights that have only one.
const WHOLE: &str = "*";

#[derive(Clone, Copy)]
enum Subject<'a> {
    Person(&'a str),
    Group(&'a str),
}

impl<'a> Subject<'a> {
    fn row(self) -> (&'static str, &'a str) {
        match self {
            Self::Person(id) => ("user", id),
            Self::Group(id) => ("group", id),
        }
    }
}

/// The entry that decides.
struct Said {
    allowed: bool,
    /// `own` or `group`.
    from: &'static str,
    groups: Vec<RightHolder>,
    /// It is the one for every thing of the kind.
    every: bool,
}

/// The subject's own entry about one thing. A ban goes before a permission.
fn own_entry(
    conn: &Connection,
    kind: &str,
    id: &str,
    action: &str,
    subject: Subject<'_>,
) -> Result<Option<String>> {
    let (subject_type, subject_id) = subject.row();
    Ok(conn
        .prepare_cached(
            "SELECT access_level FROM resource_permissions \
             WHERE resource_type = ?1 AND resource_id = ?2 AND subject_type = ?3 \
               AND subject_id = ?4 AND (action = ?5 OR action = '*') \
             ORDER BY access_level = 'deny' DESC LIMIT 1",
        )?
        .query_row(params![kind, id, subject_type, subject_id, action], |row| {
            row.get(0)
        })
        .optional()?)
}

/// The groups of a person whose entries say `level` about one thing.
fn groups_saying(
    conn: &Connection,
    kind: &str,
    id: &str,
    action: &str,
    person: &str,
    level: &str,
) -> Result<Vec<RightHolder>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT g.id, g.name FROM resource_permissions rp \
         JOIN user_groups g ON g.id = rp.subject_id \
         JOIN group_members gm ON gm.group_id = g.id \
         WHERE rp.resource_type = ?1 AND rp.resource_id = ?2 AND rp.subject_type = 'group' \
           AND (rp.action = ?3 OR rp.action = '*') AND gm.user_id = ?4 AND rp.access_level = ?5 \
         ORDER BY g.name",
    )?;
    let rows = stmt.query_map(params![kind, id, action, person, level], |row| {
        Ok(RightHolder {
            id: row.get(0)?,
            name: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn said_of(
    conn: &Connection,
    kind: &str,
    id: &str,
    action: &str,
    subject: Subject<'_>,
) -> Result<Option<Said>> {
    let own = own_entry(conn, kind, id, action, subject)?;
    let decided = match subject {
        Subject::Person(person) => rule(conn, kind, id, action, ActorKind::User, person)?,
        Subject::Group(_) => own.as_deref().map(|level| level == "allow"),
    };
    let Some(allowed) = decided else {
        return Ok(None);
    };
    let (from, groups) = match subject {
        Subject::Person(person) if own.is_none() => {
            let level = if allowed { "allow" } else { "deny" };
            let groups = groups_saying(conn, kind, id, action, person, level)?;
            ("group", groups)
        }
        _ => ("own", Vec::new()),
    };
    Ok(Some(Said {
        allowed,
        from,
        groups,
        every: id == EVERY,
    }))
}

/// What the entries say about a thing that goes by any of `ids`: first those of
/// the thing, a ban before a permission, then those for every thing of its kind.
fn said(
    conn: &Connection,
    kind: &str,
    ids: &[&str],
    action: &str,
    subject: Subject<'_>,
) -> Result<Option<Said>> {
    let mut of_the_thing = Vec::new();
    for id in ids {
        of_the_thing.extend(said_of(conn, kind, id, action, subject)?);
    }
    of_the_thing.sort_by_key(|said| said.allowed);
    match of_the_thing.into_iter().next() {
        None if !ids.contains(&EVERY) => said_of(conn, kind, EVERY, action, subject),
        said => Ok(said),
    }
}

fn right(name: &str, allowed: bool, said: Option<Said>, own: Option<String>) -> SubjectRight {
    let (from, groups, every) = match said {
        Some(said) => (said.from, said.groups, said.every),
        None => ("none", Vec::new(), false),
    };
    SubjectRight {
        right: name.to_string(),
        name: String::new(),
        allowed,
        from: from.to_string(),
        groups,
        every,
        own: own.unwrap_or_default(),
        needs: None,
    }
}

fn thing(kind: &str, id: &str, name: &str, rights: Vec<SubjectRight>) -> SubjectThing {
    SubjectThing {
        kind: kind.to_string(),
        id: id.to_string(),
        name: name.to_string(),
        instance: String::new(),
        place: String::new(),
        rights,
    }
}

/// The entry for every thing of a kind, also those that come later.
fn every(conn: &Connection, kind: &str, subject: Subject<'_>) -> Result<SubjectThing> {
    let actions: &[&str] = if kind == "topic" {
        &["read", "write", "admin"]
    } else {
        &[WHOLE]
    };
    let mut rights = Vec::new();
    for action in actions {
        let said = said(conn, kind, &[EVERY], action, subject)?;
        let allowed = said.as_ref().is_some_and(|said| said.allowed);
        let own = own_entry(conn, kind, EVERY, action, subject)?;
        rights.push(right(action, allowed, said, own));
    }
    Ok(thing(kind, EVERY, "", rights))
}

/// A thing with one right, whose gate answers `gate` about a person.
fn whole(
    conn: &Connection,
    kind: &str,
    ids: &[&str],
    name: &str,
    subject: Subject<'_>,
    gate: impl Fn(&str) -> Result<bool>,
) -> Result<SubjectThing> {
    let said = said(conn, kind, ids, WHOLE, subject)?;
    let allowed = match subject {
        Subject::Person(person) => gate(person)?,
        Subject::Group(_) => said.as_ref().is_some_and(|said| said.allowed),
    };
    let own = own_entry(conn, kind, ids[0], WHOLE, subject)?;
    let right = right(WHOLE, allowed, said, own);
    Ok(thing(kind, ids[0], name, vec![right]))
}

/// Models that run somewhere now, and those an entry names although they do not.
fn models(
    conn: &Connection,
    subject: Subject<'_>,
    running: BTreeSet<String>,
) -> Result<Vec<SubjectThing>> {
    let (subject_type, subject_id) = subject.row();
    let named: BTreeSet<String> = conn
        .prepare_cached(
            "SELECT resource_id FROM resource_permissions \
             WHERE resource_type = 'model' AND resource_id <> '*' \
               AND ((subject_type = ?1 AND subject_id = ?2) \
                    OR (?1 = 'user' AND subject_type = 'group' AND subject_id IN \
                        (SELECT group_id FROM group_members WHERE user_id = ?2))) \
               AND resource_id NOT IN (SELECT alias FROM model_aliases) \
               AND resource_id NOT IN (SELECT published_model_name FROM flows \
                                       WHERE published_model_name IS NOT NULL)",
        )?
        .query_map(params![subject_type, subject_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = vec![every(conn, "model", subject)?];
    for name in &(&running | &named) {
        let gate = |person: &str| acl::may_use_model(conn, person, name);
        out.push(whole(conn, "model", &[name], name, subject, gate)?);
    }
    Ok(out)
}

/// An alias needs its own entry and those of the models it leads to.
fn aliases(conn: &Connection, subject: Subject<'_>) -> Result<Vec<SubjectThing>> {
    let names: Vec<String> = conn
        .prepare_cached("SELECT alias FROM model_aliases WHERE is_active = 1 ORDER BY alias")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = vec![every(conn, "alias", subject)?];
    for name in &names {
        let gate = |person: &str| acl::may_use_model(conn, person, name);
        let mut alias = whole(conn, "alias", &[name], name, subject, gate)?;
        let right = &mut alias.rights[0];
        if let Some(ban) = said_of(conn, "model", name, WHOLE, subject)?.filter(|s| !s.allowed) {
            (right.from, right.groups, right.every) = (ban.from.into(), ban.groups, false);
        } else if let Subject::Person(person) = subject {
            let by_its_entry = said(conn, "alias", &[name], WHOLE, subject)?;
            if !right.allowed && by_its_entry.is_some_and(|said| said.allowed) {
                right.from = "target".into();
                right.needs = acl::closed_target(conn, person, name)?;
            }
        }
        out.push(alias);
    }
    Ok(out)
}

fn flows(conn: &Connection, subject: Subject<'_>) -> Result<Vec<SubjectThing>> {
    let rows: Vec<(String, String, Option<String>)> = conn
        .prepare_cached("SELECT id, name, published_model_name FROM flows ORDER BY name, id")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = vec![every(conn, "flow", subject)?];
    for (id, name, published) in &rows {
        let ids: Vec<&str> = std::iter::once(id.as_str())
            .chain(published.as_deref())
            .collect();
        let gate = |person: &str| acl::may_use_flow(conn, person, id, None);
        out.push(whole(conn, "flow", &ids, name, subject, gate)?);
    }
    Ok(out)
}

/// The topics people make, of the organizations the person is in, or of the
/// organization of the one who asks about a group.
fn topics(
    db: &DbPool,
    checker: &Arc<PermissionChecker>,
    subject: Subject<'_>,
    asking_org: &str,
) -> Result<Vec<SubjectThing>> {
    let (rows, mut out) = {
        let conn = db.read()?;
        let mut stmt = conn.prepare_cached(
            "SELECT t.instance_id, t.org_id, t.name, a.name FROM bus_topics t \
             JOIN addons a ON a.addon_id = t.instance_id AND a.is_enabled = 1 \
             WHERE substr(t.name, 1, 2) <> '__' \
               AND CASE ?1 WHEN 'user' \
                   THEN t.org_id IN (SELECT org_id FROM org_memberships WHERE user_id = ?2) \
                   ELSE t.org_id = ?3 END \
             ORDER BY t.name, a.name",
        )?;
        let (subject_type, subject_id) = subject.row();
        let rows: Vec<(String, String, String, String)> = stmt
            .query_map(params![subject_type, subject_id, asking_org], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        (rows, vec![every(&conn, "topic", subject)?])
    };
    for (instance, org_id, topic, instance_name) in rows {
        let id = topic_acl_resource_id(&instance, &org_id, &topic);
        let mut rights = Vec::new();
        for (action, name, permission) in [
            (BusAction::Consume, "read", "bus.read"),
            (BusAction::Produce, "write", "bus.write"),
            (BusAction::Admin, "admin", "bus.admin"),
        ] {
            let mut right = {
                let conn = db.read()?;
                let said = said(&conn, "topic", &[&id], name, subject)?;
                let allowed = said.as_ref().is_some_and(|said| said.allowed);
                let own = own_entry(&conn, "topic", &id, name, subject)?;
                right(name, allowed, said, own)
            };
            if let Subject::Person(person) = subject {
                let instance_id = BusInstanceId::parse(&instance)?;
                let call = BusCallContext {
                    instance_id: instance_id.clone(),
                    org_id: org_id.clone(),
                    actor: Some(person.to_string()),
                    actor_kind: ActorKind::User,
                    correlation_id: None,
                    origin: "rights".to_string(),
                };
                let gate = InstanceBusAuthorizer::new(db.clone(), instance_id, checker.clone());
                right.allowed = gate.authorize(&call, action, &topic).is_ok();
                let holds = |permission| checker.check(&instance, person, permission, None);
                // The module lets nobody near a topic without its own right,
                // and whoever manages it needs no entry.
                let module = if !holds(permission).is_granted() {
                    Some(permission)
                } else {
                    (right.from == "none" && right.allowed).then_some("bus.admin")
                };
                if let Some(permission) = module {
                    right.from = "module".into();
                    (right.groups, right.every) = (Vec::new(), false);
                    right.needs = Some(permission.to_string());
                }
            }
            rights.push(right);
        }
        let mut topic = thing("topic", &id, &topic, rights);
        (topic.instance, topic.place) = (instance, instance_name);
        out.push(topic);
    }
    Ok(out)
}

/// The rights of every module that is on, in the order of its manifest.
fn modules(
    db: &DbPool,
    checker: &PermissionChecker,
    subject: Subject<'_>,
) -> Result<Vec<SubjectThing>> {
    let groups = match subject {
        Subject::Person(person) => repository::get_user_groups(db, person)?,
        Subject::Group(_) => Vec::new(),
    };
    let mut out = Vec::new();
    for addon in repository::list_addons(db)? {
        let catalog = repository::list_permission_catalog(db, &addon.addon_id)?;
        if !addon.is_enabled || catalog.is_empty() {
            continue;
        }
        let (rows, defaults) = repository::list_permission_matrix(db, &addon.addon_id)?;
        let rights = catalog.into_iter().map(|permission| {
            let id = permission.permission_id;
            let of = |subject_type: &str, subject_id: &str| {
                rows.iter()
                    .find(|r| {
                        r.permission_id == id
                            && r.subject_type == subject_type
                            && r.subject_id == subject_id
                    })
                    .map(|r| r.grant_mode.as_str())
                    .filter(|mode| *mode != "inherit")
            };
            let (subject_type, subject_id) = subject.row();
            let own = of(subject_type, subject_id);
            let saying = |mode: &str| -> Vec<RightHolder> {
                let said = groups.iter().filter(|g| of("group", &g.id) == Some(mode));
                said.map(|g| RightHolder {
                    id: g.id.clone(),
                    name: g.name.clone(),
                })
                .collect()
            };
            let default = defaults.iter().find(|d| d.permission_id == id);
            let (by_entries, from, groups) = match own {
                Some(mode) => (mode == "allow", "own", Vec::new()),
                None => match (saying("deny"), saying("allow"), default) {
                    (deny, ..) if !deny.is_empty() => (false, "group", deny),
                    (_, allow, _) if !allow.is_empty() => (true, "group", allow),
                    (.., Some(default)) => (default.grant_mode == "allow", "default", Vec::new()),
                    _ => (false, "none", Vec::new()),
                },
            };
            let allowed = match subject {
                Subject::Person(person) => checker
                    .check(&addon.addon_id, person, &id, None)
                    .is_granted(),
                Subject::Group(_) => by_entries,
            };
            SubjectRight {
                name: permission.display_name,
                allowed,
                from: from.to_string(),
                groups,
                every: false,
                own: own.unwrap_or_default().to_string(),
                needs: None,
                right: id,
            }
        });
        out.push(thing(
            "module",
            &addon.addon_id,
            &addon.name,
            rights.collect(),
        ));
    }
    Ok(out)
}

pub(super) fn of(
    ctx: &HandlerContext,
    subject_type: &str,
    subject_id: &str,
) -> std::result::Result<SubjectRights, ProtocolError> {
    let failed = |e: anyhow::Error| ProtocolError::internal(format!("rights: {e:#}"));
    let db = &ctx.state.db;
    let subject = match subject_type {
        "user" => Subject::Person(subject_id),
        "group" => Subject::Group(subject_id),
        _ => {
            return Err(ProtocolError::bad_request(
                "subject_type must be 'user' or 'group'",
            ))
        }
    };
    if let Subject::Person(person) = subject {
        let administrator = db
            .read()
            .map_err(anyhow::Error::from)
            .and_then(|conn| acl::administers(&conn, person))
            .map_err(failed)?;
        // No entry gives an administrator anything or takes it, and an account
        // that is switched off has no rights whatever its entries say.
        if administrator != Some(false) {
            return Ok(SubjectRights {
                administrator: administrator == Some(true),
                active: administrator.is_some(),
                things: Vec::new(),
            });
        }
    }
    let checker = ctx
        .state
        .permission_checker
        .as_ref()
        .ok_or_else(|| ProtocolError::internal("permission checker unavailable"))?;
    let running = ctx.state.mesh_services_registry.unique_models();
    let running = running.into_iter().map(|m| m.model_name).collect();
    let org = ctx.org_context.as_ref().map(|o| o.org_id.as_str());
    let things = || -> Result<Vec<SubjectThing>> {
        let mut things = modules(db, checker, subject)?;
        {
            let conn = db.read()?;
            things.extend(models(&conn, subject, running)?);
            things.extend(aliases(&conn, subject)?);
            things.extend(flows(&conn, subject)?);
        }
        things.extend(topics(db, checker, subject, org.unwrap_or_default())?);
        Ok(things)
    };
    Ok(SubjectRights {
        administrator: false,
        active: true,
        things: things().map_err(failed)?,
    })
}
