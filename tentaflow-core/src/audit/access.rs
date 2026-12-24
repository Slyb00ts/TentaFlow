// =============================================================================
// File: audit/access.rs - who signed in, who was not let in, what was refused
//
// One function per event, called where the answer is given: the console login,
// the API key gate, the SSO callback, the S3 listener and the dispatcher. What
// was typed is never written whole: a person who types a password into the
// login field must not find it in the log.
// =============================================================================

use super::repeats::{record, Event};
use crate::db::models::{DbApiKey, UserAccount};
use crate::db::{repository, DbPool};

pub const LOGIN_FAILED: &str = "user.login_failed";
pub const SSO_REFUSED: &str = "sso.login_refused";
pub const KEY_USED: &str = "apikey.login";
pub const KEY_REFUSED: &str = "apikey.refused";
pub const S3_KEY_USED: &str = "s3.login";
pub const S3_KEY_REFUSED: &str = "s3.login_failed";
pub const REFUSED: &str = "access.denied";

/// What a reader of the log looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Who signed in, signed out or tried to.
    Logins,
    /// What was not allowed, a login included.
    Refusals,
    /// Accounts, groups, roles, keys and rights that changed.
    Changes,
    /// Refusals and changes together.
    Rights,
    /// All but the everyday work of the modules inside: each query of their own
    /// database, their state, the names they look up.
    Main,
}

impl Kind {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "logins" => Some(Self::Logins),
            "refusals" => Some(Self::Refusals),
            "changes" => Some(Self::Changes),
            "rights" => Some(Self::Rights),
            "main" => Some(Self::Main),
            _ => None,
        }
    }

    /// The entries of this kind, as a condition on `audit_log a`.
    pub(crate) fn condition(self) -> String {
        let one_of = match self {
            Self::Rights => {
                let (refusals, changes) = (Self::Refusals.condition(), Self::Changes.condition());
                return format!("({refusals} OR {changes})");
            }
            Self::Main => {
                "NOT (a.severity = 'info' AND (a.action GLOB 'sql.*' \
                 OR a.action GLOB 'directory.*' OR a.action GLOB 'state.*' \
                 OR a.action IN ('alias.get', 'user.get_current')))"
            }
            Self::Logins => {
                "a.action IN ('user.login', 'user.logout', 'user.logout_idle', \
                 'user.login_failed', 'sso.login', \
                 'sso.login_refused', 'apikey.login', 'apikey.refused', 's3.login', \
                 's3.login_failed')"
            }
            Self::Refusals => {
                "a.action IN ('access.denied', 'user.login_failed', 'sso.login_refused', \
                 'apikey.refused', 's3.login_failed', 's3.object.refused', \
                 'bus.bridge.key_refused')"
            }
            Self::Changes => {
                "(a.action GLOB 'iam.*' OR a.action GLOB 'org.member.*' \
                 OR a.action GLOB '*.acl.*' OR a.action GLOB 'apikey.scope.*' \
                 OR a.action GLOB 's3.key.*' OR a.action GLOB 'sso.provider.*' \
                 OR a.action GLOB '*.consumer.*' OR a.action GLOB '*.visibility.set' \
                 OR a.action GLOB 'addon.access.*' OR a.action GLOB '*studio.*member*' \
                 OR a.action GLOB '*studio.*grant*' OR a.action GLOB 'flow.service_account.*' \
                 OR a.action GLOB 'user.second_factor_*' \
                 OR a.action IN ('user.password_change', 'user.recovery_code_used', \
                 'sso.user_created', 'apikey.create', \
                 'apikey.delete', 'apikey.rotate', 'org.created', 'org.deleted', \
                 'project_studio.ownership_transferred', 'addon_permission_set', \
                 'addon_permission_default_set', 'addon_visibility_set', \
                 'addon_admin_only_set', 'tentaquant.share', 'tentavm.host.grant', \
                 'camera.share', 'api.site.add', 'api.site.remove', 'api.address.allow', \
                 'api.address.forbid', 'api.address.remove', 'api.requests.keep', \
                 'audit.data_actions.on', 'audit.data_actions.off', \
                 'alerts.recipient.set', 'alerts.recipient.remove', 'mail.server.set', \
                 'mail.server.remove'))"
            }
        };
        one_of.to_string()
    }
}

