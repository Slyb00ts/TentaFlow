//! Planned reorganizations at the service layer: the state machine, the
//! two-person rule and - the point of `mark_applied_in` - that the state change
//! commits or rolls back together with the operations of the batch it rides on.
//! Running the operations from their wire form belongs to the dispatch layer
//! and is tested there.

use super::batch::{self, Decision, Op};
use super::change_set::{self as cs, ChangeSetError as CE, State};
use super::tests::{add_user, day, Fixture, ORG};
use super::*;

const NO_OPS: &str = "[]";

struct World {
    f: Fixture,
    second: String,
}

fn world() -> World {
    let f = Fixture::new();
    let second = add_user(&f.pool, ORG, "second");
    let w = World { f, second };
    // Two administrators: the author of a plan may not approve it.
    set_admins(&w, &[w.f.actor.as_str(), w.second.as_str()]);
    w
}

fn ctx_as(user: &str) -> WriteCtx<'_> {
    WriteCtx {
        org_id: ORG,
        actor_user_id: user,
        confirm_backdated: false,
    }
}

fn draft(w: &World, name: &str, from: i64) -> cs::ChangeSet {
    cs::save(
        &w.f.pool,
        ORG,
        &w.f.actor,
        None,
        name,
        day(from),
        None,
        NO_OPS,
    )
    .unwrap()
}

fn pending(w: &World, name: &str, from: i64) -> cs::ChangeSet {
    let set = draft(w, name, from);
    cs::submit(&w.f.pool, ORG, &w.f.actor, &set.id).unwrap()
}

fn state_of(w: &World, id: &str) -> State {
    cs::get(&w.f.pool, ORG, id).unwrap().state
}

/// What the dispatcher does on approval: the state change on the batch's own transaction.
fn record(b: &mut batch::Batch<'_, '_>, approver: &str, id: &str) -> Result<()> {
    b.with_transaction(|tx, org| {
        cs::mark_applied_in(tx, org, approver, id, &cs::Undo::default()).map_err(|e| {
            OrgStructureError::InvalidValue {
                field: "change_set",
                reason: e.to_string(),
            }
        })
    })
}

fn new_unit(name: &str, from: i64) -> Op {
    Op::UnitCreate(NewUnit {
        name: name.into(),
        code: None,
        type_id: None,
        parent_unit_id: None,
        color: None,
        short_name: None,
        valid_from: day(from),
        valid_to: None,
    })
}

#[test]
fn nobody_approves_their_own_plan_and_only_a_pending_plan_is_approvable() {
    let w = world();
    let set = pending(&w, "Q4", 30);
    let own = cs::check_approvable(&w.f.pool, ORG, &w.f.actor, &set.id).unwrap_err();
    assert_eq!(own, CE::SelfApproval);
    assert_eq!(state_of(&w, &set.id), State::Pending);
    assert!(cs::check_approvable(&w.f.pool, ORG, &w.second, &set.id).is_ok());

    let unsent = draft(&w, "draft", 30);
    assert_eq!(
        cs::check_approvable(&w.f.pool, ORG, &w.second, &unsent.id)
            .unwrap_err()
            .code(),
        "change_set_state"
    );
    assert_eq!(
        cs::check_approvable(&w.f.pool, ORG, &w.second, "missing")
            .unwrap_err()
            .code(),
        "not_found"
    );
}

/// A plan sent back is its author's draft again and carries the reason until it is changed or sent again.
#[test]
fn another_administrator_sends_a_waiting_plan_back_with_the_reason() {
    let w = world();
    let set = pending(&w, "Q1", 30);
    let reject = |actor: &str, why: &str| cs::reject(&w.f.pool, ORG, actor, &set.id, why);
    assert_eq!(reject(&w.f.actor, "nie").unwrap_err(), CE::SelfApproval);
    assert!(reject(&w.second, "  ").is_err());
    let back = reject(&w.second, " Brakuje zespołu ").unwrap();
    assert_eq!(back.state, State::Draft);
    assert_eq!(back.reject_reason.as_deref(), Some("Brakuje zespołu"));
    assert_eq!(back.approver_user_id.as_deref(), Some(w.second.as_str()));
    assert!(matches!(
        reject(&w.second, "jeszcze raz").unwrap_err(),
        CE::State { .. }
    ));
    let again = cs::submit(&w.f.pool, ORG, &w.f.actor, &set.id).unwrap();
    assert_eq!((again.reject_reason, again.approver_user_id), (None, None));
}

#[test]
fn the_author_cannot_record_the_approval_even_inside_a_batch() {
    let w = world();
    let set = pending(&w, "Q4", 30);
    batch::run(&w.f.pool, &w.f.ctx(), true, |b| {
        let error = record(b, &w.f.actor, &set.id).unwrap_err();
        assert!(error.to_string().contains("cannot approve"), "{error}");
        Ok(Decision {
            value: (),
            keep: false,
            summary: serde_json::json!({}),
        })
    })
    .unwrap();
    assert_eq!(state_of(&w, &set.id), State::Pending);
}

