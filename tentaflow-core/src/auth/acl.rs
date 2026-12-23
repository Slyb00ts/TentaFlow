// =============================================================================
// Plik: auth/acl.rs
// Opis: The gate in front of a model, an alias or a flow used on a person's
//       behalf (chat, embeddings, speech, flows, process steps), and the one of
//       the /v1 API. Both read `resource_permissions`:
//         user_deny > user_allow > group_deny > group_allow,
//       first the entries of the resource itself, then the ones for every
//       resource of its type. No entry and an unreadable database both refuse.
// =============================================================================

use crate::auth::actor::ActorKind;
use crate::db::repository::resource_permissions::{rule, rule_or_every, EVERY};
use crate::error::CoreError;
use rusqlite::{Connection, OptionalExtension};

use crate::db::DbPool;

/// Kontekst uzytkownika propagowany przez warstwe routingu - pozwala ACL
/// check-om na zasoby (modele, flowy, addony) na zidentyfikowanie wlasciciela
/// requestu. `None` = internal caller (np. flow engine wewnetrzne,
/// reverse_request): nobody asks, so there is no right to check.
#[derive(Debug, Clone)]
pub struct UserContext {
    pub user_id: String,
    pub role: String,
    /// The organisation the caller acts in, when the entry point knows it. It
    /// is not an access-control input here; it stamps the run's records.
    pub org_id: Option<String>,
    /// The model or the flow comes from the settings of the feature this person
    /// uses and not from the person. Whoever set it had the right to it, and
    /// being let into the feature is enough to use it.
    pub from_settings: bool,
}

impl UserContext {
    pub fn new(user_id: impl Into<String>, role: impl Into<String>) -> Self {
        Self {
            user_id: user_id.into(),
            role: role.into(),
            org_id: None,
            from_settings: false,
        }
    }

    pub fn with_org(mut self, org_id: impl Into<String>) -> Self {
        self.org_id = Some(org_id.into());
        self
    }

    /// For a call whose model the person did not choose ([`Self::from_settings`]).
    pub fn with_model_from_settings(mut self) -> Self {
        self.from_settings = true;
        self
    }
}

/// Podmiot egzekwowany na warstwie /v1 (Tier 2). Rozroznia uzytkownika
/// (z rola - admin-bypass), grupe (bez admin-bypass) oraz klucz API
/// (wylacznie reguly `subject_type='api_key'`, bez admin-bypass).
#[derive(Debug, Clone)]
pub enum Principal {
    User { user_id: String, role: String },
    Group { group_id: String },
    ApiKey { uid: String },
}

/// Whether the account is an administrator, for whom no entry is needed;
/// `None` for one that is deleted or switched off, which has no rights at all.
/// The stored account decides, not the role the caller carries: a module acts
/// for a person as a plain user, and a session outlives the role and even the
/// account it was opened with.
pub(crate) fn administers(conn: &Connection, user_id: &str) -> anyhow::Result<Option<bool>> {
    Ok(conn
        .prepare_cached(
            "SELECT is_admin = 1 OR role = 'admin' FROM user_accounts \
             WHERE id = ?1 AND is_active = 1",
        )?
        .query_row([user_id], |row| row.get(0))
        .optional()?)
}

/// What the entries say about a flow. An entry may name it by its id (the
/// console) or by the model name it is published under (the /v1 scopes).
fn flow_rule(
    conn: &Connection,
    flow_id: &str,
    published: Option<&str>,
    user: &str,
) -> anyhow::Result<Option<bool>> {
    let by_id = rule(conn, "flow", flow_id, "*", ActorKind::User, user)?;
    let by_name = match published {
        Some(name) => rule(conn, "flow", name, "*", ActorKind::User, user)?,
        None => None,
    };
    match (by_id, by_name) {
        (Some(false), _) | (_, Some(false)) => Ok(Some(false)),
        (Some(true), _) | (_, Some(true)) => Ok(Some(true)),
        (None, None) => rule(conn, "flow", EVERY, "*", ActorKind::User, user),
    }
}

/// The right to use what answers to `name`. A published flow goes by the
/// entries of the flow and an alias needs its own and those of everything it
/// may lead to, as on /v1. An entry that forbids `name` as a model forbids it
/// whatever it is.
fn name_allowed(
    conn: &Connection,
    name: &str,
    user: &str,
    through_alias: bool,
) -> anyhow::Result<bool> {
    let named = rule(conn, "model", name, "*", ActorKind::User, user)?;
    if named == Some(false) {
        return Ok(false);
    }
    let flow: Option<String> = conn
        .prepare_cached(
            "SELECT id FROM flows WHERE published_model_name = ?1 AND status = 'active' LIMIT 1",
        )?
        .query_row([name], |row| row.get(0))
        .optional()?;
    if let Some(flow) = flow {
        return Ok(flow_rule(conn, &flow, Some(name), user)? == Some(true));
    }
    // The router follows one alias, so a target is a model or a flow.
    let targets = match through_alias {
        true => None,
        false => alias_targets(conn, name)?,
    };
    let Some(targets) = targets else {
        let allowed = match named {
            Some(allowed) => Some(allowed),
            None => rule(conn, "model", EVERY, "*", ActorKind::User, user)?,
        };
        return Ok(allowed == Some(true));
    };
    if rule_or_every(conn, "alias", name, "*", ActorKind::User, user)? != Some(true) {
        return Ok(false);
    }
    Ok(closed_of(conn, targets, user)?.is_none())
}

