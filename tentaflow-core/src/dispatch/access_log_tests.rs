// =============================================================================
// File: dispatch/access_log_tests.rs - who signed in, who was refused and who
//       changed whose rights, as the audit log tells it after real requests
// =============================================================================

use std::sync::Arc;

use serde_json::Value;
use tentaflow_protocol::{
    AuditLogFilters, AuditLogListRequest, AuthLoginRequest, IamPayload as P, MessageBody,
    SessionAuth,
};

use super::{dispatch, test_handler_context, AppState, HandlerContext};
use crate::audit::{client, repeats};
use crate::db::repository;

const PASSWORD: &str = "poprawne-haslo-2026";

struct Node {
    state: Arc<AppState>,
    admin: HandlerContext,
}

impl Node {
    fn new() -> Self {
        let state = AppState::for_test();
        let cipher = &state.settings_cipher;
        repository::set_setting_secure(&state.db, "jwt_secret", "jwt", cipher).unwrap();
        let admin = Self::account_in(&state, "szefowa", "admin");
        let admin = Self::session(&state, &admin, "admin");
        Self { state, admin }
    }

    fn account_in(state: &Arc<AppState>, username: &str, role: &str) -> String {
        let account = repository::NewUserAccount {
            username,
            password_hash: &crate::crypto::hash_password(PASSWORD).unwrap(),
            display_name: username,
            email: "",
            role,
        };
        let id = repository::create_user_account_with_rights(&state.db, &account, &[]).unwrap();
        let sql = "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1";
        state.db.write().unwrap().execute(sql, [&id]).unwrap();
        id
    }

    fn account(&self, username: &str) -> String {
        Self::account_in(&self.state, username, "user")
    }

    fn session(state: &Arc<AppState>, user_id: &str, role: &str) -> HandlerContext {
        let mut ctx = test_handler_context(state.clone(), Some(role), None);
        ctx.session = SessionAuth::UserSession {
            user_id: uuid::Uuid::parse_str(user_id).unwrap().into_bytes(),
            role: Some(role.into()),
        };
        ctx
    }

    async fn login(&self, username: &str, password: &str, ip: &str) -> MessageBody {
        self.login_with(username, password, None, ip).await
    }

    async fn login_with(
        &self,
        username: &str,
        password: &str,
        code: Option<&str>,
        ip: &str,
    ) -> MessageBody {
        let mut ctx = test_handler_context(self.state.clone(), None, None);
        ctx.session = SessionAuth::Anonymous;
        let body = MessageBody::AuthLoginRequestBody(AuthLoginRequest {
            username: username.into(),
            password: password.into(),
            code: code.map(str::to_string),
        });
        client::with_ip(ip.into(), dispatch(&body, &ctx)).await.0
    }

    async fn iam(&self, request: P) -> P {
        match dispatch(&MessageBody::IamBody(request), &self.admin)
            .await
            .0
        {
            MessageBody::IamBody(answer) => answer,
            other => panic!("{other:?}"),
        }
    }

    /// The entries of `filters` as the screen gets them, newest first, with how
    /// many there are in all.
    async fn log(&self, filters: AuditLogFilters, limit: u32) -> (Vec<Entry>, u64) {
        repeats::flush_for(&self.state.db);
        let request = MessageBody::AuditLogListRequestBody(AuditLogListRequest {
            filters,
            offset: 0,
            limit,
        });
        let MessageBody::AuditLogListResponseBody(answer) = dispatch(&request, &self.admin).await.0
        else {
            panic!("no list");
        };
        let entries = answer.entries.into_iter().map(|e| Entry {
            details: e
                .details
                .as_deref()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default(),
            action: e.action,
            resource: e.resource.unwrap_or_default(),
            who: e.user_name,
            ip: e.ip_address,
        });
        (entries.collect(), answer.total_count)
    }

    async fn all(&self, action: &str) -> Vec<Entry> {
        let filters = AuditLogFilters {
            action: Some(action.into()),
            ..Default::default()
        };
        self.log(filters, 1000).await.0
    }
}

#[derive(Debug)]
struct Entry {
    action: String,
    resource: String,
    who: Option<String>,
    ip: Option<String>,
    details: Value,
}

