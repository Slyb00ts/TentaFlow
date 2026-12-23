// ============ File: tests/org_structure_dispatch_test.rs ============
//
// The org-structure binary RPC (`dispatch::org_structure::org_structure_dispatch`)
// against a real database: an administrator can make every write, a plain
// member is refused every one with PolicyDenied, someone outside the
// organization gets NotFound for reads AND writes, another organization's ids
// are never confirmed, every write leaves an audit row on an intact chain and
// publishes an `org.*` event carrying ids only.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{Days, NaiveDate};
use tentaflow_core::addon::event_bus::EventBus;
use tentaflow_core::addon::event_publish;
use tentaflow_core::dispatch::org_structure::org_structure_dispatch;
use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::HandlerContext;
use tentaflow_core::services::org::{self, DEFAULT_ORG_ID};
use tentaflow_core::services::rbac::OrgContext;
use tentaflow_protocol::org_structure::{
    OrgAssignmentType, OrgDirection, OrgFileFormat, OrgImportMode, OrgImportResolution,
    OrgLineKind, OrgOrderKind, OrgSeatScope, OrgStructurePayload as P, OrgSubject, OrgTarget,
    OrgWarning, OrgWriteResult,
};
use tentaflow_protocol::{MessageBody, ProtocolErrorCode, SessionAuth};

fn event_bus() -> Arc<EventBus> {
    // The global handle is first-caller-wins, so every test in this binary
    // reads the same bus; each one filters by ids only it created.
    if let Some(bus) = event_publish::global() {
        return bus;
    }
    event_publish::init_global(Arc::new(EventBus::new()));
    event_publish::global().expect("bus installed")
}

struct World {
    state: Arc<AppState>,
    admin: String,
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
    event_bus();
    let state = AppState::for_test();
    let admin = add_user(&state, Some(DEFAULT_ORG_ID), "org-admin");
    let member = add_user(&state, Some(DEFAULT_ORG_ID), "org-member");
    World {
        state,
        admin,
        member,
    }
}

fn ctx(state: &Arc<AppState>, org_id: &str, user_id: &str, permissions: &[&str]) -> HandlerContext {
    HandlerContext {
        session: SessionAuth::UserSession {
            user_id: [7u8; 16],
            role: Some("user".to_string()),
        },
        correlation_id: 1,
        connection_id: 0,
        resume_secret: None,
        state: state.clone(),
        origin: tentaflow_core::dispatch::RequestOrigin::Local,
        org_context: Some(OrgContext {
            user_id: user_id.to_string(),
            org_id: org_id.to_string(),
            role_id: "role-test".to_string(),
            permissions: permissions
                .iter()
                .map(|p| p.to_string())
                .collect::<HashSet<_>>(),
        }),
    }
}

fn admin_ctx(w: &World) -> HandlerContext {
    ctx(&w.state, DEFAULT_ORG_ID, &w.admin, &["org.admin"])
}

fn member_ctx(w: &World) -> HandlerContext {
    ctx(&w.state, DEFAULT_ORG_ID, &w.member, &[])
}

async fn run(ctx: &HandlerContext, payload: P) -> Result<P, tentaflow_protocol::ProtocolError> {
    match org_structure_dispatch(&MessageBody::OrgStructureBody(payload), ctx).await? {
        MessageBody::OrgStructureBody(p) => Ok(p),
        other => panic!("expected an OrgStructureBody answer, got {other:?}"),
    }
}

/// A write that must succeed: returns its result and warnings.
async fn write_ok(ctx: &HandlerContext, payload: P) -> (OrgWriteResult, Vec<OrgWarning>) {
    let label = format!("{payload:?}");
    match run(ctx, payload)
        .await
        .unwrap_or_else(|e| panic!("{label} refused: {e:?}"))
    {
        P::WriteResponse {
            ok: true,
            result: Some(result),
            warnings,
            ..
        } => (result, warnings),
        other => panic!("{label} did not succeed: {other:?}"),
    }
}

