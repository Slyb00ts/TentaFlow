// ============ File: tests/org_handover_test.rs ============
//
// The handover of everything a person holds ("Do przekazania") against a real
// organization database and REAL Project Studio databases (a registry plus one
// project.db per project): the three reasons and who may ask for them, the
// suggestions, the one-transaction structure part, the resumable Project Studio
// part (a failing step is recorded and finished by `retry`), the audit entry
// that carries a digest of the note and not the note, and the return of an
// absence handover on its return day (`run_due` takes the day, so the test
// runs it for a day that has not come yet).

use std::collections::HashSet;
use std::sync::{Arc, Once};

use chrono::{Days, NaiveDate};
use tentaflow_core::addon::event_bus::EventBus;
use tentaflow_core::addon::event_publish;
use tentaflow_core::dispatch::org_structure::org_structure_dispatch;
use tentaflow_core::dispatch::state::AppState;
use tentaflow_core::dispatch::HandlerContext;
use tentaflow_core::project_studio::{db as ps_db, project_db, repository, runs, tasks};
use tentaflow_core::services::org::{self, DEFAULT_ORG_ID};
use tentaflow_core::services::org_structure as svc;
use tentaflow_core::services::org_structure::handover;
use tentaflow_core::services::rbac::OrgContext;
use tentaflow_protocol::org_structure::OrgStructurePayload as P;
use tentaflow_protocol::org_structure_handover::{
    OrgHandoverCategory as Cat, OrgHandoverChoice, OrgHandoverItem, OrgHandoverItemResult,
    OrgHandoverReason as Reason,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode, SessionAuth};

static PROJECT_STUDIO: Once = Once::new();

fn project_studio() {
    PROJECT_STUDIO.call_once(|| {
        let dir = tempfile::tempdir().expect("tempdir");
        ps_db::init(&dir.path().join("projects.db")).expect("project studio registry");
        // The registry and every project database live as long as the test binary.
        std::mem::forget(dir);
    });
}

fn event_bus() -> Arc<EventBus> {
    if let Some(bus) = event_publish::global() {
        return bus;
    }
    event_publish::init_global(Arc::new(EventBus::new()));
    event_publish::global().expect("bus installed")
}

struct World {
    state: Arc<AppState>,
    admin: String,
    boss: String,
    leaver: String,
    peer: String,
    today: NaiveDate,
    leaver_assignment: String,
}

fn add_user(state: &AppState, member: bool, name: &str) -> String {
    let id = tentaflow_core::db::repository::create_user_account(
        &state.db,
        name,
        "hash",
        name,
        &format!("{name}@example.test"),
    )
    .unwrap();
    if member {
        let role_id: String = state
            .db
            .read()
            .unwrap()
            .query_row("SELECT role_id FROM roles LIMIT 1", [], |r| r.get(0))
            .unwrap();
        org::add_membership(&state.db, DEFAULT_ORG_ID, &id, &role_id, "test").unwrap();
    }
    id
}

fn plus(day: NaiveDate, n: u64) -> NaiveDate {
    day + Days::new(n)
}