fn total(entries: &[Entry]) -> u64 {
    entries
        .iter()
        .map(|e| e.details["count"].as_u64().unwrap())
        .sum()
}

#[tokio::test]
async fn every_login_leaves_a_trace_and_none_holds_what_was_typed() {
    let node = Node::new();
    let anna = node.account("anna-access-log");
    let typed = "TajneHaslo!w-polu-loginu";
    node.login("anna-access-log", PASSWORD, "10.0.0.5").await;
    node.login("anna-access-log", "ZleHaslo-jawne", "10.0.0.6")
        .await;
    node.login(typed, PASSWORD, "10.0.0.7").await;
    let sql = "UPDATE user_accounts SET is_active = 0 WHERE id = ?1";
    node.state
        .db
        .write()
        .unwrap()
        .execute(sql, [&anna])
        .unwrap();
    node.login("anna-access-log", PASSWORD, "10.0.0.8").await;

    let good = node.all("user.login").await;
    assert_eq!(good.len(), 1);
    assert_eq!(good[0].who.as_deref(), Some("anna-access-log"));
    assert_eq!(good[0].ip.as_deref(), Some("10.0.0.5"));

    let failed = node.all("user.login_failed").await;
    let told: Vec<_> = failed
        .iter()
        .rev()
        .map(|e| {
            let reason = e.details["reason"].as_str().unwrap();
            (reason, e.resource.clone(), e.ip.clone().unwrap())
        })
        .collect();
    let about = format!("user:{anna}");
    assert_eq!(
        told,
        [
            ("wrong_password", about.clone(), "10.0.0.6".to_string()),
            ("unknown_login", "login".to_string(), "10.0.0.7".to_string()),
            ("account_off", about, "10.0.0.8".to_string()),
        ]
    );
    // Nobody is said to have done what only somebody claiming to be them did.
    assert!(failed.iter().all(|e| e.who.is_none()));
    let conn = node.state.db.read().unwrap();
    let leaked: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM audit_log WHERE instr(details, 'Tajne') OR \
             instr(details, 'jawne') OR instr(resource, 'Tajne') OR instr(details, ?1)",
            [PASSWORD],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0);
}

#[tokio::test]
async fn a_flood_of_wrong_passwords_keeps_its_number_and_locks_nobody_out() {
    let node = Node::new();
    node.account("flooded-access-log");
    let ok = |answer: MessageBody| matches!(answer, MessageBody::AuthLoginResponseBody(_));
    assert!(ok(node
        .login("flooded-access-log", PASSWORD, "192.168.7.1")
        .await));
    for i in 0..300 {
        let from = format!("10.3.{}.{}", i / 250, i % 250);
        assert!(!ok(node.login("flooded-access-log", "x", &from).await));
    }
    // From where this account signed in before it still can; the rest waits.
    assert!(ok(node
        .login("flooded-access-log", PASSWORD, "192.168.7.1")
        .await));
    assert!(!ok(node
        .login("flooded-access-log", PASSWORD, "10.99.0.1")
        .await));

    let failed = node.all("user.login_failed").await;
    assert_eq!(total(&failed), 301);
    let reasons = |reason: &str| failed.iter().any(|e| e.details["reason"] == reason);
    assert!(reasons("wrong_password") && reasons("too_many_attempts"));
}