/// The start of what was typed: enough to recognize a mistyped login, not
/// enough to give a password away.
pub fn shortened(typed: &str) -> String {
    let typed = typed.trim();
    let keep = if typed.chars().count() > 5 { 2 } else { 1 };
    let start: String = typed
        .chars()
        .take(keep)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    format!("{start}…")
}

fn event(action: &'static str, resource: String, reason: &str) -> Event {
    Event {
        action,
        user_id: None,
        resource,
        reason: reason.to_string(),
        name: String::new(),
        operation: String::new(),
        by: String::new(),
        ip: super::client::ip(),
    }
}

/// A login to the console that was refused. Only an account that exists is
/// named; `typed` is what stood in the login field.
pub fn login_failed(db: &DbPool, typed: &str, account: Option<&UserAccount>, reason: &str) {
    let mut failed = match account {
        Some(account) => event(LOGIN_FAILED, format!("user:{}", account.id), reason),
        None => event(LOGIN_FAILED, "login".into(), reason),
    };
    failed.name = match account {
        Some(account) => account.username.clone(),
        None if typed.is_empty() => String::new(),
        None => shortened(typed),
    };
    record(db, failed, "");
}

/// A login through an identity provider that was refused.
pub fn sso_refused(db: &DbPool, refusal: &crate::auth::sso::SsoRefusal) {
    let mut refused = match &refusal.account {
        Some((id, _)) => event(SSO_REFUSED, format!("user:{id}"), refusal.reason),
        None => event(SSO_REFUSED, "login".into(), refusal.reason),
    };
    if let Some((_, username)) = &refusal.account {
        refused.name = username.clone();
    }
    record(db, refused, &refusal.provider);
}

pub fn key_used(db: &DbPool, key: &DbApiKey) {
    let mut used = event(KEY_USED, format!("apikey:{}", key.uid), "");
    used.name = key.name.clone();
    if key.key_type == "user" {
        used.user_id = key.subject_id.clone();
    }
    record(db, used, "");
}

/// `key` is the one that was shown, when it is known.
pub fn key_refused(db: &DbPool, key: Option<&DbApiKey>, reason: &str) {
    let mut refused = match key {
        Some(key) => event(KEY_REFUSED, format!("apikey:{}", key.uid), reason),
        None => event(KEY_REFUSED, "apikey".into(), reason),
    };
    if let Some(key) = key {
        refused.name = key.name.clone();
    }
    record(db, refused, "");
}

/// A request a signed-in person or a stranger may not make. `about` names what
/// it was for as `kind:id`, where that is known; `said` is the answer they got.
pub fn refused(
    db: &DbPool,
    user_id: Option<&str>,
    operation: &str,
    about: Option<String>,
    reason: &str,
    said: &str,
) {
    let mut refused = match about {
        Some(about) => Event {
            operation: operation.to_string(),
            ..event(REFUSED, about, reason)
        },
        None => event(REFUSED, format!("operation:{operation}"), reason),
    };
    refused.user_id = user_id.map(str::to_string);
    record(db, refused, said);
}

/// A model or a flow a person has no right to; `name` is what people call it.
pub fn no_right(db: &DbPool, user_id: &str, what: String, name: String) {
    let mut refused = event(REFUSED, what, "no_right");
    refused.user_id = Some(user_id.to_string());
    refused.name = name;
    record(db, refused, "");
}

/// Something the holder of an API key may not do.
pub fn refused_to(
    db: &DbPool,
    principal: &crate::auth::acl::Principal,
    what: String,
    reason: &str,
) {
    use crate::auth::acl::Principal;
    let mut refused = event(REFUSED, what, reason);
    match principal {
        Principal::User { user_id, .. } => refused.user_id = Some(user_id.clone()),
        Principal::Group { group_id } => {
            let group = repository::get_group_by_id(db, group_id).ok().flatten();
            refused.by = group.map_or_else(|| group_id.clone(), |group| group.name);
        }
        Principal::ApiKey { uid } => {
            let key = repository::get_api_key_by_uid(db, uid).ok().flatten();
            refused.by = key.map_or_else(|| uid.clone(), |key| key.name);
        }
    }
    record(db, refused, "");
}