fn s(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

fn world() -> World {
    event_bus();
    project_studio();
    let state = AppState::for_test();
    let admin = add_user(&state, true, "ho-admin");
    let boss = add_user(&state, true, "ho-boss");
    let leaver = add_user(&state, true, "ho-leaver");
    let peer = add_user(&state, true, "ho-peer");
    let deputy_head = add_user(&state, true, "ho-deputy-head");
    let pool = &state.db;
    let today = svc::org_today(pool, DEFAULT_ORG_ID).unwrap();
    let from = today.checked_sub_days(Days::new(60)).unwrap();
    let ctx = svc::WriteCtx {
        org_id: DEFAULT_ORG_ID,
        actor_user_id: &admin,
        confirm_backdated: true,
    };
    let unit = svc::create_unit(
        pool,
        &ctx,
        &svc::NewUnit {
            name: "IT".into(),
            code: None,
            type_id: None,
            parent_unit_id: None,
            color: None,
            short_name: None,
            valid_from: from,
            valid_to: None,
        },
    )
    .unwrap()
    .value
    .unit_id;
    let position = |name: &str, parent: Option<&str>| {
        svc::create_position(
            pool,
            &ctx,
            &svc::NewPosition {
                unit_id: unit.clone(),
                name: name.into(),
                code: None,
                role_id: None,
                is_manager: None,
                is_staff: false,
                parent_position_id: parent.map(str::to_string),
                valid_from: from,
                valid_to: None,
            },
        )
        .unwrap()
        .value
        .position_id
    };
    let boss_position = position("Kierownik", None);
    let leaver_position = position("Programista", Some(&boss_position));
    let peer_position = position("Analityk", Some(&boss_position));
    let deputy_position = position("Zastepca", Some(&boss_position));
    svc::set_head(pool, &ctx, &unit, Some(&boss_position), from).unwrap();
    svc::set_deputy_heads(
        pool,
        &ctx,
        &unit,
        std::slice::from_ref(&deputy_position),
        from,
    )
    .unwrap();
    let mut leaver_assignment = String::new();
    for (user, position_id) in [
        (&boss, &boss_position),
        (&leaver, &leaver_position),
        (&peer, &peer_position),
        (&deputy_head, &deputy_position),
    ] {
        let a = svc::assign(
            pool,
            &ctx,
            &svc::NewAssignment {
                position_id: position_id.clone(),
                subject: svc::Subject::User(user.clone()),
                kind: svc::AssignmentType::Permanent,
                share: 1.0,
                is_primary: None,
                valid_from: from,
                valid_to: None,
            },
        )
        .unwrap()
        .value;
        if user == &leaver {
            leaver_assignment = a.id;
        }
    }
    World {
        state,
        admin,
        boss,
        leaver,
        peer,
        today,
        leaver_assignment,
    }
}

fn ctx(w: &World, user: &str, admin: bool) -> HandlerContext {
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
            permissions: if admin {
                HashSet::from(["org.admin".to_string()])
            } else {
                HashSet::new()
            },
        }),
    }
}

async fn run(ctx: &HandlerContext, payload: P) -> Result<P, ProtocolError> {
    match org_structure_dispatch(&MessageBody::OrgStructureBody(payload), ctx).await? {
        MessageBody::OrgStructureBody(p) => Ok(p),
        other => panic!("expected an OrgStructureBody answer, got {other:?}"),
    }
}

struct Listing {
    groups: Vec<(Cat, Vec<OrgHandoverItem>)>,
}

async fn list(
    ctx: &HandlerContext,
    user: &str,
    reason: Reason,
    project: Option<&str>,
    date: Option<String>,
) -> Result<Listing, ProtocolError> {
    match run(
        ctx,
        P::HandoverListRequest {
            user_id: user.to_string(),
            reason,
            project_id: project.map(str::to_string),
            date,
            return_date: None,
        },
    )
    .await?
    {
        P::HandoverListResponse { groups, .. } => Ok(Listing {
            groups: groups.into_iter().map(|g| (g.category, g.items)).collect(),
        }),
        other => panic!("expected a listing, got {other:?}"),
    }
}

impl Listing {
    fn items(&self, category: Cat) -> &[OrgHandoverItem] {
        self.groups
            .iter()
            .find(|(c, _)| *c == category)
            .map_or(&[][..], |(_, items)| items.as_slice())
    }

    fn titled(&self, category: Cat, part: &str) -> &OrgHandoverItem {
        self.items(category)
            .iter()
            .find(|i| i.title.contains(part))
            .unwrap_or_else(|| panic!("no {category:?} item with {part:?} in {:?}", self.groups))
    }
}

#[derive(Debug)]
struct Applied {
    ok: bool,
    handover_id: Option<String>,
    items: Vec<OrgHandoverItemResult>,
}

impl Applied {
    fn status_of(&self, part: &str) -> (&str, Option<&str>) {
        let item = self
            .items
            .iter()
            .find(|i| i.title.contains(part) || i.key.contains(part))
            .unwrap_or_else(|| panic!("no result for {part:?} in {:?}", self.items));
        (item.status.as_str(), item.reason.as_deref())
    }
}