#[tokio::test]
async fn a_change_of_an_account_says_what_was_and_what_is() {
    let node = Node::new();
    let answer = node
        .iam(P::ReqCreateUser {
            username: "jan-access-log".into(),
            password: PASSWORD.into(),
            display_name: "Jan".into(),
            email: "jan@example.test".into(),
            role: "analyst".into(),
            group_ids: Vec::new(),
            must_change_password: true,
        })
        .await;
    let P::ResCreateUser { user_id } = answer else {
        panic!("{answer:?}")
    };
    // The administrator knows this password, so the first sign-in is only there
    // to set another one.
    let asked = |user_id: &str| {
        let account = repository::get_user_account_by_id(&node.state.db, user_id);
        account.unwrap().unwrap().must_change_password
    };
    assert!(asked(&user_id));
    repository::update_user_account_password(&node.state.db, &user_id, "own", None).unwrap();
    assert!(!asked(&user_id));
    let update = |role: &str, is_active: bool| P::ReqUpdateUser {
        user_id: user_id.clone(),
        display_name: "Jan".into(),
        email: "jan@example.test".into(),
        is_active,
        role: role.into(),
    };
    node.iam(update("administrator", true)).await;
    node.iam(update("administrator", false)).await;
    node.iam(update("administrator", false)).await;
    let answer = node
        .iam(P::ReqCreateGroup {
            name: "Laboratorium".into(),
            description: String::new(),
        })
        .await;
    let P::ResCreateGroup { group_id } = answer else {
        panic!("{answer:?}")
    };
    node.iam(P::ReqSetUserGroups {
        user_id: user_id.clone(),
        group_ids: vec![group_id.clone()],
    })
    .await;
    let rule = |level: &str| P::ReqSetPermission {
        resource_type: "model".into(),
        resource_id: "bielik".into(),
        subject_type: "group".into(),
        subject_id: group_id.clone(),
        access_level: level.into(),
    };
    node.iam(rule("allow")).await;
    node.iam(rule("deny")).await;
    // The same right once more is no change and gets no entry.
    node.iam(rule("deny")).await;
    node.iam(P::ReqResetUserPassword {
        user_id: user_id.clone(),
        new_password: "inne-haslo-2026".into(),
        must_change_password: true,
    })
    .await;
    assert!(asked(&user_id));
    node.iam(P::ReqDeleteGroup {
        group_id: group_id.clone(),
    })
    .await;
    node.iam(P::ReqDeleteUser {
        user_id: user_id.clone(),
    })
    .await;

    let filters = AuditLogFilters {
        kind: Some("changes".into()),
        ..Default::default()
    };
    let (mut log, _) = node.log(filters, 1000).await;
    log.reverse();
    assert!(log.iter().all(|e| e.who.as_deref() == Some("szefowa")));
    let told: Vec<_> = log
        .iter()
        .filter(|e| !e.action.starts_with("org."))
        .map(|e| (e.action.as_str(), e.details.clone()))
        .collect();
    let subject = format!("group:{group_id}");
    let rule = |from: Value, to: &str| {
        serde_json::json!({
            "resource": "model:bielik", "subject": &subject, "name": "Laboratorium",
            "right": "*", "level": { "from": from, "to": to },
        })
    };
    let jan = serde_json::json!({ "username": "jan-access-log" });
    let expected = [
        (
            "iam.user.create",
            serde_json::json!({ "username": "jan-access-log", "role": "analyst", "groups": [] }),
        ),
        (
            "iam.user.role",
            serde_json::json!({
                "username": "jan-access-log", "role": { "from": "analyst", "to": "administrator" },
            }),
        ),
        ("iam.user.block", jan.clone()),
        (
            "iam.group.create",
            serde_json::json!({ "name": "Laboratorium" }),
        ),
        (
            "iam.user.groups",
            serde_json::json!({
                "username": "jan-access-log", "added": ["Laboratorium"], "removed": [],
            }),
        ),
        ("iam.permission.set", rule(Value::Null, "allow")),
        ("iam.permission.set", rule("allow".into(), "deny")),
        ("iam.user.password_reset", jan),
        (
            "iam.group.delete",
            serde_json::json!({ "name": "Laboratorium", "members": ["jan-access-log"] }),
        ),
        (
            "iam.user.delete",
            serde_json::json!({ "username": "jan-access-log", "role": "administrator" }),
        ),
    ];
    assert_eq!(told, expected);

    // A change of nobody is an answer, not an entry.
    let gone = dispatch(
        &MessageBody::IamBody(P::ReqDeleteUser { user_id }),
        &node.admin,
    )
    .await;
    assert!(matches!(gone, (MessageBody::Error(_), true)));
    assert_eq!(node.all("iam.user.delete").await.len(), 1);
}

#[tokio::test]
async fn a_change_that_cannot_be_written_down_is_not_made() {
    let node = Node::new();
    let jan = node.account("jan-no-log");
    let sql = |sql: &str| node.state.db.write().unwrap().execute_batch(sql).unwrap();
    sql("CREATE TRIGGER full BEFORE INSERT ON audit_log BEGIN SELECT RAISE(ABORT, 'full'); END");
    let request = MessageBody::IamBody(P::ReqUpdateUser {
        user_id: jan.clone(),
        display_name: String::new(),
        email: String::new(),
        is_active: true,
        role: "administrator".into(),
    });
    assert!(dispatch(&request, &node.admin).await.1);
    let account = repository::get_user_account_by_id(&node.state.db, &jan).unwrap();
    assert_eq!(account.unwrap().role, "user");
}

