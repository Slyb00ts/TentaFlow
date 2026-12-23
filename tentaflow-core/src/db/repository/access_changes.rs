// =============================================================================
// File: db/repository/access_changes.rs - changes of who may do what
//
// Accounts, groups and access rules as an administrator changes them. Each
// change and its audit entry are one transaction: a change nobody can look up
// later is not made. An entry says the old and the new value, names people and
// groups by what they were called then, and never carries a password; of an
// e-mail address it only says that it changed.
// =============================================================================

use anyhow::Result;
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};

use super::{ready_roles, with_writer_tx, NewUserAccount};
use crate::auth::ready_roles::{by_group as role_of_group, is_built_in, ReadyRole};
use crate::db::DbPool;

/// Who changes something, on which node and in which module.
#[derive(Debug, Clone, Copy, Default)]
pub struct By<'a> {
    pub user_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub module: Option<&'a str>,
}

impl By<'_> {
    pub(super) fn log(
        &self,
        tx: &Transaction<'_>,
        action: &str,
        about: &str,
        details: Value,
    ) -> Result<()> {
        super::log_audit_tx(
            tx,
            self.user_id,
            self.module,
            action,
            Some(about),
            Some(&details.to_string()),
            None,
            self.node_id,
        )
    }
}

/// There is no such account, group or rule to change.
#[derive(Debug)]
pub struct NotThere(pub &'static str);

impl std::fmt::Display for NotThere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} not found", self.0)
    }
}

impl std::error::Error for NotThere {}

/// A change that would leave the rights in a state nobody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAllowed {
    /// Nobody would be left who can give anybody a right.
    LastAdministrator,
    /// The product looks this group up by its number.
    BuiltInGroup,
    /// Joining the group of a ready role alone would leave the account with
    /// half of the role, and without the group the role would open nothing.
    RoleGroup,
}

impl NotAllowed {
    /// What the console words the refusal by.
    pub fn reason(self) -> &'static str {
        match self {
            Self::LastAdministrator => "last_administrator",
            Self::BuiltInGroup => "built_in_group",
            Self::RoleGroup => "role_group",
        }
    }
}

impl std::fmt::Display for NotAllowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::LastAdministrator => "this is the last administrator who can sign in",
            Self::BuiltInGroup => "a group the product brings cannot be renamed",
            Self::RoleGroup => {
                "the group of a ready role stays, and its people change only with their role"
            }
        })
    }
}

impl std::error::Error for NotAllowed {}

/// Refuses to delete the groups of the ready roles and to put people in and out
/// of them.
pub(super) fn refuse_role_groups<'a>(ids: impl IntoIterator<Item = &'a str>) -> Result<()> {
    match ids.into_iter().any(|id| role_of_group(id).is_some()) {
        true => Err(NotAllowed::RoleGroup.into()),
        false => Ok(()),
    }
}

/// Refuses to take away the last administrator, by whichever change.
fn refuse_last_administrator(tx: &Transaction<'_>, id: &str) -> Result<()> {
    let last: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_accounts \
                       WHERE id = ?1 AND is_active = 1 AND (is_admin = 1 OR role = 'admin')) \
            AND NOT EXISTS(SELECT 1 FROM user_accounts \
                       WHERE id <> ?1 AND is_active = 1 AND (is_admin = 1 OR role = 'admin'))",
        [id],
        |row| row.get(0),
    )?;
    if last {
        return Err(NotAllowed::LastAdministrator.into());
    }
    Ok(())
}

/// A right in a module that keeps its rights itself: a project shared, a grant
/// on a machine. `None` stands for no right.
#[derive(Debug, Clone, Copy)]
pub struct Right<'a> {
    /// Whose it is: `user`, `group`, `project` or `addon`, and its id.
    pub subject: (&'a str, &'a str),
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
}

/// Writes that a right of a module changed. Its own database is not this one,
/// so the entry follows the change; the caller fails when it cannot be written.
pub fn log_right(
    pool: &DbPool,
    by: By<'_>,
    action: &str,
    about: &str,
    right: &Right<'_>,
) -> Result<()> {
    with_writer_tx(pool, |tx| log_right_tx(tx, by, action, about, right))
}