/// A write the rules refuse: returns the typed error code.
async fn write_refused(ctx: &HandlerContext, payload: P) -> String {
    match run(ctx, payload)
        .await
        .expect("a rule refusal is an answer, not a protocol error")
    {
        P::WriteResponse {
            ok: false,
            error: Some(error),
            result: None,
            ..
        } => error.code,
        other => panic!("expected a typed refusal, got {other:?}"),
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

fn unit_id(result: &OrgWriteResult) -> String {
    match result {
        OrgWriteResult::Unit(u) => u.unit_id.clone(),
        other => panic!("expected a unit, got {other:?}"),
    }
}

fn position_id(result: &OrgWriteResult) -> String {
    match result {
        OrgWriteResult::Position(p) => p.position_id.clone(),
        other => panic!("expected a position, got {other:?}"),
    }
}

fn unit_create(name: &str, parent: Option<&str>, from: String, confirm: bool) -> P {
    P::UnitCreateRequest {
        name: name.to_string(),
        code: None,
        type_id: None,
        parent_unit_id: parent.map(str::to_string),
        color: None,
        short_name: None,
        valid_from: from,
        valid_to: None,
        confirm_backdated: confirm,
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
        confirm_backdated: false,
    }
}

fn assign(position: &str, subject: OrgSubject, share: f64, from: String) -> P {
    P::AssignRequest {
        position_id: position.to_string(),
        subject,
        assignment_type: OrgAssignmentType::Permanent,
        share,
        is_primary: None,
        valid_from: from,
        valid_to: None,
        confirm_backdated: false,
    }
}

const FILE: &str = "kod jednostki;nazwa jednostki;kod stanowiska;stanowisko;kierownik jednostki;login/e-mail osoby\n\
IT;Dział IT;IT-1;Dyrektor;tak;org-admin\n\
IT;;IT-2;Analityk;;org-member\n";

fn import_dry_run(file: &str, resolutions: Vec<OrgImportResolution>) -> P {
    P::ImportDryRunRequest {
        format: OrgFileFormat::Csv,
        bytes: file.as_bytes().to_vec(),
        mode: OrgImportMode::Upsert,
        as_of: None,
        resolutions,
    }
}

/// One request of every write variant, aimed at ids that need not exist:
/// authorization is decided before any of them is looked at.
fn every_write() -> Vec<P> {
    let d = day(3);
    vec![
        // A deputy or an absence is the covered person's own arrangement, so only creating one for somebody
        // else is refused to a plain member here; changing and ending rows are tested with real rows.
        P::DeputySetRequest {
            user_id: "u".into(),
            deputy_user_id: "v".into(),
            scope: "all".into(),
            valid_from: d.clone(),
            valid_to: None,
            confirm_backdated: false,
        },
        P::UnitTypeCreateRequest {
            name: "x".into(),
            color: None,
            icon: None,
        },
        P::UnitTypeUpdateRequest {
            id: "t".into(),
            name: Some("y".into()),
            color: None,
            icon: None,
            clear: vec![],
        },
        P::UnitTypeDeleteRequest { id: "t".into() },
        unit_create("x", None, d.clone(), false),
        P::UnitUpdateRequest {
            unit_id: "u".into(),
            name: Some("y".into()),
            code: None,
            type_id: None,
            color: None,
            short_name: None,
            clear: vec![],
            from: d.clone(),
            confirm_backdated: false,
        },
        P::UnitMoveRequest {
            unit_id: "u".into(),
            new_parent_unit_id: None,
            from: d.clone(),
            confirm_backdated: false,
        },
        P::UnitEndRequest {
            unit_id: "u".into(),
            from: d.clone(),
            confirm_backdated: false,
        },
        P::HeadSetRequest {
            unit_id: "u".into(),
            head_position_id: None,
            from: d.clone(),
            confirm_backdated: false,
        },
        P::DeputyHeadsSetRequest {
            unit_id: "u".into(),
            position_ids: vec![],
            from: d.clone(),
            confirm_backdated: false,
        },
        position_create("u", "x", None, d.clone()),
        P::PositionUpdateRequest {
            position_id: "p".into(),
            name: Some("y".into()),
            code: None,
            role_id: None,
            is_manager: None,
            is_staff: None,
            clear: vec![],
            from: d.clone(),
            confirm_backdated: false,
        },
        P::PositionMoveRequest {
            position_id: "p".into(),
            new_parent_position_id: None,
            from: d.clone(),
            confirm_backdated: false,
        },
        P::PositionEndRequest {
            position_id: "p".into(),
            from: d.clone(),
            confirm_backdated: false,
        },
        P::ReportingLineSetRequest {
            position_id: "p".into(),
            parent_position_id: "q".into(),
            kind: OrgLineKind::Primary,
            priority: 0,
            valid_from: d.clone(),
            valid_to: None,
            confirm_backdated: false,
        },
        P::ExternalPersonCreateRequest {
            display_name: "x".into(),
            email: None,
            note: None,
        },
        assign("p", OrgSubject::User("u".into()), 1.0, d.clone()),
        P::AssignmentUpdateRequest {
            assignment_id: "a".into(),
            assignment_type: None,
            share: Some(0.5),
            is_primary: None,
            from: d.clone(),
            confirm_backdated: false,
        },
        P::AssignmentEndRequest {
            assignment_id: "a".into(),
            from: d.clone(),
            confirm_backdated: false,
        },
        P::PositionTransferRequest {
            position_id: "p".into(),
            unit_id: "u".into(),
            from: d.clone(),
            confirm_backdated: false,
        },
        P::FunctionalLineEndRequest {
            position_id: "p".into(),
            parent_position_id: "q".into(),
            from: d,
            confirm_backdated: false,
        },
        P::OrderSetRequest {
            kind: OrgOrderKind::Unit,
            ids: vec!["u".into()],
        },
        P::DraftGetRequest {},
        P::DraftSaveRequest {
            payload: Some("{}".into()),
        },
        // A photo is the person's own; somebody else's is an administrator's to change.
        P::PhotoSetRequest {
            subject: OrgSubject::User("u".into()),
            image: None,
        },
        P::HandoverCancelRequest {
            handover_id: "h".into(),
        },
        P::HandoverPendingRequest {},
        P::TimezoneSetRequest {
            timezone: "Europe/Warsaw".into(),
        },
        P::RecomputeRequest {},
        // What a file would change is an administrator's: its errors quote logins.
        import_dry_run(FILE, vec![]),
    ]
}

fn every_read() -> Vec<P> {
    vec![
        P::StructureRequest { at: None },
        P::ReportsChainRequest {
            target: OrgTarget::User("u".into()),
            direction: OrgDirection::Up,
            seat_scope: OrgSeatScope::Primary,
            at: None,
        },
        P::SubordinatesRequest {
            target: OrgTarget::Position("p".into()),
            transitive: true,
            seat_scope: OrgSeatScope::Primary,
            at: None,
        },
        P::ManagerRequest {
            user_id: "u".into(),
            at: None,
        },
        P::AssignmentRequest {
            user_id: "u".into(),
            at: None,
        },
        P::IntegrityReportRequest { at: None },
        P::ExportRequest {
            format: OrgFileFormat::Csv,
            at: None,
            unit_id: None,
        },
        P::CoverRequest {
            user_id: None,
            at: None,
            include_past: false,
        },
        P::AvailabilityRequest { at: None },
        P::EscalationChainRequest {
            user_id: "u".into(),
            scope: None,
            at: None,
        },
        P::IsAvailableRequest {
            user_id: "u".into(),
            at: None,
        },
        P::CanViewPersonDataRequest {
            viewer_user_id: None,
            subject_user_id: "u".into(),
            kind: "absence_dates".into(),
            at: None,
        },
        P::VisibilityRequest {
            user_id: None,
            at: None,
        },
        P::WhoSeesRequest {
            subject_user_id: None,
            at: None,
        },
    ]
}

fn expect_code(
    result: Result<P, tentaflow_protocol::ProtocolError>,
    code: ProtocolErrorCode,
    what: &str,
) {
    match result {
        Err(e) => assert_eq!(e.code, code, "{what}: {e:?}"),
        Ok(answer) => panic!("{what} was answered: {answer:?}"),
    }
}

#[tokio::test]
async fn a_plain_member_may_read_and_is_refused_every_write() {
    let w = world();
    let member = member_ctx(&w);

    for read in every_read() {
        let label = format!("{read:?}");
        match run(&member, read).await {
            Ok(_) => {}
            // The ids are dummies: an unknown one is NotFound, never a permission problem.
            Err(e) => assert_eq!(e.code, ProtocolErrorCode::NotFound, "{label}: {e:?}"),
        }
    }
    for write in every_write() {
        let label = format!("{write:?}");
        expect_code(
            run(&member, write).await,
            ProtocolErrorCode::PolicyDenied,
            &label,
        );
    }

    let rows: i64 = w
        .state
        .db
        .read()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM org_units", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0, "a refused write changed nothing");
}

#[tokio::test]
async fn another_organizations_ids_are_neither_readable_nor_confirmed() {
    let w = world();
    let admin = admin_ctx(&w);
    let (unit, _) = write_ok(&admin, unit_create("Tajna", None, day(2), false)).await;
    let (secret, _) = write_ok(
        &admin,
        position_create(&unit_id(&unit), "Szef", None, day(2)),
    )
    .await;
    let secret = position_id(&secret);

    let other =
        org::create_organization(&w.state.db, "Other", "other", None, None, None, None).unwrap();
    let other_admin_id = add_user(&w.state, Some(&other.org_id), "other-admin");
    let other_admin = ctx(&w.state, &other.org_id, &other_admin_id, &["org.admin"]);

    match run(&other_admin, P::StructureRequest { at: Some(day(3)) })
        .await
        .unwrap()
    {
        P::StructureResponse { view, .. } => {
            assert!(
                view.units.is_empty() && view.positions.is_empty(),
                "no leakage into the other organization"
            );
        }
        other => panic!("{other:?}"),
    }
    expect_code(
        run(
            &other_admin,
            P::SubordinatesRequest {
                target: OrgTarget::Position(secret.clone()),
                transitive: true,
                seat_scope: OrgSeatScope::Primary,
                at: Some(day(3)),
            },
        )
        .await,
        ProtocolErrorCode::NotFound,
        "reading below a position of another organization",
    );
    // A write that names the other organization's id is refused exactly like a missing one.
    let code = write_refused(
        &other_admin,
        position_create(&unit_id(&unit), "Podrzędny", None, day(2)),
    )
    .await;
    assert_eq!(
        code, "not_found",
        "the answer does not confirm that the id exists elsewhere"
    );
    let code = write_refused(
        &other_admin,
        P::PositionMoveRequest {
            position_id: secret,
            new_parent_position_id: None,
            from: day(3),
            confirm_backdated: false,
        },
    )
    .await;
    assert_eq!(code, "not_found");
}

// ---------------------------------------------------------------------------
// Batch of edits
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Deputies, absences, escalation and visibility (WP9)
// ---------------------------------------------------------------------------

/// Board { Boss (admin) }, Team { Worker (member) -> Boss, Peer -> Boss }.
async fn team(w: &World) {
    let admin = admin_ctx(w);
    let peer = add_user(&w.state, Some(DEFAULT_ORG_ID), "org-peer");
    let (unit, _) = write_ok(&admin, unit_create("Zespół", None, day(1), false)).await;
    let unit = unit_id(&unit);
    let (boss, _) = write_ok(&admin, position_create(&unit, "Szef", None, day(1))).await;
    let boss = position_id(&boss);
    let (worker, _) = write_ok(
        &admin,
        position_create(&unit, "Analityk", Some(&boss), day(1)),
    )
    .await;
    let worker = position_id(&worker);
    let (peer_position, _) = write_ok(
        &admin,
        position_create(&unit, "Kolega", Some(&boss), day(1)),
    )
    .await;
    let peer_position = position_id(&peer_position);
    for (position, user) in [
        (&boss, &w.admin),
        (&worker, &w.member),
        (&peer_position, &peer),
    ] {
        write_ok(
            &admin,
            assign(position, OrgSubject::User(user.clone()), 1.0, day(1)),
        )
        .await;
    }
    // The helper hands every account the first role there is, which may carry org.admin; the visibility
    // answers ask the permission matrix about people other than the caller, so these two must not.
    w.state
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE org_memberships SET role_id = \
             (SELECT role_id FROM roles WHERE role_id <> 'role-org-admin' LIMIT 1) \
             WHERE org_id = ?1 AND user_id IN (?2, ?3)",
            [DEFAULT_ORG_ID, &w.member, &peer],
        )
        .unwrap();
}

fn absence_add(user: Option<&str>, from: String, to: Option<String>, reason: Option<&str>) -> P {
    P::AbsenceAddRequest {
        user_id: user.map(str::to_string),
        valid_from: from,
        valid_to: to,
        kind: tentaflow_protocol::org_structure_cover::OrgAbsenceKind::Leave,
        reason: reason.map(str::to_string),
        confirm_backdated: false,
    }
}

#[tokio::test]
async fn an_absence_has_no_reason_a_client_that_sends_one_is_told_and_nothing_is_stored_or_published(
) {
    let w = world();
    team(&w).await;
    let member = member_ctx(&w);
    assert_eq!(
        write_refused(
            &member,
            absence_add(None, day(20), Some(day(21)), Some("secret-reason-xyz")),
        )
        .await,
        "invalid_value"
    );
    // A blank reason is the same as none; and an old client clearing a reason is told it is gone.
    write_ok(
        &member,
        absence_add(None, day(20), Some(day(21)), Some("  ")),
    )
    .await;
    let events = event_bus().recent_events(4096);
    assert!(
        events
            .iter()
            .all(|e| !e.payload.to_string().contains("secret-reason-xyz")),
        "no event carries the reason"
    );
    let stored: i64 = w
        .state
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM org_absences WHERE user_id = ?1",
            [&w.member],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, 1, "only the request without a reason was stored");
}

// ---------------------------------------------------------------------------
// Past days and other days: what a member may read
// ---------------------------------------------------------------------------