#[tokio::test]
async fn a_refused_request_is_written_once_with_its_number() {
    let node = Node::new();
    let jan = node.account("jan-refused");
    let ctx = Node::session(&node.state, &jan, "user");
    for _ in 0..40 {
        let request = MessageBody::IamBody(P::ReqListUsers);
        let refused = client::with_ip("10.0.0.9".into(), dispatch(&request, &ctx)).await;
        assert!(refused.1);
    }
    let refused = node.all("access.denied").await;
    assert_eq!(refused.len(), 2);
    assert_eq!(total(&refused), 40);
    assert_eq!(refused[0].resource, "operation:IamListUsersRequest");
    assert_eq!(refused[0].who.as_deref(), Some("jan-refused"));
    assert_eq!(refused[0].ip.as_deref(), Some("10.0.0.9"));

    // Signing out is allowed to everybody, and is written too.
    dispatch(&MessageBody::IamBody(P::ReqLogout), &ctx).await;
    assert_eq!(
        node.all("user.logout").await[0].who.as_deref(),
        Some("jan-refused")
    );
}

/// Regression: the text filter looked only at the page already read, a date of
/// the screen was compared as text with another form of it, and an entry with
/// its resource in two columns showed none.
#[tokio::test]
async fn the_filters_of_the_log_look_at_all_of_it() {
    let node = Node::new();
    let jan = node.account("jan-filters");
    node.login("jan-filters", "x", "10.0.0.4").await;
    for i in 0..30 {
        repository::log_audit(
            &node.state.db,
            None,
            None,
            "noise",
            Some("x"),
            None,
            None,
            None,
        )
        .unwrap_or_else(|e| panic!("{i}: {e}"));
    }
    let count = |filters: AuditLogFilters| {
        let node = &node;
        async move { node.log(filters, 5).await.1 }
    };
    let person = |text: &str| AuditLogFilters {
        person: Some(text.into()),
        ..Default::default()
    };
    assert_eq!(count(person("JAN-filt")).await, 1);
    assert_eq!(count(person(&jan)).await, 1);
    assert_eq!(count(person("nobody")).await, 0);
    let search = AuditLogFilters {
        search: Some("10.0.0.4".into()),
        ..Default::default()
    };
    assert_eq!(count(search).await, 1);
    let warned = AuditLogFilters {
        severity: Some("warn".into()),
        ..Default::default()
    };
    assert_eq!(count(warned).await, 1);
    let now = chrono::Utc::now();
    let at = |minutes: i64| (now + chrono::Duration::minutes(minutes)).to_rfc3339();
    let between = |from: i64, to: i64| AuditLogFilters {
        action: Some("noise".into()),
        from_date: Some(at(from)),
        to_date: Some(at(to)),
        ..Default::default()
    };
    assert_eq!(count(between(-5, 5)).await, 30);
    assert_eq!(count(between(-10, -5)).await, 0);
    assert_eq!(count(between(5, 10)).await, 0);

    // What a module does inside is there, but not among the main entries.
    let kind = |name: Option<&str>| AuditLogFilters {
        kind: name.map(str::to_string),
        ..Default::default()
    };
    let main = count(kind(Some("main"))).await;
    let all = count(kind(None)).await;
    let (db, notes) = (&node.state.db, Some("notes-1"));
    for action in ["sql.query", "directory.users"] {
        repository::log_audit(db, None, notes, action, None, None, None, None).unwrap();
    }
    assert_eq!(count(kind(Some("main"))).await, main);
    assert_eq!(count(kind(None)).await, all + 2);
}

