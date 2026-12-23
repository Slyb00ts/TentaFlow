// ===== File: scheduler/tests.rs - what a schedule starts, when, where and with whose rights =====

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use rusqlite::params;
use serde_json::json;

use super::action::FlowAction;
use super::store::{self, SYSTEM};
use super::*;
use crate::processes::runtime::test_support::Fixture;

const HERE: &str = "node-here";
const THERE: &str = "node-there";

/// Status and error of every run, the oldest first, once none of them works.
fn settled(db: &DbPool, job: &str) -> Vec<(String, Option<String>)> {
    for _ in 0..400 {
        std::thread::sleep(Duration::from_millis(25));
        let runs = store::runs(db, job, 50).unwrap();
        if !runs.is_empty() && runs.iter().all(|run| run.finished_at.is_some()) {
            return runs
                .into_iter()
                .rev()
                .map(|run| (run.status, run.error))
                .collect();
        }
    }
    panic!("a run does not end");
}

fn statuses(db: &DbPool, job: &str) -> Vec<String> {
    settled(db, job).into_iter().map(|run| run.0).collect()
}

/// Moves the planned start of a schedule to yesterday.
fn make_due(db: &DbPool, job: &str) {
    let conn = db.write().unwrap();
    let yesterday = (Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    conn.execute(
        "UPDATE scheduled_jobs SET next_run_at = ?1 WHERE id = ?2",
        params![yesterday, job],
    )
    .unwrap();
}

// ----- flows -----

fn flow(fixture: &Fixture, id: &str) {
    let result = json!({"id": "r", "type": "flow_result", "config": {}});
    flow_ending_with(fixture, id, result);
}

fn flow_ending_with(fixture: &Fixture, id: &str, last: Value) {
    let graph = json!({
        "nodes": [{"id": "t", "type": "trigger", "config": {}}, &last],
        "edges": [{"from": "t", "to": last["id"], "from_port": "text", "to_port": "in"}]
    });
    let made = repository::create_flow(
        &fixture.db,
        &crate::db::models::FlowParams {
            name: "Raport dobowy",
            description: None,
            is_default: false,
            service_type: None,
            flow_json: &graph.to_string(),
            status: "active",
            published_model_name: None,
            actor_user_id: Some(&fixture.owner.user_id),
        },
    )
    .unwrap();
    let conn = fixture.db.write().unwrap();
    conn.execute("UPDATE flows SET id = ?1 WHERE id = ?2", [id, &made])
        .unwrap();
}

fn right(fixture: &Fixture, flow: &str, level: &str) {
    let user = &fixture.owner.user_id;
    repository::resource_permissions::set(&fixture.db, "flow", flow, "user", user, level).unwrap();
}

fn on(fixture: &Fixture, node: &str) -> Scheduler {
    let flows = fixture.dispatcher().clone();
    Scheduler::new(fixture.db.clone(), node.into(), None, Some(flows))
}

fn daily(flow: &str) -> UpsertJobRequest {
    UpsertJobRequest {
        id: None,
        name: "Raport dobowy".into(),
        enabled: true,
        target_type: FlowAction::KIND.into(),
        target_addon_id: String::new(),
        target_action_id: flow.into(),
        payload_json: r#"{"oddzial":"SOR"}"#.into(),
        schedule_kind: "cron".into(),
        schedule_expr: "0 7 * * *".into(),
        timezone: "Europe/Warsaw".into(),
        max_runtime_seconds: None,
        take_over: false,
        org_id: None,
    }
}

fn executions(fixture: &Fixture) -> i64 {
    let conn = fixture.db.read().unwrap();
    conn.query_row("SELECT COUNT(*) FROM flow_executions", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flow_runs_only_while_its_author_has_the_right() {
    let fixture = Fixture::new();
    let (scheduler, author) = (on(&fixture, HERE), fixture.owner.user_id.clone());
    flow(&fixture, "raport");
    right(&fixture, "raport", "deny");
    let refused = scheduler.save(daily("raport"), &author).unwrap_err();
    assert_eq!(refused.to_string(), "scheduler.no_right");

    right(&fixture, "raport", "allow");
    let job = scheduler.save(daily("raport"), &author).unwrap().id;
    let ok = ("success".to_string(), None);
    make_due(&fixture.db, &job);
    scheduler.tick().unwrap();
    assert_eq!(settled(&fixture.db, &job), [ok.clone()]);
    assert_eq!(executions(&fixture), 1);
    // The blocks of the run ask for the rights of its actor.
    let conn = fixture.db.read().unwrap();
    let sql = "SELECT origin || ' ' || actor_kind || ' ' || actor_user_id FROM flow_executions";
    let ran: String = conn.query_row(sql, [], |row| row.get(0)).unwrap();
    assert_eq!(ran, format!("scheduler user {author}"));
    drop(conn);

    let refused = |code: &str| ("failed".to_string(), Some(format!("scheduler.{code}")));
    right(&fixture, "raport", "deny");
    make_due(&fixture.db, &job);
    scheduler.tick().unwrap();
    let after = [ok.clone(), refused("no_right")];
    assert_eq!(settled(&fixture.db, &job), after);

    let conn = fixture.db.write().unwrap();
    conn.execute("UPDATE flows SET status = 'draft'", [])
        .unwrap();
    drop(conn);
    make_due(&fixture.db, &job);
    scheduler.tick().unwrap();
    let after = [ok, refused("no_right"), refused("flow_off")];
    assert_eq!(settled(&fixture.db, &job), after);
    assert_eq!(executions(&fixture), 1);
}

/// Regression: the list of runs showed the text of the engine, in English and
/// with the type of the block for its name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_run_names_its_block_and_a_reason_the_console_knows() {
    let fixture = Fixture::new();
    let scheduler = on(&fixture, HERE);
    let call = json!({
        "id": "s", "type": "external_service", "label": "Pobierz listę",
        "config": {"service_id": "nieznana", "method": "GET", "path": "/lista"}
    });
    flow_ending_with(&fixture, "raport", call);
    right(&fixture, "raport", "allow");
    let author = &fixture.owner.user_id;
    let job = scheduler.save(daily("raport"), author).unwrap().id;
    scheduler.run_now(&job, author).unwrap();
    settled(&fixture.db, &job);

    let run = scheduler.runs(&job, 1).unwrap().remove(0);
    let error = run.error.unwrap();
    // The block of this fixture has no database to read its service from.
    assert!(error.starts_with("external_service.unavailable: "), "{error}");
    let result: Value = serde_json::from_str(&run.result_json.unwrap()).unwrap();
    let step = json!({"label": "Pobierz listę", "kind": "external_service"});
    assert_eq!(result, json!({ "failed_step": step }));
}

/// What the newest change of a schedule on `from` brings to `to`.
fn replicate(from: &Fixture, to: &Fixture) {
    let conn = from.db.read().unwrap();
    let capture: String = conn
        .query_row(
            "SELECT capture_id FROM __tentaflow_core_sync_captures \
             WHERE resource_type = 'core.scheduled_job' ORDER BY rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let capture = crate::sync::core_capture::load_core_write_capture(&conn, &capture)
        .unwrap()
        .unwrap();
    let crate::sync::ledger::FieldValue::String(row) = &capture.changed_fields["row_json"] else {
        panic!("{:?}", capture.changed_fields);
    };
    let row: ScheduledJob = serde_json::from_str(row).unwrap();
    assert_eq!(row.next_run_at, None, "the next start is not replicated");
    repository::with_writer_tx(&to.db, |tx| store::apply_tx(tx, &row)).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_known_to_two_servers_starts_on_one() {
    let (here, there) = (Fixture::new(), Fixture::new());
    for fixture in [&here, &there] {
        flow(fixture, "raport");
        right(fixture, "raport", "allow");
    }
    let (first, second) = (on(&here, HERE), on(&there, THERE));
    let job = first.save(daily("raport"), &here.owner.user_id).unwrap().id;
    replicate(&here, &there);

    second.tick().unwrap();
    let seen = second.list(str::to_string).unwrap().remove(0);
    assert_eq!((seen.runs_here, seen.node_name.as_str()), (false, HERE));
    assert_eq!(seen.job.next_run_at, None);
    let refused = second.run_now(&job, &there.owner.user_id).unwrap_err();
    assert_eq!(refused.to_string(), "scheduler.other_server");

    // Taken over there, it stops here.
    make_due(&here.db, &job);
    let taken = UpsertJobRequest {
        id: Some(job.clone()),
        take_over: true,
        ..daily("raport")
    };
    let saved = second.save(taken, &there.owner.user_id).unwrap();
    assert!(saved.next_run_at.is_some());
    replicate(&there, &here);
    first.tick().unwrap();
    assert!(store::runs(&here.db, &job, 5).unwrap().is_empty());
    make_due(&there.db, &job);
    second.tick().unwrap();
    assert_eq!(statuses(&there.db, &job), ["success"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_one_time_schedule_is_over_with_its_start() {
    let fixture = Fixture::new();
    flow(&fixture, "raport");
    right(&fixture, "raport", "allow");
    let (scheduler, author) = (on(&fixture, HERE), fixture.owner.user_id.clone());
    let once = |at: DateTime<Utc>| UpsertJobRequest {
        schedule_kind: "once".into(),
        schedule_expr: at.to_rfc3339(),
        ..daily("raport")
    };
    let refused = scheduler.save(once(Utc::now()), &author).unwrap_err();
    assert_eq!(refused.to_string(), "scheduler.past");
    let soon = Utc::now() + chrono::Duration::hours(1);
    let job = scheduler.save(once(soon), &author).unwrap().id;
    make_due(&fixture.db, &job);
    scheduler.tick().unwrap();
    scheduler.tick().unwrap();
    assert_eq!(statuses(&fixture.db, &job), ["success"]);
    let job = store::get(&fixture.db, &job).unwrap().unwrap();
    assert_eq!((job.enabled, job.next_run_at), (false, None));
}

#[test]
fn a_schedule_that_could_not_work_is_refused() {
    let fixture = Fixture::new();
    flow(&fixture, "raport");
    right(&fixture, "raport", "allow");
    let (scheduler, author) = (on(&fixture, HERE), fixture.owner.user_id.clone());
    let refusal = |change: &dyn Fn(&mut UpsertJobRequest)| {
        let mut request = daily("raport");
        change(&mut request);
        scheduler.save(request, &author).unwrap_err().to_string()
    };
    assert_eq!(refusal(&|job| job.name = " ".into()), "scheduler.name");
    assert_eq!(
        refusal(&|job| job.payload_json = "{".into()),
        "scheduler.input"
    );
    assert_eq!(
        refusal(&|job| job.schedule_expr = "0 25 * * *".into()),
        "scheduler.rule"
    );
    assert_eq!(
        refusal(&|job| job.timezone = "Mars/Olympus".into()),
        "scheduler.rule"
    );
    assert_eq!(
        refusal(&|job| job.target_type = "rocket".into()),
        "scheduler.action"
    );
    assert_eq!(
        refusal(&|job| job.target_action_id = "nie-ma".into()),
        "scheduler.flow_gone"
    );
    assert_eq!(
        refusal(&|job| job.id = Some("nie-ma".into())),
        "scheduler.missing"
    );
    let addon = |payload: &'static str| {
        refusal(&move |job| {
            job.target_type = AddonAction::KIND.into();
            job.payload_json = payload.into();
        })
    };
    assert_eq!(addon("[]"), "scheduler.input");
    assert_eq!(addon("{}"), "scheduler.action");
    assert!(store::list(&fixture.db).unwrap().is_empty());
}

// ----- addon actions -----

#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod addons {
    use super::*;

    fn in_runtime(addon_id: &str, body: impl FnOnce(DbPool, Arc<AddonManager>, Scheduler)) {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _runtime = runtime.enter();
            let (db, manager) = crate::addon::deadline_fixture::manager(addon_id);
            let manager = Arc::new(manager);
            let scheduler = Scheduler::new(db.clone(), HERE.into(), Some(manager.clone()), None);
            body(db, manager, scheduler);
        });
    }

    /// A job of `org_id` (none: the default org) at 7:00 in New York that calls
    /// `action` of the slow fixture as the system.
    fn insert_job(db: &DbPool, addon_id: &str, action: &str, org_id: Option<&str>) -> String {
        let job = ScheduledJob {
            id: uuid::Uuid::new_v4().to_string(),
            name: "job".into(),
            enabled: true,
            target_type: AddonAction::KIND.into(),
            target_addon_id: addon_id.into(),
            target_action_id: action.into(),
            payload_json: "{}".into(),
            schedule_kind: "cron".into(),
            schedule_expr: "0 7 * * *".into(),
            timezone: "America/New_York".into(),
            created_by_user_id: Some(SYSTEM.into()),
            org_id: org_id.map(str::to_string),
            ..blank()
        };
        store::save(db, job, HERE, SYSTEM).unwrap().id
    }

    fn orgs(manager: &AddonManager, addon_id: &str) -> Vec<(String, String)> {
        let mut orgs = crate::addon::deadline_fixture::pooled_orgs(manager, addon_id);
        orgs.sort_by(|a, b| a.1.cmp(&b.1));
        orgs
    }

    /// Regression (round 5): a job of org B beside org A's running addon
    /// was refused, or pre-started into org A's pool. It runs on a worker of
    /// org B (whose org keys every store it touches); org A's worker is the
    /// same one, untouched.
    #[test]
    fn a_job_of_another_org_runs_in_its_own_org() {
        in_runtime("sched-org", |db, manager, scheduler| {
            let started = manager
                .start_addon("sched-org", None, Some("org-a".into()))
                .expect("org A runs");
            let job = insert_job(&db, "sched-org", "ui.main.quick", Some("org-b"));
            scheduler.run_now(&job, SYSTEM).unwrap();
            assert_eq!(settled(&db, &job), [("success".to_string(), None)]);
            let orgs = orgs(&manager, "sched-org");
            assert_eq!(orgs.len(), 2, "{orgs:?}");
            assert_eq!(orgs[0], (started, "org-a".to_owned()));
            assert_eq!(orgs[1].1, "org-b");
        });
    }

    /// Regression (round 5): a worker built on demand made the addon look
    /// running, so a later job was not started and then refused. With a cap
    /// of 1 and that worker idle, a job of another org runs, on a worker of
    /// its own that took the idle one's place.
    #[test]
    fn a_job_runs_after_an_on_demand_worker_went_idle() {
        in_runtime("sched-idle", |db, manager, scheduler| {
            crate::addon::deadline_fixture::set_cap(&db, "sched-idle", 1);
            manager
                .call_tool_system(
                    "sched-idle",
                    "ui.main.quick",
                    json!({}),
                    crate::services::org::DEFAULT_ORG_ID,
                )
                .expect("an on-demand worker");
            let job = insert_job(&db, "sched-idle", "ui.main.quick", Some("org-b"));
            scheduler.run_now(&job, SYSTEM).unwrap();
            assert_eq!(settled(&db, &job), [("success".to_string(), None)]);
            let orgs: Vec<String> = orgs(&manager, "sched-idle")
                .into_iter()
                .map(|(_, org)| org)
                .collect();
            assert_eq!(orgs, ["org-b"], "the job's worker is pooled within the cap");
        });
    }

    #[test]
    fn a_daily_job_keeps_the_hour_of_its_time_zone() {
        in_runtime("sched-zone", |db, _, scheduler| {
            let job = insert_job(&db, "sched-zone", "ui.main.quick", None);
            make_due(&db, &job);
            scheduler.tick().unwrap();
            assert_eq!(statuses(&db, &job), ["success"]);
            let next = store::get(&db, &job).unwrap().unwrap().next_run_at.unwrap();
            let next = DateTime::parse_from_rfc3339(&next).unwrap();
            assert_eq!(next.with_timezone(&chrono_tz::America::New_York).hour(), 7);
        });
    }

    #[test]
    fn a_run_cut_off_by_a_restart_does_not_block_its_job() {
        in_runtime("sched-restart", |db, _, scheduler| {
            let job = insert_job(&db, "sched-restart", "ui.main.quick", None);
            store::take_by_hand(&db, &job).unwrap().unwrap();
            store::close_interrupted(&db).unwrap();
            make_due(&db, &job);
            scheduler.tick().unwrap();
            assert_eq!(statuses(&db, &job), ["success", "interrupted"]);
        });
    }

    #[test]
    fn a_start_is_skipped_only_while_another_run_works() {
        in_runtime("sched-long", |db, _, scheduler| {
            let job = insert_job(&db, "sched-long", "ui.main.Y", None);
            make_due(&db, &job);
            scheduler.tick().unwrap();
            // Its own run is no reason to skip a start.
            scheduler.tick().unwrap();
            assert_eq!(store::runs(&db, &job, 5).unwrap().len(), 1);
            make_due(&db, &job);
            scheduler.tick().unwrap();
            let runs = statuses(&db, &job);
            assert_eq!(runs.iter().filter(|run| *run == "skipped").count(), 1);
            assert_eq!(runs.iter().filter(|run| *run == "success").count(), 1);
        });
    }
}
