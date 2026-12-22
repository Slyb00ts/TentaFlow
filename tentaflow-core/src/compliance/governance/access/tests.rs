// ============ File: tests.rs - Verify who may change a member's register rights and that a change holds at once. ============

use super::*;
use crate::compliance::governance::execute;
use crate::db::DbPool;
use crate::services::org::repo::{add_membership, create_organization, set_membership_role};
use crate::services::org::DEFAULT_ORG_ID as ORG;
use crate::services::rbac::{resolve_org_context, OrgContext, SessionOrgContext};
use tentaflow_protocol::compliance::{
    ComplianceAdminPayload, DataAction, DataFilter, RegisterKind,
};
use tentaflow_protocol::{cbor, MessageBody};

fn open() -> DbPool {
    let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
    for (user, role) in [
        ("admin", "role-org-admin"),
        ("second", "role-org-admin"),
        ("officer", "role-dpo"),
        ("viewer", "role-org-viewer"),
    ] {
        account(&db, user);
        add_membership(&db, ORG, user, role, "test").unwrap();
    }
    db
}

fn account(db: &DbPool, user: &str) {
    db.write()
        .unwrap()
        .execute(
            "INSERT INTO user_accounts(id,username,password_hash) VALUES (?1,'t-'||?1,'x')",
            [user],
        )
        .unwrap();
}

fn scope(db: &DbPool, user: &str) -> OrgContext {
    resolve_org_context(db, user, Some(ORG)).unwrap()
}

fn rights(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| format!("compliance.{n}")).collect()
}

/// What decides about the rights and the ones the caller may switch on.
fn shown(db: &DbPool, by: &str, user: &str) -> Result<(MemberRights, Vec<String>, bool)> {
    let action = DataAction::MemberAccess {
        user_id: user.into(),
    };
    match execute(db, &scope(db, by), "node", action)? {
        DataResult::MemberAccess {
            rights,
            grantable,
            editable,
            ..
        } => Ok((rights, grantable, editable)),
        _ => panic!("another answer"),
    }
}

/// `None` gives the member back to the role.
fn store(
    db: &DbPool,
    by: &str,
    user: &str,
    previous: &MemberRights,
    own: Option<Vec<String>>,
) -> Result<DataResult> {
    let action = DataAction::SetMemberAccess {
        user_id: user.into(),
        previous: previous.clone(),
        permissions: own,
    };
    execute(db, &scope(db, by), "node", action)
}

/// Sets the rights of a member as a window opened just now does.
fn change(db: &DbPool, by: &str, user: &str, to: &[&str]) -> Result<DataResult> {
    let nothing = MemberRights {
        role: String::new(),
        from_role: vec![],
        own: None,
    };
    let previous = shown(db, "admin", user).map_or(nothing, |shown| shown.0);
    store(db, by, user, &previous, Some(rights(to)))
}

