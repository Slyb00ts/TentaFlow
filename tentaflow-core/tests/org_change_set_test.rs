// ============ File: tests/org_change_set_test.rs ============
//
// History and planned reorganizations over the binary RPC, against a real
// database: a draft is validated by a dry run through the batch machinery, the
// author cannot approve it, a second administrator's approval applies it as
// dated writes in ONE transaction with the state change, a withdrawal leaves
// the live structure alone, a structure that moved on since the draft makes the
// approval fail as a whole, and the history shows every member the structure's
// changes but only an administrator (and the person) the people's.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{Days, NaiveDate};
use tentaflow_core::dispatch::org_structure::org_structure_dispatch;
use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::HandlerContext;
use tentaflow_core::services::org::{self, DEFAULT_ORG_ID};
use tentaflow_core::services::rbac::OrgContext;
use tentaflow_protocol::org_history::{OrgChangeSet, OrgDiffItem};
use tentaflow_protocol::org_structure::{
    OrgAssignmentType, OrgBatchOpResult, OrgFileFormat, OrgStructurePayload as P, OrgStructureView,
    OrgSubject, OrgWriteOp, OrgWriteResult,
};
use tentaflow_protocol::{MessageBody, ProtocolErrorCode, SessionAuth};

struct World {
    state: Arc<AppState>,
    admin: String,
    second: String,
    member: String,
}

fn add_user(state: &AppState, org_id: Option<&str>, name: &str) -> String {
    let id = tentaflow_core::db::repository::create_user_account(
        &state.db,
        name,
        "hash",
        name,
        &format!("{name}@example.test"),
    )
    .unwrap();
    if let Some(org_id) = org_id {
        let role_id: String = state
            .db
            .read()
            .unwrap()
            .query_row("SELECT role_id FROM roles LIMIT 1", [], |r| r.get(0))
            .unwrap();
        org::add_membership(&state.db, org_id, &id, &role_id, "test").unwrap();
    }
    id
}

fn world() -> World {
    let state = AppState::for_test();
    let w = World {
        admin: add_user(&state, Some(DEFAULT_ORG_ID), "first-admin"),
        second: add_user(&state, Some(DEFAULT_ORG_ID), "second-admin"),
        member: add_user(&state, Some(DEFAULT_ORG_ID), "plain-member"),
        state,
    };
    // Two administrators: the author of a plan may not approve it.
    set_admins(&w, &[w.admin.as_str(), w.second.as_str()]);
    w
}

fn ctx_of(w: &World, user: &str, permissions: &[&str]) -> HandlerContext {
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: [7u8; 16],
            role: Some("user".to_string()),
        },
        correlation_id: 1,
        connection_id: 0,
        resume_secret: None,
        state: w.state.clone(),
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: Some(OrgContext {
            user_id: user.to_string(),
            org_id: DEFAULT_ORG_ID.to_string(),
            role_id: "role-test".to_string(),
            permissions: permissions
                .iter()
                .map(|p| p.to_string())
                .collect::<HashSet<_>>(),
        }),
    }
}

fn admin(w: &World) -> HandlerContext {
    ctx_of(w, &w.admin, &["org.admin"])
}

fn second(w: &World) -> HandlerContext {
    ctx_of(w, &w.second, &["org.admin"])
}

fn member(w: &World) -> HandlerContext {
    ctx_of(w, &w.member, &[])
}

async fn run(ctx: &HandlerContext, payload: P) -> Result<P, tentaflow_protocol::ProtocolError> {
    match org_structure_dispatch(&MessageBody::OrgStructureBody(payload), ctx).await? {
        MessageBody::OrgStructureBody(p) => Ok(p),
        other => panic!("expected an OrgStructureBody answer, got {other:?}"),
    }
}

fn day(offset: i64) -> String {
    let today: NaiveDate = chrono::Utc::now().date_naive();
    let shifted = if offset >= 0 {
        today + Days::new(offset as u64)
    } else {
        today - Days::new(offset.unsigned_abs())
    };
    shifted.format("%Y-%m-%d").to_string()
}

// ----- the live structure, built with ordinary writes ------------------------

async fn write(ctx: &HandlerContext, payload: P) -> OrgWriteResult {
    match run(ctx, payload).await.expect("a write is answered") {
        P::WriteResponse {
            ok: true,
            result: Some(result),
            ..
        } => result,
        other => panic!("write did not succeed: {other:?}"),
    }
}

async fn make_unit(ctx: &HandlerContext, name: &str, parent: Option<&str>) -> String {
    match write(ctx, unit_create(name, parent, day(-30))).await {
        OrgWriteResult::Unit(u) => u.unit_id,
        other => panic!("expected a unit, got {other:?}"),
    }
}