#[tokio::test]
async fn a_code_from_a_phone_is_asked_for_and_its_story_is_told() {
    use crate::auth::second_factor::{code_of, REQUIRED_KEY};
    use tentaflow_protocol::{SettingEntry, SettingsUpdateRequest};
    let node = Node::new();
    let ola = node.account("ola-access-log");
    let ip = "10.4.0.1";
    let set = |key: String, value: &str| {
        let entry = SettingEntry {
            key,
            value: value.into(),
            is_secret: false,
        };
        MessageBody::SettingsUpdateRequestBody(SettingsUpdateRequest {
            entries: vec![entry],
        })
    };
    let answer = dispatch(&set(REQUIRED_KEY.into(), "sometimes"), &node.admin)
        .await
        .0;
    assert!(matches!(answer, MessageBody::Error(_)), "{answer:?}");
    dispatch(&set(REQUIRED_KEY.into(), "everyone"), &node.admin).await;

    let MessageBody::IamBody(P::ResSecondFactorNeeded { setup: Some(phone) }) =
        node.login("ola-access-log", PASSWORD, ip).await
    else {
        panic!("let in without a phone")
    };
    let code = |code: &str| {
        let code = code.to_string();
        let node = &node;
        async move {
            node.login_with("ola-access-log", PASSWORD, Some(&code), ip)
                .await
        }
    };
    let MessageBody::Error(wrong) = code("000").await else {
        panic!("let in with a wrong code")
    };
    assert_eq!(wrong.reason.unwrap().code, "wrong_code");
    let MessageBody::AuthLoginResponseBody(first) = code(&code_of(&phone.secret, 0)).await else {
        panic!("not let in")
    };
    assert_eq!(first.recovery_codes.len(), 8);
    assert!(matches!(
        node.login("ola-access-log", PASSWORD, ip).await,
        MessageBody::IamBody(P::ResSecondFactorNeeded { setup: None })
    ));
    // Nobody learns that the password was right from a wrong one with a code.
    let answer = node
        .login_with("ola-access-log", "x", Some(&first.recovery_codes[0]), ip)
        .await;
    assert!(matches!(answer, MessageBody::Error(e) if e.reason.is_none()));
    let MessageBody::AuthLoginResponseBody(again) = code(&first.recovery_codes[0]).await else {
        panic!("not let in with a recovery code")
    };
    assert!(again.recovery_codes.is_empty());

    let own = Node::session(&node.state, &ola, "user");
    let ask = |request: P| {
        let own = &own;
        async move { dispatch(&MessageBody::IamBody(request), own).await.0 }
    };
    let MessageBody::IamBody(P::ResSecondFactor { state }) = ask(P::ReqSecondFactor).await else {
        panic!("no state")
    };
    assert!(state.since_ms.is_some() && state.required);
    assert_eq!(state.recovery_left, 7);
    let off = P::ReqSecondFactorOff {
        password: PASSWORD.into(),
    };
    assert!(matches!(ask(off).await, MessageBody::Error(_)));

    let has_one = || async {
        let P::ResListUsers { users } = node.iam(P::ReqListUsers).await else {
            panic!("no list")
        };
        users
            .into_iter()
            .find(|u| u.id == ola)
            .unwrap()
            .second_factor
    };
    assert!(has_one().await);
    let MessageBody::SettingsListResponse { entries } =
        dispatch(&MessageBody::SettingsListRequest, &node.admin)
            .await
            .0
    else {
        panic!("no settings")
    };
    assert!(entries.iter().all(|entry| !entry.key.contains(&ola)));
    let answer = dispatch(
        &set(repository::second_factor_key(&ola), "off"),
        &node.admin,
    )
    .await
    .0;
    assert!(matches!(answer, MessageBody::Error(_)), "{answer:?}");
    node.iam(P::ReqSecondFactorClear {
        user_id: ola.clone(),
    })
    .await;
    assert!(!has_one().await);

    let on = node.all("user.second_factor_on").await;
    assert_eq!(on.len(), 1);
    assert_eq!(on[0].ip.as_deref(), Some(ip));
    let used = node.all("user.recovery_code_used").await;
    assert_eq!(used[0].details["left"], 7);
    let failed = node.all("user.login_failed").await;
    assert!(failed.iter().any(|e| e.details["reason"] == "wrong_code"));
    let cleared = node.all("iam.user.second_factor_clear").await;
    assert_eq!(cleared[0].who.as_deref(), Some("szefowa"));
    assert_eq!(cleared[0].details["username"], "ola-access-log");
}