pub fn log_right_tx(
    tx: &Transaction<'_>,
    by: By<'_>,
    action: &str,
    about: &str,
    right: &Right<'_>,
) -> Result<()> {
    if right.from == right.to {
        return Ok(());
    }
    let (kind, id) = right.subject;
    by.log(
        tx,
        action,
        about,
        json!({
            "subject": format!("{kind}:{id}"),
            "name": subject_name(tx, kind, id)?,
            "level": from_to(right.from, right.to),
        }),
    )
}

fn from_to(from: impl Into<Value>, to: impl Into<Value>) -> Value {
    json!({ "from": from.into(), "to": to.into() })
}

fn group_name(tx: &Transaction<'_>, id: &str) -> Result<String> {
    Ok(tx
        .query_row("SELECT name FROM user_groups WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?
        .unwrap_or_default())
}

pub(super) fn group_names(tx: &Transaction<'_>, ids: &[&str]) -> Result<Vec<String>> {
    ids.iter().map(|id| group_name(tx, id)).collect()
}

pub(super) fn username(tx: &Transaction<'_>, id: &str) -> Result<String> {
    Ok(tx
        .query_row(
            "SELECT username FROM user_accounts WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default())
}

/// The name of whom a rule is about, for the entry of its change.
fn subject_name(tx: &Transaction<'_>, subject_type: &str, id: &str) -> Result<String> {
    match subject_type {
        "user" => username(tx, id),
        "group" => group_name(tx, id),
        "api_key" => Ok(tx
            .query_row("SELECT name FROM api_keys WHERE uid = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .unwrap_or_default()),
        _ => Ok(String::new()),
    }
}

/// Creates an account with its rights. Without a ready role it belongs to the
/// organization and may do nothing until somebody gives it a right.
/// `must_change_password`: whoever creates it knows the password, so the person
/// sets another one first.
pub fn create_user(
    pool: &DbPool,
    by: By<'_>,
    account: &NewUserAccount<'_>,
    role: Option<&'static ReadyRole>,
    group_ids: &[String],
    must_change_password: bool,
) -> Result<String> {
    refuse_role_groups(group_ids.iter().map(String::as_str))?;
    with_writer_tx(pool, |tx| {
        let no_role = crate::auth::ready_roles::NO_ROLE;
        let id = super::create_user_account_with_rights_tx(tx, account, no_role, group_ids)?;
        if must_change_password {
            ask_for_own_password(tx, &id)?;
        }
        if let Some(role) = role {
            ready_roles::give_tx(tx, &by, &id, role)?;
        }
        let ids: Vec<&str> = group_ids.iter().map(String::as_str).collect();
        let groups = group_names(tx, &ids)?;
        by.log(
            tx,
            "iam.user.create",
            &format!("user:{id}"),
            json!({
                "username": account.username,
                "role": role.map(|role| role.key),
                "groups": groups,
            }),
        )?;
        Ok(id)
    })
}

/// What an administrator may change of an account.
pub struct UserChange<'a> {
    pub display_name: &'a str,
    pub email: &'a str,
    pub is_active: bool,
    /// `None` leaves the role as it is.
    pub role: Option<&'static ReadyRole>,
}

/// Changes an account; what stays as it was is neither written nor told.
pub fn update_user(pool: &DbPool, by: By<'_>, id: &str, change: &UserChange<'_>) -> Result<()> {
    let rights_changed = with_writer_tx(pool, |tx| {
        let (name, was_active, display_name, email) = tx
            .query_row(
                "SELECT username, is_active, display_name, COALESCE(email, '') \
                 FROM user_accounts WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?
            .ok_or(NotThere("user"))?;
        let about = format!("user:{id}");
        if !change.is_active || change.role.is_some_and(|role| role.account_role != "admin") {
            refuse_last_administrator(tx, id)?;
        }
        // The role first: an activation gives an account without a membership
        // the one of nobody's role.
        let role_changed = match change.role {
            Some(role) => ready_roles::give_tx(tx, &by, id, role)?,
            None => None,
        };
        let role_given = role_changed.is_some();
        if let Some(mut details) = role_changed {
            details["username"] = name.as_str().into();
            by.log(tx, "iam.user.role", &about, details)?;
        }
        let admission_changed = super::update_user_account_tx(
            tx,
            id,
            change.display_name,
            change.email,
            change.is_active,
        )?;
        if was_active != change.is_active {
            let action = if change.is_active {
                "iam.user.unblock"
            } else {
                "iam.user.block"
            };
            by.log(tx, action, &about, json!({ "username": name }))?;
        }
        let mut described = serde_json::Map::new();
        if display_name != change.display_name {
            described.insert(
                "display_name".into(),
                from_to(display_name, change.display_name),
            );
        }
        if email != change.email {
            described.insert("email".into(), "changed".into());
        }
        if !described.is_empty() {
            described.insert("username".into(), name.into());
            by.log(tx, "iam.user.update", &about, Value::Object(described))?;
        }
        Ok(admission_changed || role_given)
    })?;
    if rights_changed {
        super::user_admission_changed(id);
    }
    Ok(())
}

pub fn delete_user(pool: &DbPool, by: By<'_>, id: &str) -> Result<()> {
    let left = with_writer_tx(pool, |tx| {
        let name: String = tx
            .query_row(
                "SELECT username FROM user_accounts WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(NotThere("user"))?;
        let role = ready_roles::named_tx(tx, id)?;
        refuse_last_administrator(tx, id)?;
        let left = super::delete_user_account_tx(tx, id, by.user_id)?;
        by.log(
            tx,
            "iam.user.delete",
            &format!("user:{id}"),
            json!({ "username": name, "role": role }),
        )?;
        Ok(left)
    })?;
    super::user_left_organizations(&left, id);
    Ok(())
}

/// `must_change_password`: as in [`create_user`].
pub fn reset_password(
    pool: &DbPool,
    by: By<'_>,
    id: &str,
    password_hash: &str,
    must_change_password: bool,
) -> Result<()> {
    with_writer_tx(pool, |tx| {
        if !super::update_user_account_password_tx(tx, id, password_hash, None)? {
            return Err(NotThere("user").into());
        }
        if must_change_password {
            ask_for_own_password(tx, id)?;
        }
        by.log(
            tx,
            "iam.user.password_reset",
            &format!("user:{id}"),
            json!({ "username": username(tx, id)? }),
        )
    })?;
    crate::auth::sessions::changed();
    Ok(())
}

/// The next sign-in of the account only lets the person set a new password.
fn ask_for_own_password(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(
        "UPDATE user_accounts SET must_change_password = 1 WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

pub fn create_group(pool: &DbPool, by: By<'_>, name: &str, description: &str) -> Result<String> {
    with_writer_tx(pool, |tx| {
        let id = super::create_group_tx(tx, name, description)?;
        by.log(
            tx,
            "iam.group.create",
            &format!("group:{id}"),
            json!({ "name": name }),
        )?;
        Ok(id)
    })
}

pub fn update_group(
    pool: &DbPool,
    by: By<'_>,
    id: &str,
    name: &str,
    description: &str,
) -> Result<()> {
    // The console says the names of these in the language of the reader.
    if is_built_in(id) {
        return Err(NotAllowed::BuiltInGroup.into());
    }
    with_writer_tx(pool, |tx| {
        let (old_name, old_description): (String, String) = tx
            .query_row(
                "SELECT name, COALESCE(description, '') FROM user_groups WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(NotThere("group"))?;
        if old_name == name && old_description == description {
            return Ok(());
        }
        super::update_group_tx(tx, id, name, description)?;
        let mut details = serde_json::Map::new();
        details.insert("name".into(), name.into());
        if old_name != name {
            details.insert("renamed".into(), from_to(old_name, name));
        }
        if old_description != description {
            details.insert("description".into(), from_to(old_description, description));
        }
        by.log(
            tx,
            "iam.group.update",
            &format!("group:{id}"),
            Value::Object(details),
        )
    })
}

/// `false` when there is no such group. The entry names who was in it, because
/// they lose its rights with it.
pub fn delete_group(pool: &DbPool, by: By<'_>, id: &str) -> Result<bool> {
    refuse_role_groups([id])?;
    with_writer_tx(pool, |tx| {
        let name = group_name(tx, id)?;
        let members = {
            let mut stmt = tx.prepare_cached(
                "SELECT u.username FROM group_members m JOIN user_accounts u ON u.id = m.user_id \
                 WHERE m.group_id = ?1 ORDER BY u.username",
            )?;
            let names = stmt.query_map([id], |row| row.get(0))?;
            names.collect::<rusqlite::Result<Vec<String>>>()?
        };
        if !super::delete_group_tx(tx, id)? {
            return Ok(false);
        }
        by.log(
            tx,
            "iam.group.delete",
            &format!("group:{id}"),
            json!({ "name": name, "members": members }),
        )?;
        Ok(true)
    })
}

/// An access rule: who, to what, to do what (`None`: every action).
#[derive(Debug, Clone, Copy)]
pub struct Rule<'a> {
    pub resource_type: &'a str,
    pub resource_id: &'a str,
    pub subject_type: &'a str,
    pub subject_id: &'a str,
    pub action: Option<&'a str>,
}

/// The level a rule stands at, `None` when there is no such rule.
pub fn rule_level(conn: &rusqlite::Connection, rule: &Rule<'_>) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT access_level FROM resource_permissions \
             WHERE resource_type = ?1 AND resource_id = ?2 AND subject_type = ?3 \
               AND subject_id = ?4 AND (?5 IS NULL OR action = ?5) \
             ORDER BY action LIMIT 1",
            params![
                rule.resource_type,
                rule.resource_id,
                rule.subject_type,
                rule.subject_id,
                rule.action
            ],
            |row| row.get(0),
        )
        .optional()?)
}

/// Under which names the change of a rule is written, and what each entry is
/// about: an API key's right to a topic is news for the key and for the topic.
pub type Entries<'a> = &'a [(&'a str, &'a str)];

/// Sets a rule to `level`, or removes it for `None`.
pub fn change_rule(
    pool: &DbPool,
    by: By<'_>,
    entries: Entries<'_>,
    rule: &Rule<'_>,
    level: Option<&str>,
) -> Result<()> {
    with_writer_tx(pool, |tx| change_rule_tx(tx, by, entries, rule, level))?;
    super::resource_permissions::rule_committed(rule.resource_type);
    Ok(())
}

pub(crate) fn change_rule_tx(
    tx: &Transaction<'_>,
    by: By<'_>,
    entries: Entries<'_>,
    rule: &Rule<'_>,
    level: Option<&str>,
) -> Result<()> {
    use super::resource_permissions as rules;
    let before = match level {
        // Set without an action it is the rule for every action, not any of them.
        Some(_) => rule_level(
            tx,
            &Rule {
                action: rule.action.or(Some("*")),
                ..*rule
            },
        )?,
        None => rule_level(tx, rule)?,
    };
    // The level it stands at already is no change: nothing to write, or to tell.
    if before.as_deref() == level {
        return Ok(());
    }
    match (level, rule.action) {
        (Some(level), action) => {
            // A topic's rule exists only while its topic does: written ahead of
            // it, it would be removed when the topic is created and on every
            // node that receives it, silently. `*` is every topic, also those
            // that come later.
            if rule.resource_type == "topic"
                && rule.resource_id != "*"
                && !rules::topic_rule_target_exists(tx, rule.resource_id)?
            {
                return Err(NotThere("topic").into());
            }
            rules::set_with_action_tx(
                tx,
                rule.resource_type,
                rule.resource_id,
                rule.subject_type,
                rule.subject_id,
                action.unwrap_or("*"),
                level,
            )?
        }
        (None, Some(action)) => rules::clear_with_action_tx(
            tx,
            rule.resource_type,
            rule.resource_id,
            rule.subject_type,
            rule.subject_id,
            action,
        )?,
        (None, None) => rules::clear_tx(
            tx,
            rule.resource_type,
            rule.resource_id,
            rule.subject_type,
            rule.subject_id,
        )?,
    }
    let details = rule_details(tx, rule, before.as_deref(), level)?;
    entries
        .iter()
        .try_for_each(|(action, about)| by.log(tx, action, about, details.clone()))
}

/// What an entry about a rule says: whose it is, to what, and its level before
/// and after (`null`: no rule).
pub(super) fn rule_details(
    tx: &Transaction<'_>,
    rule: &Rule<'_>,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<Value> {
    let mut details = json!({
        "resource": format!("{}:{}", rule.resource_type, rule.resource_id),
        "subject": format!("{}:{}", rule.subject_type, rule.subject_id),
        "name": subject_name(tx, rule.subject_type, rule.subject_id)?,
        "right": rule.action.unwrap_or("*"),
        "level": from_to(before, after),
    });
    // The other resources go by what people call them already.
    if rule.resource_type == "flow" {
        let flow: Option<String> = tx
            .query_row(
                "SELECT name FROM flows WHERE id = ?1",
                [rule.resource_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(flow) = flow {
            details["resource_name"] = flow.into();
        }
    }
    Ok(details)
}