async fn make_position(
    ctx: &HandlerContext,
    unit: &str,
    name: &str,
    parent: Option<&str>,
) -> String {
    match write(ctx, position_create(unit, name, parent, day(-30))).await {
        OrgWriteResult::Position(p) => p.position_id,
        other => panic!("expected a position, got {other:?}"),
    }
}

fn unit_create(name: &str, parent: Option<&str>, from: String) -> P {
    P::UnitCreateRequest {
        name: name.to_string(),
        code: None,
        type_id: None,
        parent_unit_id: parent.map(str::to_string),
        color: None,
        valid_from: from,
        valid_to: None,
        confirm_backdated: true,
        short_name: None,
    }
}

fn position_create(unit: &str, name: &str, parent: Option<&str>, from: String) -> P {
    P::PositionCreateRequest {
        unit_id: unit.to_string(),
        name: name.to_string(),
        code: None,
        role_id: None,
        is_manager: None,
        is_staff: false,
        parent_position_id: parent.map(str::to_string),
        valid_from: from,
        valid_to: None,
        confirm_backdated: true,
    }
}

fn op_with(temp: &str, request: P) -> OrgWriteOp {
    OrgWriteOp {
        temp_id: Some(temp.to_string()),
        request,
    }
}

// ----- change sets -----------------------------------------------------------

struct Answer {
    ok: bool,
    code: Option<String>,
    set: Option<OrgChangeSet>,
    results: Vec<OrgBatchOpResult>,
}

async fn change_set(ctx: &HandlerContext, payload: P) -> Answer {
    match run(ctx, payload)
        .await
        .expect("a change set request is answered")
    {
        P::ChangeSetResponse {
            ok,
            error,
            change_set,
            results,
            ..
        } => Answer {
            ok,
            code: error.map(|e| e.code),
            set: change_set,
            results,
        },
        other => panic!("expected a ChangeSetResponse, got {other:?}"),
    }
}

async fn save(
    ctx: &HandlerContext,
    id: Option<&str>,
    effective: i64,
    ops: Vec<OrgWriteOp>,
) -> Answer {
    change_set(
        ctx,
        P::ChangeSetSaveRequest {
            id: id.map(str::to_string),
            name: "Reorganizacja Q4".to_string(),
            effective_date: day(effective),
            ops,
            note: None,
        },
    )
    .await
}

async fn submit(ctx: &HandlerContext, id: &str) -> Answer {
    change_set(ctx, P::ChangeSetSubmitRequest { id: id.to_string() }).await
}

async fn approve(ctx: &HandlerContext, id: &str) -> Answer {
    change_set(ctx, P::ChangeSetApproveRequest { id: id.to_string() }).await
}

async fn state_of(ctx: &HandlerContext, id: &str) -> String {
    change_set(ctx, P::ChangeSetGetRequest { id: id.to_string() })
        .await
        .set
        .expect("the change set exists")
        .state
}

async fn view_on(ctx: &HandlerContext, offset: i64) -> OrgStructureView {
    match run(
        ctx,
        P::StructureRequest {
            at: Some(day(offset)),
        },
    )
    .await
    .unwrap()
    {
        P::StructureResponse { view, .. } => view,
        other => panic!("expected a structure, got {other:?}"),
    }
}

fn unit_names(view: &OrgStructureView) -> Vec<String> {
    let mut names: Vec<String> = view.units.iter().map(|u| u.name.clone()).collect();
    names.sort();
    names
}

/// Board > IT, with a Lead position under a CTO in IT: the live structure a
/// reorganization is planned against. Returns (board, it, cto, lead).
async fn company(ctx: &HandlerContext) -> (String, String, String, String) {
    let board = make_unit(ctx, "Board", None).await;
    let it = make_unit(ctx, "IT", Some(&board)).await;
    let cto = make_position(ctx, &it, "CTO", None).await;
    let lead = make_position(ctx, &it, "Lead", Some(&cto)).await;
    (board, it, cto, lead)
}

/// The plan of the tests: a new unit "Quality" under Board with a Tester in it.
fn quality_ops(board: &str, from: i64) -> Vec<OrgWriteOp> {
    vec![
        op_with(
            "tmp:quality",
            unit_create("Quality", Some(board), day(from)),
        ),
        op_with(
            "tmp:tester",
            position_create("tmp:quality", "Tester", None, day(from)),
        ),
    ]
}

