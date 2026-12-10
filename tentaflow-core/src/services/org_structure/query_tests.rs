//! Queries, projection and the nightly decision, on real databases.

use super::tests::{add_user, day, Fixture, ORG};
use super::*;
use crate::db::repository as repo_db;
use crate::db::DbPool;

/// A member who is not an organization admin, so the permission checks have to
/// decide from the structure alone.
fn person(f: &Fixture, name: &str) -> String {
    let id = add_user(&f.pool, ORG, name);
    f.pool
        .write()
        .unwrap()
        .execute(
            "UPDATE org_memberships SET role_id = \
             (SELECT role_id FROM roles WHERE role_id <> 'role-org-admin' LIMIT 1) \
             WHERE org_id = ?1 AND user_id = ?2",
            [ORG, &id],
        )
        .unwrap();
    id
}

fn profile_of(pool: &DbPool, user: &str) -> Option<(String, Option<String>, bool)> {
    pool.read()
        .unwrap()
        .query_row(
            "SELECT department_id, manager_user_id, is_department_manager \
             FROM sync_user_org_profiles WHERE org_id = ?1 AND user_id = ?2",
            [ORG, user],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()
}

fn allowed(f: &Fixture, user: &str, scope: &str, department: Option<&str>, subject: &str) -> bool {
    let resource = format!("{scope}-{}-{subject}", department.unwrap_or("none"));
    repo_db::upsert_sync_resource_acl(
        &f.pool,
        ORG,
        "test-addon",
        "doc",
        &resource,
        None,
        Some(subject),
        department,
        None,
        scope,
    )
    .unwrap();
    repo_db::can_user_access_sync_resource(
        &f.pool,
        user,
        ORG,
        "test-addon",
        "doc",
        &resource,
        "read",
    )
    .unwrap()
    .allowed
}

fn line(position: &Position, parent: &Position, kind: LineKind) -> NewLine {
    NewLine {
        position_id: position.position_id.clone(),
        parent_position_id: parent.position_id.clone(),
        kind,
        priority: 0,
        valid_from: day(0),
        valid_to: None,
    }
}

/// Board { CEO(alice) <- Assistant(staff, dave), CFO(bob) }, Finance { Analyst(carol) -> CFO,
/// Vacant analyst -> CFO }, plus a functional line Analyst -> CEO.
struct Company {
    board: Unit,
    finance: Unit,
    ceo: Position,
    analyst: Position,
    alice: String,
    bob: String,
    carol: String,
}

fn company(f: &Fixture) -> Company {
    let alice = person(f, "alice");
    let bob = person(f, "bob");
    let carol = person(f, "carol");
    let dave = person(f, "dave");
    let board = f.unit("Board", None);
    let finance = f.unit("Finance", Some(&board.unit_id));
    let ceo = f.position(&board, "CEO", None);
    let assistant = f.position_with(&board, "Assistant", Some(&ceo), true);
    let cfo = f.position(&finance, "CFO", Some(&ceo));
    let analyst = f.position(&finance, "Analyst", Some(&cfo));
    f.position(&finance, "Analyst 2", Some(&cfo));
    set_head(
        &f.pool,
        &f.ctx(),
        &board.unit_id,
        Some(&ceo.position_id),
        day(0),
    )
    .unwrap();
    set_head(
        &f.pool,
        &f.ctx(),
        &finance.unit_id,
        Some(&cfo.position_id),
        day(0),
    )
    .unwrap();
    f.assign_user(&ceo, &alice, 1.0, None).unwrap();
    f.assign_user(&cfo, &bob, 1.0, None).unwrap();
    f.assign_user(&analyst, &carol, 1.0, None).unwrap();
    f.assign_user(&assistant, &dave, 1.0, None).unwrap();
    set_reporting_line(
        &f.pool,
        &f.ctx(),
        &line(&analyst, &ceo, LineKind::Functional),
    )
    .unwrap();
    Company {
        board,
        finance,
        ceo,
        analyst,
        alice,
        bob,
        carol,
    }
}

#[test]
fn permission_checks_follow_the_structure_after_each_write() {
    let f = Fixture::new();
    let c = company(&f);
    let eve = person(&f, "eve");

    // Manager subtree: the CEO reaches the analyst through the CFO, the CFO does
    // not reach the CEO, someone outside the structure reaches nobody.
    assert!(allowed(&f, &c.alice, "manager_subtree", None, &c.carol));
    assert!(allowed(&f, &c.bob, "manager_subtree", None, &c.carol));
    assert!(!allowed(&f, &c.bob, "manager_subtree", None, &c.alice));
    assert!(!allowed(&f, &eve, "manager_subtree", None, &c.carol));
    // Department scope reads the unit of the primary position.
    assert!(allowed(
        &f,
        &c.carol,
        "department",
        Some(&c.finance.unit_id),
        &c.bob
    ));
    assert!(!allowed(
        &f,
        &c.carol,
        "department",
        Some(&c.board.unit_id),
        &c.bob
    ));
    assert!(!allowed(
        &f,
        &eve,
        "department",
        Some(&c.finance.unit_id),
        &c.bob
    ));

    // The analyst moves directly under the CEO: the CFO stops managing her.
    move_position(
        &f.pool,
        &f.ctx(),
        &c.analyst.position_id,
        Some(&c.ceo.position_id),
        day(0),
    )
    .unwrap();
    assert!(!allowed(&f, &c.bob, "manager_subtree", None, &c.carol));
    assert!(allowed(&f, &c.alice, "manager_subtree", None, &c.carol));

    // Ending her assignment removes her from the department too.
    end_tomorrow(&f, &c.carol);
    assert!(!allowed(
        &f,
        &c.carol,
        "department",
        Some(&c.finance.unit_id),
        &c.bob
    ));
    assert_eq!(profile_of(&f.pool, &c.carol), None);
}

/// Ends the assignment tomorrow (one that began today cannot end today: the
/// interval would be empty) and projects that day.
fn end_tomorrow(f: &Fixture, user: &str) {
    end_assignment(&f.pool, &f.ctx(), &get_assignment_id(f, user), day(1)).unwrap();
    projection::recompute_profiles(&f.pool, ORG, None, day(1)).unwrap();
}

fn get_assignment_id(f: &Fixture, user: &str) -> String {
    query::get_assignment(&f.pool, ORG, user, None)
        .unwrap()
        .primary
        .unwrap()
        .id
}

#[test]
fn the_manager_subtree_check_terminates_on_a_replicated_loop() {
    let f = Fixture::new();
    let (a, b, c, outsider) = (
        person(&f, "a"),
        person(&f, "b"),
        person(&f, "c"),
        person(&f, "outsider"),
    );
    // Rows as two nodes may have left them: a -> b -> c -> a, plus c's report.
    for (user, manager) in [(&a, &b), (&b, &c), (&c, &a)] {
        f.pool
            .write()
            .unwrap()
            .execute(
                "INSERT INTO sync_user_org_profiles (org_id, user_id, department_id, manager_user_id) \
                 VALUES (?1, ?2, 'd', ?3)",
                [ORG, user, manager],
            )
            .unwrap();
    }
    assert!(allowed(&f, &a, "manager_subtree", None, &c));
    assert!(allowed(&f, &c, "manager_subtree", None, &b));
    assert!(!allowed(&f, &a, "manager_subtree", None, &outsider));
}