fn own_set(db: &DbPool, user: &str) -> Option<String> {
    db.read()
        .unwrap()
        .query_row(
            "SELECT compliance_permissions_json FROM org_memberships WHERE org_id=?1 AND user_id=?2",
            [ORG, user],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn one_register_opens_and_closes_for_a_session_that_is_already_open() {
    let db = open();
    let list = |kind| DataAction::ListRecords {
        kind,
        filter: DataFilter::default(),
    };
    let session = SessionOrgContext::of_user(db.clone(), "viewer".into());
    let before = session.current().unwrap();
    assert!(matches!(
        execute(&db, &before, "node", list(RegisterKind::Activity)),
        Err(Error::Denied)
    ));

    change(&db, "admin", "viewer", &["activities.read"]).unwrap();
    let granted = session.current().unwrap();
    execute(&db, &granted, "node", list(RegisterKind::Activity)).unwrap();
    assert!(matches!(
        execute(&db, &granted, "node", list(RegisterKind::Breach)),
        Err(Error::Denied)
    ));
    let gained: Vec<_> = granted
        .permissions
        .difference(&before.permissions)
        .collect();
    assert_eq!(gained, ["compliance.activities.read"]);

    change(&db, "admin", "viewer", &[]).unwrap();
    // Also for work that resolved its rights before the change.
    assert!(matches!(
        execute(&db, &granted, "node", list(RegisterKind::Activity)),
        Err(Error::Denied)
    ));
    assert_eq!(session.current().unwrap().permissions, before.permissions);
    // The role gives nothing here either, and still nobody asked to follow it: a
    // later one must not return what was taken away.
    assert_eq!(own_set(&db, "viewer").as_deref(), Some("[]"));

    let entries: i64 = db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM audit_log WHERE action='compliance.access.changed'
             AND user_id='admin' AND resource='viewer'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(entries, 2);
}

#[test]
fn only_an_administrator_changes_others_and_only_in_the_same_organization() {
    let db = open();
    let other = create_organization(&db, "Other", "other", None, None, None, None).unwrap();
    account(&db, "outsider");
    add_membership(&db, &other.org_id, "outsider", "role-org-viewer", "test").unwrap();

    // The data protection officer holds every register right and still decides
    // about nobody.
    for by in ["officer", "viewer"] {
        assert!(matches!(shown(&db, by, "viewer"), Err(Error::Denied)));
        assert!(matches!(
            change(&db, by, "viewer", &["catalog.read"]),
            Err(Error::Denied)
        ));
    }
    for stranger in ["outsider", "nobody"] {
        assert!(matches!(shown(&db, "admin", stranger), Err(Error::Missing)));
        assert!(matches!(
            change(&db, "admin", stranger, &["catalog.read"]),
            Err(Error::Missing)
        ));
    }
    assert!(!shown(&db, "admin", "admin").unwrap().2);
    assert!(matches!(
        change(&db, "admin", "admin", &["catalog.read"]),
        Err(Error::Denied)
    ));
}

#[test]
fn a_set_is_checked_as_a_whole_against_what_was_shown() {
    let db = open();
    for refused in [
        &["policy.manage"][..],
        &["write"],
        &["activities.write"],
        &["catalog.review", "links.read"],
        &["jobs.read", "jobs.correct"],
    ] {
        assert!(matches!(
            change(&db, "admin", "viewer", refused),
            Err(Error::Invalid("permissions"))
        ));
    }
    let first = shown(&db, "second", "viewer").unwrap().0;
    assert!(matches!(
        store(
            &db,
            "admin",
            "viewer",
            &first,
            Some(vec!["org.admin".into()])
        ),
        Err(Error::Invalid("permissions"))
    ));

    change(&db, "admin", "viewer", &["links.read"]).unwrap();
    assert!(matches!(
        store(
            &db,
            "second",
            "viewer",
            &first,
            Some(rights(&["catalog.read"]))
        ),
        Err(Error::Conflict)
    ));
    assert_eq!(
        shown(&db, "admin", "viewer").unwrap().0.own,
        Some(rights(&["links.read"]))
    );
}

/// Regression: a member with a set of their own got a role that gives the very
/// same rights. The page said that they follow the role and could not make them
/// follow it, and the next role changed nothing.
#[test]
fn an_own_set_equal_to_the_role_is_shown_as_own_and_can_be_given_back() {
    let db = open();
    let all = shown(&db, "admin", "officer").unwrap().0.from_role;
    let role = |role: &str| {
        assert!(set_membership_role(&db, ORG, "viewer", role, "admin").unwrap());
        shown(&db, "admin", "viewer").unwrap().0
    };
    let as_viewer = shown(&db, "admin", "viewer").unwrap().0;
    store(&db, "admin", "viewer", &as_viewer, Some(all.clone())).unwrap();
    let before_the_role = shown(&db, "second", "viewer").unwrap().0;
    let as_officer = role("role-dpo");
    assert_eq!(as_officer.from_role, all);
    assert_eq!(as_officer.own, Some(all.clone()));

    // The rights are the same all along: a window opened before the new role, and
    // one opened before they were given back, would decide about something else.
    let conflict = |previous: &MemberRights, own: Option<Vec<String>>| {
        let stored = own_set(&db, "viewer");
        let late = store(&db, "second", "viewer", previous, own);
        assert!(matches!(late, Err(Error::Conflict)));
        assert_eq!(own_set(&db, "viewer"), stored);
    };
    conflict(&before_the_role, None);
    store(&db, "admin", "viewer", &as_officer, None).unwrap();
    assert_eq!(own_set(&db, "viewer"), None);
    conflict(&as_officer, Some(rights(&["catalog.read"])));

    let details: String = db
        .read()
        .unwrap()
        .query_row(
            "SELECT details FROM audit_log WHERE action='compliance.access.changed'
             AND user_id='admin' AND resource='viewer' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        details,
        format!("org={ORG} from=own to=role added= removed=")
    );

    assert_eq!(role("role-org-viewer"), as_viewer);
    assert!(!scope(&db, "viewer").has("compliance.catalog.read"));
}

#[test]
fn a_right_taken_away_is_not_handed_on_but_a_role_can_be_restored() {
    let db = open();
    let all = shown(&db, "admin", "second").unwrap().0.from_role;
    let all: Vec<&str> = all.iter().map(|p| &p["compliance.".len()..]).collect();
    let limited: Vec<&str> = all
        .iter()
        .copied()
        .filter(|p| !p.starts_with("breaches"))
        .collect();
    change(&db, "admin", "second", &limited).unwrap();

    let grantable = shown(&db, "second", "viewer").unwrap().1;
    assert!(!grantable.iter().any(|p| p.contains("breaches")));
    assert!(matches!(
        change(&db, "second", "viewer", &["breaches.read"]),
        Err(Error::Denied)
    ));

    // Two administrators who limited each other still find a way back.
    change(&db, "second", "admin", &limited).unwrap();
    change(&db, "admin", "second", &all).unwrap();
    assert!(scope(&db, "second").has("compliance.breaches.read"));
    let previous = shown(&db, "second", "admin").unwrap().0;
    store(&db, "second", "admin", &previous, None).unwrap();
    assert_eq!(own_set(&db, "admin"), None);
}

#[test]
fn a_stored_row_never_carries_a_right_of_another_kind() {
    let db = open();
    db.write()
        .unwrap()
        .execute(
            "UPDATE org_memberships SET compliance_permissions_json=
             '[\"org.admin\",\"user.assign_role\",\"compliance.policy.manage\",\"compliance.jobs.read\"]'
             WHERE user_id='viewer'",
            [],
        )
        .unwrap();
    let mut expected = scope(&db, "viewer").permissions;
    assert!(expected.remove("compliance.jobs.read"));
    db.write()
        .unwrap()
        .execute(
            "UPDATE org_memberships SET compliance_permissions_json=NULL WHERE user_id='viewer'",
            [],
        )
        .unwrap();
    assert_eq!(scope(&db, "viewer").permissions, expected);
    assert!(!expected.contains("org.admin"));
}

#[test]
fn the_request_and_the_answer_survive_the_wire() {
    for body in [
        ComplianceAdminPayload::GovernanceRequest {
            org_id: ORG.into(),
            action: DataAction::MemberAccess {
                user_id: "viewer".into(),
            },
        },
        ComplianceAdminPayload::GovernanceRequest {
            org_id: ORG.into(),
            action: DataAction::SetMemberAccess {
                user_id: "viewer".into(),
                previous: MemberRights {
                    role: "org_viewer".into(),
                    from_role: vec![],
                    own: Some(rights(&["catalog.read"])),
                },
                permissions: None,
            },
        },
        ComplianceAdminPayload::GovernanceResponse {
            org_id: ORG.into(),
            result: DataResult::MemberAccess {
                user_id: "viewer".into(),
                organization: "Default".into(),
                rights: MemberRights {
                    role: "dpo".into(),
                    from_role: rights(&["catalog.read"]),
                    own: None,
                },
                grantable: rights(&["catalog.read", "links.read"]),
                editable: true,
            },
        },
    ] {
        let body = MessageBody::ComplianceAdminBody(body);
        let bytes = cbor::encode(&body).unwrap();
        assert_eq!(cbor::decode::<MessageBody>(&bytes).unwrap(), body);
    }
}