/// One request the S3 listener has answered: the key it was signed with was
/// used, was not let in, or may not do that. An unsigned one only counts when
/// it was refused.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn s3_request(db: &DbPool, instance_id: &str, answered: &tentaflow_s3::AccessRecord) {
    let key = answered.access_key.as_deref().unwrap_or_default();
    let user = answered
        .owner_id
        .as_deref()
        .and_then(|owner| owner.strip_prefix("user:"));
    let known = answered.owner_id.is_some() && !key.is_empty();
    let mut seen = match answered.error_code.as_deref() {
        Some("InvalidAccessKeyId") => event(S3_KEY_REFUSED, "s3_key".into(), "unknown_key"),
        Some("SignatureDoesNotMatch") => {
            event(S3_KEY_REFUSED, format!("s3_key:{key}"), "wrong_secret")
        }
        Some("ExpiredToken") => event(S3_KEY_REFUSED, format!("s3_key:{key}"), "expired"),
        Some("AccessDenied") => {
            let bucket = answered.bucket.as_deref().unwrap_or_default();
            event(REFUSED, format!("s3_bucket:{bucket}"), "no_right")
        }
        _ if known && answered.status < 400 => event(S3_KEY_USED, format!("s3_key:{key}"), ""),
        _ => return,
    };
    match seen.action {
        S3_KEY_REFUSED => {
            if seen.reason == "unknown_key" && !key.is_empty() {
                seen.name = shortened(key);
            }
        }
        REFUSED if known => seen.by = key.to_string(),
        _ => {}
    }
    // Only a request whose signature held is known to be its owner's.
    if seen.action != S3_KEY_REFUSED {
        seen.user_id = user.map(str::to_string);
    }
    seen.ip = answered.remote_ip.map(|ip| ip.to_canonical().to_string());
    let said = match (&answered.operation, seen.action) {
        (Some(operation), REFUSED) => format!("{instance_id}: {operation}"),
        _ => instance_id.to_string(),
    };
    record(db, seen, &said);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_typed_as_a_login_is_not_kept() {
        assert_eq!(shortened("Tajne-Haslo-2026!"), "Ta…");
        assert_eq!(shortened("jan"), "j…");
        assert_eq!(shortened(" \n"), "…");
        assert_eq!(shortened("a\u{0}bcdefg"), "a?…");
    }

    /// Whoever tries passwords under a name makes the node ask this each time:
    /// it reads the logins from that address, not the log of the account.
    #[test]
    fn an_earlier_login_is_found_by_its_address() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let conn = db.write().unwrap();
        conn.execute_batch(
            "INSERT INTO audit_log (user_id, action, ip_address, timestamp) VALUES
                 ('ada', 'user.login', '10.0.0.7', datetime('now', '-3 days')),
                 ('ada', 'user.login', '10.0.0.8', datetime('now', '-40 days')),
                 ('ada', 'user.logout', '10.0.0.9', datetime('now'))",
        )
        .unwrap();
        let plan: Vec<String> = conn
            .prepare(&format!(
                "EXPLAIN QUERY PLAN {}",
                repository::SIGNED_IN_FROM
            ))
            .unwrap()
            .query_map(["ada", "10.0.0.7"], |row| row.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(conn);
        assert!(
            plan.iter()
                .any(|step| step.contains("idx_audit_log_logins")),
            "{plan:?}"
        );
        for (ip, known) in [("10.0.0.7", true), ("10.0.0.8", false), ("10.0.0.9", false)] {
            assert_eq!(repository::signed_in_from(&db, "ada", ip).unwrap(), known);
        }
    }

    /// A key is no person, so its refusal names the key.
    #[test]
    fn a_refused_key_is_named() {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let (_, uid) = repository::create_api_key(
            &db,
            &"0".repeat(64),
            "tf-",
            "Lab export",
            "general",
            None,
            0,
        )
        .unwrap();
        let key = crate::auth::acl::Principal::ApiKey { uid };
        refused_to(&db, &key, "model:bielik".into(), "no_right");
        let log = repository::list_audit_logs(&db, &Default::default(), 0, 10).unwrap();
        let entry = log.iter().find(|entry| entry.action == REFUSED).unwrap();
        assert_eq!(entry.resource.as_deref(), Some("model:bielik"));
        let details: serde_json::Value =
            serde_json::from_str(entry.details.as_deref().unwrap()).unwrap();
        assert_eq!(details["by"], "Lab export");
    }
}