/// Everything an alias may lead to; `None` when `name` is no alias.
fn alias_targets(conn: &Connection, name: &str) -> anyhow::Result<Option<Vec<String>>> {
    let alias: Option<(String, Option<String>)> = conn
        .prepare_cached(
            "SELECT target_model, fallback_targets FROM model_aliases \
             WHERE alias = ?1 AND is_active = 1",
        )?
        .query_row([name], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((target, fallbacks)) = alias else {
        return Ok(None);
    };
    let fallbacks: Vec<String> = match fallbacks.as_deref().map(str::trim) {
        None | Some("") => Vec::new(),
        Some(list) => serde_json::from_str(list)?,
    };
    Ok(Some(std::iter::once(target).chain(fallbacks).collect()))
}

/// The first of `targets` the person may not use.
fn closed_of(
    conn: &Connection,
    targets: Vec<String>,
    user: &str,
) -> anyhow::Result<Option<String>> {
    for target in targets {
        if !name_allowed(conn, &target, user, true)? {
            return Ok(Some(target));
        }
    }
    Ok(None)
}

/// What an alias leads to and the person may not use, which closes the alias
/// to them whatever its own entry says.
pub(crate) fn closed_target(
    conn: &Connection,
    user_id: &str,
    alias: &str,
) -> anyhow::Result<Option<String>> {
    match alias_targets(conn, alias)? {
        Some(targets) => closed_of(conn, targets, user_id),
        None => Ok(None),
    }
}

/// Whether a person may use the model, alias or published flow called `name`.
/// Only answers: a call that is made goes through [`admit_model`].
pub fn may_use_model(conn: &Connection, user_id: &str, name: &str) -> anyhow::Result<bool> {
    match administers(conn, user_id)? {
        None => Ok(false),
        Some(true) => Ok(true),
        Some(false) => name_allowed(conn, name, user_id, false),
    }
}

/// Whether the account is there and switched on: all that is asked of a person
/// for a model they did not choose.
pub fn may_act(conn: &Connection, user_id: &str) -> anyhow::Result<bool> {
    Ok(administers(conn, user_id)?.is_some())
}

/// Whether a person may run the flow. `asked` is the model whose request the
/// flow was chosen for, when the person named a model: the flow is then a part
/// of that model, so the right to the model decides and an entry of the flow
/// can only forbid it.
pub fn may_use_flow(
    conn: &Connection,
    user_id: &str,
    flow_id: &str,
    asked: Option<&str>,
) -> anyhow::Result<bool> {
    match administers(conn, user_id)? {
        None => return Ok(false),
        Some(true) => return Ok(true),
        Some(false) => {}
    }
    let published: Option<String> = conn
        .prepare_cached("SELECT published_model_name FROM flows WHERE id = ?1")?
        .query_row([flow_id], |row| row.get(0))
        .optional()?
        .flatten();
    let said = flow_rule(conn, flow_id, published.as_deref(), user_id)?;
    match asked {
        Some(model) => Ok(said != Some(false) && name_allowed(conn, model, user_id, false)?),
        None => Ok(said == Some(true)),
    }
}

/// The one gate in front of a model called for a person. Without a person
/// (`None`) the caller is the node itself. A refusal goes to the audit log.
pub fn admit_model(
    db: Option<&DbPool>,
    user: Option<&UserContext>,
    model: &str,
) -> std::result::Result<(), CoreError> {
    let Some(user) = user else {
        return Ok(());
    };
    let answer = db
        .ok_or_else(|| anyhow::anyhow!("no database"))
        .and_then(|db| {
            let conn = db.read()?;
            if user.from_settings {
                may_act(&conn, &user.user_id)
            } else {
                may_use_model(&conn, &user.user_id, model)
            }
        });
    match answer {
        Ok(true) => Ok(()),
        Ok(false) => {
            if let Some(db) = db {
                crate::audit::access::no_right(
                    db,
                    &user.user_id,
                    format!("model:{model}"),
                    String::new(),
                );
            }
            Err(CoreError::NoRight {
                model_name: model.to_string(),
            })
        }
        Err(e) => {
            tracing::error!(user_id = %user.user_id, model, "the right to a model cannot be read: {e:#}");
            Err(CoreError::RightsUnreadable)
        }
    }
}

/// Egzekucja ACL dla /v1 (Tier 2) - fail-CLOSED. Semantyka default DENY
/// (patrz `resource_permissions::check_subject_default_deny`). Przy bledzie DB
/// zwraca `false` (deny) i loguje warn. An entry for every model (`EVERY`) is
/// not asked: a key has the rights somebody named one by one.
///
/// `action` is `"*"` for every resource type whose grants carry no action;
/// `bus_schema_registry` passes `"read"` or `"write"`.
pub fn check_v1_access(
    db: &DbPool,
    resource_type: &str,
    resource_id: &str,
    action: &str,
    principal: &Principal,
) -> bool {
    match crate::db::repository::resource_permissions::check_subject_default_deny(
        db,
        resource_type,
        resource_id,
        action,
        principal,
    ) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                resource_type,
                resource_id,
                action,
                ?principal,
                "v1 ACL check failed - fail-closed (deny): {}",
                e
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::{self, resource_permissions as entries};

    fn database() -> (DbPool, String) {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let ada = repository::create_user_account(&db, "ada", "hash", "Ada", "").unwrap();
        (db, ada)
    }

    fn entry(db: &DbPool, kind: &str, id: &str, subject: (&str, &str), level: &str) {
        entries::set(db, kind, id, subject.0, subject.1, level).unwrap();
    }

    fn may(db: &DbPool, user: &str, model: &str) -> bool {
        may_use_model(&db.read().unwrap(), user, model).unwrap()
    }

    /// Nothing is open without an entry, an entry for every model opens all but
    /// the one that is denied, and the entry of a person goes before that of
    /// their group.
    #[test]
    fn a_model_is_closed_until_an_entry_opens_it() {
        let (db, ada) = database();
        let team = repository::create_group(&db, "team", "").unwrap();
        repository::add_user_to_group(&db, &team, &ada).unwrap();
        assert!(!may(&db, &ada, "bielik"));

        entry(&db, "model", "*", ("group", &team), "allow");
        entry(&db, "model", "secret", ("group", &team), "deny");
        assert!(may(&db, &ada, "bielik"));
        assert!(!may(&db, &ada, "secret"));
        entry(&db, "model", "secret", ("user", &ada), "allow");
        assert!(may(&db, &ada, "secret"));
        assert!(!may(&db, "nobody", "bielik"));
    }

    /// The account decides, whatever role a module or an open session carries:
    /// one that is switched off or deleted has no rights, an administrator's
    /// neither, and its entries open nothing.
    #[test]
    fn an_account_that_is_off_or_gone_has_no_rights() {
        let (db, ada) = database();
        let account = |change: &str| {
            let sql = format!("UPDATE user_accounts SET {change} WHERE id = ?1");
            db.write().unwrap().execute(&sql, [&ada]).unwrap();
        };
        let flow = |db: &DbPool| may_use_flow(&db.read().unwrap(), &ada, "f1", None).unwrap();
        assert!(!may(&db, &ada, "bielik"));
        account("role = 'admin'");
        assert!(may(&db, &ada, "bielik") && flow(&db));
        account("is_active = 0");
        assert!(!may(&db, &ada, "bielik") && !flow(&db));

        account("role = 'user'");
        entry(&db, "model", "*", ("user", &ada), "allow");
        entry(&db, "flow", "*", ("user", &ada), "allow");
        assert!(!may(&db, &ada, "bielik") && !flow(&db));
        account("is_active = 1");
        assert!(may(&db, &ada, "bielik") && flow(&db));

        account("role = 'admin'");
        db.write()
            .unwrap()
            .execute("DELETE FROM user_accounts WHERE id = ?1", [&ada])
            .unwrap();
        assert!(!may(&db, &ada, "bielik") && !flow(&db));
        let still_open = UserContext::new(&ada, "admin");
        assert!(admit_model(Some(&db), Some(&still_open), "bielik").is_err());
    }

    /// An alias leads nobody to a model they may not use.
    #[test]
    fn an_alias_needs_its_own_entry_and_those_of_its_targets() {
        let (db, ada) = database();
        db.write()
            .unwrap()
            .execute_batch(
                "INSERT INTO model_aliases (alias, target_model, fallback_targets)
                     VALUES ('fast', 'bielik', '[\"secret\"]');",
            )
            .unwrap();
        entry(&db, "alias", "fast", ("user", &ada), "allow");
        entry(&db, "model", "bielik", ("user", &ada), "allow");
        assert!(!may(&db, &ada, "fast"));
        entry(&db, "model", "secret", ("user", &ada), "allow");
        assert!(may(&db, &ada, "fast"));
        entry(&db, "alias", "fast", ("user", &ada), "deny");
        assert!(!may(&db, &ada, "fast"));
    }

    /// A flow goes by its entry, under its id or its published name. The flow a
    /// model answers with goes by the model when nobody wrote one for it.
    #[test]
    fn a_flow_goes_by_its_own_entry_first() {
        let (db, ada) = database();
        db.write()
            .unwrap()
            .execute_batch(
                "INSERT INTO flows (id, name, flow_json, status, published_model_name)
                     VALUES ('f1', 'Opis', '{}', 'active', 'opis'),
                            ('f2', 'Rozmowa', '{}', 'active', NULL);",
            )
            .unwrap();
        let flow = |id: &str, asked: Option<&str>| {
            may_use_flow(&db.read().unwrap(), &ada, id, asked).unwrap()
        };
        assert!(!flow("f1", None) && !may(&db, &ada, "opis"));
        entry(&db, "flow", "opis", ("user", &ada), "allow");
        assert!(flow("f1", None) && may(&db, &ada, "opis"));
        entry(&db, "flow", "f1", ("user", &ada), "deny");
        assert!(!flow("f1", None) && !may(&db, &ada, "opis"));

        assert!(!flow("f2", Some("bielik")));
        entry(&db, "model", "bielik", ("user", &ada), "allow");
        assert!(flow("f2", Some("bielik")) && !flow("f2", None));
        entry(&db, "flow", "f2", ("user", &ada), "deny");
        assert!(!flow("f2", Some("bielik")));

        // The right to every flow opens no model that is forbidden.
        entries::clear(&db, "flow", "f2", "user", &ada).unwrap();
        entry(&db, "flow", "*", ("user", &ada), "allow");
        assert!(flow("f2", Some("bielik")) && flow("f2", None));
        entry(&db, "model", "bielik", ("user", &ada), "deny");
        assert!(!flow("f2", Some("bielik")) && !flow("f2", Some("inny")));
    }

    /// Who makes a flow may run it, and nobody else until somebody says so.
    #[test]
    fn a_new_flow_is_open_to_its_author() {
        let (db, ada) = database();
        let olaf = repository::create_user_account(&db, "olaf", "hash", "Olaf", "").unwrap();
        let flow = crate::db::models::FlowParams {
            name: "Opis",
            description: None,
            is_default: false,
            service_type: None,
            flow_json: "{}",
            status: "active",
            published_model_name: Some("opis"),
            actor_user_id: Some(&ada),
        };
        let flow = repository::create_flow(&db, &flow).unwrap();
        for (person, runs) in [(&ada, true), (&olaf, false)] {
            let conn = db.read().unwrap();
            assert_eq!(may_use_flow(&conn, person, &flow, None).unwrap(), runs);
            assert_eq!(may_use_model(&conn, person, "opis").unwrap(), runs);
        }
    }

    /// A model somebody else set for a feature is no question of the person's
    /// rights, but the account has to be there and switched on.
    #[test]
    fn a_model_from_the_settings_needs_only_an_account() {
        let (db, ada) = database();
        let user = UserContext::new(&ada, "user");
        assert!(admit_model(Some(&db), Some(&user), "bielik").is_err());
        let user = user.with_model_from_settings();
        assert!(admit_model(Some(&db), Some(&user), "bielik").is_ok());
        db.write()
            .unwrap()
            .execute("UPDATE user_accounts SET is_active = 0", [])
            .unwrap();
        assert!(admit_model(Some(&db), Some(&user), "bielik").is_err());
    }

    /// A refusal is written down; a database that does not answer lets nobody
    /// in and says so, instead of "no such model".
    #[test]
    fn the_gate_records_refusals_and_refuses_without_a_database() {
        let (db, ada) = database();
        let user = UserContext::new(&ada, "user");
        assert!(matches!(
            admit_model(Some(&db), Some(&user), "bielik"),
            Err(CoreError::NoRight { .. })
        ));
        crate::audit::repeats::flush_for(&db);
        let (who, what): (String, String) = db
            .read()
            .unwrap()
            .query_row(
                "SELECT user_id, resource_type || ':' || resource_id FROM audit_log \
                 WHERE action = 'access.denied'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((who, what), (ada.clone(), "model:bielik".to_string()));

        entry(&db, "model", "bielik", ("user", &ada), "allow");
        assert!(admit_model(Some(&db), Some(&user), "bielik").is_ok());
        assert!(admit_model(None, None, "bielik").is_ok(), "the node itself");
        db.write()
            .unwrap()
            .execute_batch("ALTER TABLE resource_permissions RENAME TO lost")
            .unwrap();
        for db in [Some(&db), None] {
            assert!(matches!(
                admit_model(db, Some(&user), "bielik"),
                Err(CoreError::RightsUnreadable)
            ));
        }
    }
}