#[tokio::test]
async fn the_author_cannot_approve_and_a_second_administrator_applies_the_plan() {
    let w = world();
    let (a, b) = (admin(&w), second(&w));
    let (board, ..) = company(&a).await;
    let id = save(&a, None, 30, quality_ops(&board, 30))
        .await
        .set
        .unwrap()
        .id;

    // A draft is not approvable.
    assert_eq!(
        approve(&b, &id).await.code.as_deref(),
        Some("change_set_state")
    );
    let submitted = submit(&a, &id).await;
    assert_eq!(submitted.set.unwrap().state, "pending");

    let own = approve(&a, &id).await;
    assert_eq!(own.code.as_deref(), Some("self_approval"));
    assert!(!own.ok);
    assert_eq!(
        state_of(&a, &id).await,
        "pending",
        "the refusal changes nothing"
    );
    assert_eq!(unit_names(&view_on(&a, 30).await), ["Board", "IT"]);

    let approved = approve(&b, &id).await;
    assert!(approved.ok, "{:?} {:?}", approved.code, approved.results);
    let set = approved.set.unwrap();
    assert_eq!(
        (set.state.as_str(), set.approver_user_id.as_deref()),
        ("applied", Some(w.second.as_str()))
    );
    assert_eq!(
        unit_names(&view_on(&a, 30).await),
        ["Board", "IT", "Quality"]
    );
    assert_eq!(
        unit_names(&view_on(&a, 0).await),
        ["Board", "IT"],
        "the change takes effect on its day, not before"
    );

    let again = approve(&b, &id).await;
    assert_eq!(again.code.as_deref(), Some("change_set_state"));
}

// ----- history ---------------------------------------------------------------

async fn diff(ctx: &HandlerContext, from: i64, to: i64) -> (Vec<OrgDiffItem>, bool) {
    match run(
        ctx,
        P::HistoryDiffRequest {
            from: day(from),
            to: day(to),
            unit_id: None,
        },
    )
    .await
    .unwrap()
    {
        P::HistoryDiffResponse {
            items,
            personal_visible,
            ..
        } => (items, personal_visible),
        other => panic!("expected a diff, got {other:?}"),
    }
}

async fn assign_past(ctx: &HandlerContext, position: &str, user: &str, from: i64) {
    write(
        ctx,
        P::AssignRequest {
            position_id: position.to_string(),
            subject: OrgSubject::User(user.to_string()),
            assignment_type: OrgAssignmentType::Permanent,
            share: 1.0,
            is_primary: None,
            valid_from: day(from),
            valid_to: None,
            confirm_backdated: true,
        },
    )
    .await;
}

#[tokio::test]
async fn a_past_day_hides_who_held_what_from_everyone_but_an_administrator_and_the_person() {
    let w = world();
    let (a, m) = (admin(&w), member(&w));
    let (_, _, cto, lead) = company(&a).await;
    assign_past(&a, &cto, &w.admin, -20).await;
    assign_past(&a, &lead, &w.member, -20).await;

    let holders = |view: &OrgStructureView| -> Vec<String> {
        let mut names: Vec<String> = view
            .assignments
            .iter()
            .map(|x| x.display_name.clone())
            .collect();
        names.sort();
        names
    };
    let as_admin = holders(&view_on(&a, -10).await);
    assert!(
        as_admin.iter().all(|n| !n.starts_with("Osoba #")),
        "{as_admin:?}"
    );

    let as_member = view_on(&m, -10).await;
    let names = holders(&as_member);
    assert_eq!(
        names.iter().filter(|n| n.starts_with("Osoba #")).count(),
        1,
        "{names:?}"
    );
    assert_eq!(as_member.positions.len(), 2, "the structure itself is open");
    assert!(
        as_member
            .assignments
            .iter()
            .any(|x| x.subject == OrgSubject::User(w.member.clone())),
        "the member's own seat is theirs"
    );

    // Today is not history.
    assert!(holders(&view_on(&m, 0).await)
        .iter()
        .all(|n| !n.starts_with("Osoba #")));

    // Nor is the diff of two past days.
    let (items, personal) = diff(&m, -10, 0).await;
    assert!(!personal);
    assert!(
        items
            .iter()
            .all(|i| i.entity != "assignment"
                || i.subject == Some(OrgSubject::User(w.member.clone())))
    );

    // A file of a past day lists the people: an administrator's.
    let export_past = run(
        &m,
        P::ExportRequest {
            format: OrgFileFormat::Csv,
            at: Some(day(-10)),
            unit_id: None,
        },
    )
    .await
    .expect_err("refused");
    assert_eq!(export_past.code, ProtocolErrorCode::PolicyDenied);
    assert!(run(
        &m,
        P::ExportRequest {
            format: OrgFileFormat::Csv,
            at: None,
            unit_id: None,
        }
    )
    .await
    .is_ok());
    assert!(run(
        &a,
        P::ExportRequest {
            format: OrgFileFormat::Csv,
            at: Some(day(-10)),
            unit_id: None,
        }
    )
    .await
    .is_ok());
}

/// Sets which members of the organization hold `org.admin` in the database (the contexts
/// of these tests carry their own permissions; the sole-administrator rule reads the roles).
fn set_admins(w: &World, admins: &[&str]) {
    let conn = w.state.db.write().unwrap();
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
    // Everybody else is a plain member; the bootstrap account cannot be demoted, so it is deactivated.
    conn.execute("UPDATE org_memberships SET role_id = ?1", [&plain_role])
        .unwrap();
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