fn set_admins(w: &World, admins: &[&str]) {
    let conn = w.f.pool.write().unwrap();
    let admin_role: String = conn
        .query_row(
            "SELECT role_id FROM roles WHERE name = 'org_admin'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let plain_role: String = conn
        .query_row(
            "SELECT role_id FROM roles WHERE permissions_json NOT LIKE '%org.admin%' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute("UPDATE org_memberships SET role_id = ?1", [&plain_role])
        .unwrap();
    // The bootstrap account cannot be demoted, so it is deactivated.
    conn.execute(
        "UPDATE user_accounts SET is_active = 0 WHERE id = '00000000-0000-4000-8000-000000000002'",
        [],
    )
    .unwrap();
    for user in admins {
        conn.execute(
            "UPDATE org_memberships SET role_id = ?1 WHERE user_id = ?2",
            [&admin_role, &user.to_string()],
        )
        .unwrap();
    }
}

// ---------------------------------------------------------------------------
// Two nodes approving the same plan, and the take-back that already happened
// ---------------------------------------------------------------------------

/// The same structure on a fresh node, made with ids that follow from `scope`
/// alone, so two nodes that start from it start from identical rows.
fn node_with_base() -> World {
    let w = world();
    batch::run(&w.f.pool, &w.f.ctx(), true, |b| {
        b.scope_ids(Some("base:0".into()));
        let unit = match b.apply(&new_unit("Board", 0), false).unwrap() {
            batch::OpValue::Unit(unit) => unit,
            other => panic!("{other:?}"),
        };
        b.scope_ids(Some("base:1".into()));
        let _ = b
            .apply(
                &Op::PositionCreate(NewPosition {
                    unit_id: unit.unit_id.clone(),
                    name: "CEO".into(),
                    code: None,
                    role_id: None,
                    is_manager: None,
                    is_staff: false,
                    parent_position_id: None,
                    valid_from: day(0),
                    valid_to: None,
                }),
                false,
            )
            .unwrap();
        Ok(Decision {
            value: (),
            keep: true,
            summary: serde_json::json!({}),
        })
    })
    .unwrap();
    w
}

/// What the dispatcher does on approval: the plan's operations on one batch, ids scoped to the plan and
/// the operation, the approval recorded with what it changed.
fn approve_plan(w: &World, approver: &str, set_id: &str, scope: Option<&str>) {
    batch::run(&w.f.pool, &ctx_as(approver), true, |b| {
        let before = b
            .with_transaction(|tx, org| {
                cs::snapshot_in(tx, org).map_err(|e| OrgStructureError::Db(e.to_string()))
            })
            .unwrap();
        let ids = |index: usize| scope.map(|plan| format!("{plan}:{index}"));
        b.scope_ids(ids(0));
        let unit = match b.apply(&new_unit("Quality", 30), true).unwrap() {
            batch::OpValue::Unit(unit) => unit,
            other => panic!("{other:?}"),
        };
        b.scope_ids(ids(1));
        b.apply(
            &Op::PositionCreate(NewPosition {
                unit_id: unit.unit_id.clone(),
                name: "Inspector".into(),
                code: None,
                role_id: None,
                is_manager: None,
                is_staff: false,
                parent_position_id: None,
                valid_from: day(30),
                valid_to: None,
            }),
            true,
        )
        .unwrap();
        b.scope_ids(ids(2));
        b.apply(
            &Op::ExternalPersonCreate(NewExternalPerson {
                display_name: "Jan".into(),
                email: None,
                note: None,
            }),
            true,
        )
        .unwrap();
        b.scope_ids(None);
        b.with_transaction(|tx, org| {
            let now = cs::snapshot_in(tx, org).map_err(|e| OrgStructureError::Db(e.to_string()))?;
            cs::mark_applied_in(tx, org, approver, set_id, &cs::undo_between(&before, &now))
                .map_err(|e| OrgStructureError::InvalidValue {
                    field: "change_set",
                    reason: e.to_string(),
                })
        })
        .unwrap();
        Ok(Decision {
            value: (),
            keep: true,
            summary: serde_json::json!({}),
        })
    })
    .unwrap();
}

fn rows_of(w: &World) -> cs::Snapshot {
    let mut conn = w.f.pool.write().unwrap();
    let tx = conn.transaction().unwrap();
    cs::snapshot_in(&tx, ORG).unwrap()
}

#[test]
fn two_nodes_approving_the_same_plan_at_once_make_the_same_rows() {
    let (a, b) = (node_with_base(), node_with_base());
    assert_eq!(
        rows_of(&a),
        rows_of(&b),
        "both nodes start from the same rows"
    );
    let (set_a, set_b) = (pending(&a, "Q4", 30), pending(&b, "Q4", 30));
    approve_plan(&a, &a.second, &set_a.id, Some("plan-7"));
    approve_plan(&b, &b.second, &set_b.id, Some("plan-7"));
    let (rows_a, rows_b) = (rows_of(&a), rows_of(&b));
    assert_eq!(rows_a, rows_b);
    assert_eq!(rows_a["org_units"].len(), 2);
    assert_eq!(rows_a["org_positions"].len(), 2);
    assert_eq!(rows_a["org_external_persons"].len(), 1);
}