fn choice(item: &OrgHandoverItem, taker: Option<&str>) -> OrgHandoverChoice {
    OrgHandoverChoice {
        key: item.key.clone(),
        taker_user_id: taker.map(str::to_string),
        share: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply(
    ctx: &HandlerContext,
    user: &str,
    reason: Reason,
    project: Option<&str>,
    date: Option<String>,
    return_date: Option<String>,
    note: &str,
    items: Vec<OrgHandoverChoice>,
) -> Result<Applied, ProtocolError> {
    match run(
        ctx,
        P::HandoverApplyRequest {
            user_id: user.to_string(),
            reason,
            project_id: project.map(str::to_string),
            date,
            return_date,
            note: note.to_string(),
            items,
        },
    )
    .await?
    {
        P::HandoverApplyResponse {
            ok,
            handover_id,
            items,
            ..
        } => Ok(Applied {
            ok,
            handover_id,
            items,
        }),
        other => panic!("expected an apply answer, got {other:?}"),
    }
}

/// A project with real rows: the owner and members, and the tasks and a test
/// run item of the person handing over.
struct Project {
    id: String,
    task_a: String,
    item: String,
}

fn project(w: &World, name: &str, owner: &str, members: &[(&str, &str)], holder: &str) -> Project {
    let id = uuid::Uuid::new_v4().to_string();
    let dir = tempfile::tempdir().expect("project dir");
    let path = dir.path().to_path_buf();
    std::mem::forget(dir);
    repository::create_project(
        &id,
        DEFAULT_ORG_ID,
        &format!("{name}-{}", &id[..6]),
        "",
        "custom",
        "[\"knowledge\",\"tasks\",\"tests\"]",
        owner,
        &path.to_string_lossy(),
        "",
        None,
        false,
        false,
        false,
        &members
            .iter()
            .filter(|(user, _)| *user != owner)
            .map(
                |(user, functions)| tentaflow_core::project_studio::models::MemberInput {
                    user_id: user.to_string(),
                    functions: if *functions == "administrator" {
                        vec!["pm".to_string()]
                    } else {
                        functions.split(',').map(str::to_string).collect()
                    },
                    project_admin: *functions == "administrator",
                    expires_at: None,
                },
            )
            .collect::<Vec<_>>(),
    )
    .expect("create project");
    let _ = w;
    let pool = project_db::open(&id).expect("project db");
    let task = |title: &str, status: &str, assignee: &str| {
        tasks::create_task(
            &pool,
            &tasks::TaskInput {
                task_type: "technical",
                title,
                description_md: "",
                severity: "",
                priority: "medium",
                status,
                assigned_to: assignee,
                due_date: "",
                links_json: "[]",
                attachments_json: "[]",
                parent_task_id: None,
            },
            owner,
        )
        .expect("task")
        .task_id
    };
    let task_a = task("Import OPC", "in_progress", holder);
    task("Nakladka Gora", "todo", holder);
    task("Zrobione dawno", "done", holder);
    let item = uuid::Uuid::new_v4().to_string();
    {
        let conn = pool.write().unwrap();
        conn.execute(
            "INSERT INTO test_runs (run_id, run_no, name, assignment_mode, status, created_by) \
             VALUES ('run-1', 1, 'Regresja', 'single', 'running', ?1)",
            [owner],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO test_run_items (item_id, run_id, case_id, case_title, case_version, \
                position, assigned_to, status) VALUES (?1, 'run-1', 'c-1', 'Logowanie', 1, 0, ?2, 'pending')",
            [&item, holder],
        )
        .unwrap();
    }
    Project { id, task_a, item }
}

fn assignee_of(project: &str, task_id: &str) -> String {
    let pool = project_db::open(project).unwrap();
    tasks::get_task(&pool, task_id)
        .unwrap()
        .unwrap()
        .assigned_to
}

fn item_assignee(project: &str, item_id: &str) -> String {
    let pool = project_db::open(project).unwrap();
    runs::get_run_item(&pool, item_id)
        .unwrap()
        .unwrap()
        .assigned_to
}

// =============================================================================
// Departure
// =============================================================================

#[tokio::test]
async fn a_refused_seat_leaves_the_structure_and_everything_else_untouched() {
    let w = world();
    let p = project(
        &w,
        "atomic",
        &w.boss,
        &[
            (&w.boss, "owner"),
            (&w.leaver, "developer,tester"),
            (&w.peer, "developer,tester"),
        ],
        &w.leaver,
    );
    let admin = ctx(&w, &w.admin, true);
    // A departure dated in the past needs a confirmation the handover does not give: the seat is refused.
    let past = s(w.today.checked_sub_days(Days::new(3)).unwrap());
    let listing = list(
        &admin,
        &w.leaver,
        Reason::Departure,
        None,
        Some(past.clone()),
    )
    .await
    .unwrap();
    let position = listing.titled(Cat::Position, "Programista");
    let task = listing.titled(Cat::Task, "Import OPC");
    let answer = apply(
        &admin,
        &w.leaver,
        Reason::Departure,
        None,
        Some(past),
        None,
        "n",
        vec![choice(position, Some(&w.peer)), choice(task, Some(&w.peer))],
    )
    .await
    .unwrap();
    assert!(!answer.ok);
    assert!(answer.handover_id.is_some(), "the attempt is recorded");
    assert_eq!(
        answer.status_of("Programista"),
        ("failed", Some("backdated_confirmation_required"))
    );
    assert_eq!(
        answer.status_of("Import OPC"),
        ("not_started", Some("org_failed"))
    );
    assert_eq!(assignee_of(&p.id, &p.task_a), w.leaver);
    let snapshot =
        svc::query::Snapshot::load(&w.state.db.read().unwrap(), DEFAULT_ORG_ID, w.today).unwrap();
    assert!(
        snapshot
            .assignments_of(&w.leaver)
            .any(|a| a.id == w.leaver_assignment),
        "the seat is still held"
    );

    // The record kept what failed and what never started: the work is not lost in between.
    let records = handover::records(
        &w.state.db,
        DEFAULT_ORG_ID,
        &handover::Actor {
            user_id: &w.admin,
            is_admin: true,
        },
        &w.leaver,
    )
    .unwrap();
    let statuses: Vec<(&str, &str)> = records[0]
        .items
        .iter()
        .map(|i| (i.title.as_str(), i.status.as_str()))
        .collect();
    assert!(
        statuses
            .iter()
            .any(|(t, st)| t.contains("Programista") && *st == "failed"),
        "{statuses:?}"
    );
    assert!(
        statuses
            .iter()
            .any(|(t, st)| t.contains("Import OPC") && *st == "pending"),
        "{statuses:?}"
    );
}

/// Nothing of a planned departure happens before its day, and until then it can be taken back whole.
#[tokio::test]
async fn a_planned_departure_waits_for_its_day_and_can_be_cancelled_before_it() {
    let w = world();
    let p = project(
        &w,
        "planned",
        &w.boss,
        &[
            (&w.boss, "owner"),
            (&w.leaver, "developer,tester"),
            (&w.peer, "developer,tester"),
        ],
        &w.leaver,
    );
    let admin = ctx(&w, &w.admin, true);
    let first_day_without = plus(w.today, 10);
    let holds = |day: NaiveDate| {
        svc::query::Snapshot::load(&w.state.db.read().unwrap(), DEFAULT_ORG_ID, day)
            .unwrap()
            .assignments_of(&w.leaver)
            .count()
    };
    let plan = || async {
        let listing = list(
            &admin,
            &w.leaver,
            Reason::Departure,
            None,
            Some(s(first_day_without)),
        )
        .await
        .unwrap();
        let items = vec![
            choice(listing.titled(Cat::Position, "Programista"), Some(&w.peer)),
            choice(listing.titled(Cat::Task, "Import OPC"), Some(&w.peer)),
        ];
        let answer = apply(
            &admin,
            &w.leaver,
            Reason::Departure,
            None,
            Some(s(first_day_without)),
            None,
            "leaves",
            items,
        )
        .await
        .unwrap();
        assert!(answer.ok, "{:?}", answer.items);
        answer.handover_id.expect("recorded")
    };
    let before = holds(first_day_without);

    let cancelled = plan().await;
    assert_eq!(
        holds(w.today),
        before,
        "the person keeps everything until the day"
    );
    assert_eq!(holds(first_day_without), 0);
    assert_eq!(assignee_of(&p.id, &p.task_a), w.leaver);
    run(
        &admin,
        P::HandoverCancelRequest {
            handover_id: cancelled,
        },
    )
    .await
    .unwrap();
    assert_eq!(holds(first_day_without), before, "the seat is theirs again");
    handover::run_due(&w.state.db, DEFAULT_ORG_ID, first_day_without).unwrap();
    assert_eq!(
        assignee_of(&p.id, &p.task_a),
        w.leaver,
        "a cancelled departure moves nothing"
    );

    plan().await;
    handover::run_due(&w.state.db, DEFAULT_ORG_ID, first_day_without).unwrap();
    assert_eq!(assignee_of(&p.id, &p.task_a), w.peer);
}

// =============================================================================
// An absence handover is limited to what the asker may see in Project Studio
// =============================================================================

fn add_to_project(project: &str, owner: &str, user: &str) {
    repository::add_members(
        project,
        &[tentaflow_core::project_studio::models::MemberInput {
            user_id: user.to_string(),
            functions: vec!["developer".to_string(), "tester".to_string()],
            project_admin: false,
            expires_at: None,
        }],
        owner,
    )
    .expect("add member");
}

#[tokio::test]
async fn a_manager_outside_the_project_neither_sees_nor_moves_the_work_of_an_absence() {
    let w = world();
    // The leaver's manager (boss) is NOT a member of this project.
    let p = project(
        &w,
        "closed",
        &w.peer,
        &[(&w.peer, "owner"), (&w.leaver, "developer,tester")],
        &w.leaver,
    );
    let me = ctx(&w, &w.leaver, false);
    let boss = ctx(&w, &w.boss, false);
    let admin = ctx(&w, &w.admin, true);
    let back = plus(w.today, 7);

    let own = list(&me, &w.leaver, Reason::Absence, None, None)
        .await
        .unwrap();
    assert_eq!(own.items(Cat::Task).len(), 2);
    assert_eq!(own.items(Cat::TestItem).len(), 1);
    for asker in [&boss, &admin] {
        let seen = list(asker, &w.leaver, Reason::Absence, None, None).await;
        match seen {
            Ok(listing) => assert!(
                listing.groups.is_empty(),
                "work of a project the asker cannot see was listed: {:?}",
                listing.groups
            ),
            // An administrator hands over an absence on the same footing as a manager.
            Err(e) => assert_eq!(e.code, ProtocolErrorCode::PolicyDenied),
        }
    }

    // Knowing the keys does not help: they are not held as far as the asker is concerned.
    let all_keys: Vec<OrgHandoverChoice> = own
        .items(Cat::Task)
        .iter()
        .chain(own.items(Cat::TestItem))
        .map(|item| choice(item, Some(&w.peer)))
        .collect();
    let attempt = apply(
        &boss,
        &w.leaver,
        Reason::Absence,
        None,
        None,
        Some(s(back)),
        "takeover",
        all_keys,
    )
    .await
    .unwrap();
    assert!(!attempt.ok, "{attempt:?}");
    assert!(attempt.handover_id.is_none());
    assert_eq!(assignee_of(&p.id, &p.task_a), w.leaver);
    assert_eq!(item_assignee(&p.id, &p.item), w.leaver);

    // As a member of the project the manager sees the work.
    add_to_project(&p.id, &w.peer, &w.boss);
    let seen = list(&boss, &w.leaver, Reason::Absence, None, None)
        .await
        .unwrap();
    assert_eq!(seen.items(Cat::Task).len(), 2);

    // The person hands over their own work; who may read the record follows the same rule.
    let done = apply(
        &me,
        &w.leaver,
        Reason::Absence,
        None,
        None,
        Some(s(back)),
        "vacation",
        own.items(Cat::Task)
            .iter()
            .map(|item| choice(item, Some(&w.peer)))
            .collect(),
    )
    .await
    .unwrap();
    assert!(done.ok, "{:?}", done.items);
    let records_for = |user: &str, is_admin: bool| {
        handover::records(
            &w.state.db,
            DEFAULT_ORG_ID,
            &handover::Actor {
                user_id: user,
                is_admin,
            },
            &w.leaver,
        )
        .unwrap()
    };
    assert_eq!(records_for(&w.leaver, false).len(), 1);
    assert_eq!(records_for(&w.boss, false)[0].items.len(), 2);
    repository::remove_member(&p.id, &w.boss).expect("remove member");
    assert!(
        records_for(&w.boss, false).is_empty(),
        "a manager who cannot see the project does not read the record of its work"
    );
    assert!(records_for(&w.admin, true).is_empty());
}
