// ============ File: human_tasks/tests.rs - who gets a task, who may see it, what comes out of it and when it goes higher ============

use serde_json::{json, Value};
use tentaflow_protocol::processes::*;

use super::commands::{assign, list_tasks, release, take};
use super::form::{check_answer, merge, Given, NoDirectory};
use super::resolve::{resolve, Case, OrgDay};
use super::{drain_due, TaskRefusal};
use crate::processes::monitor_tests::{is_not_found, member};
use crate::processes::repository::{self, ProcessActor, ProcessPlanInput};
use crate::processes::runtime::test_support::*;
use crate::services::org_structure as org;

const HOUR_MS: i64 = 3_600_000;
const YEAR_MS: i64 = 366 * 24 * HOUR_MS;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Board { Boss: anna }, Finance { Head: bartek -> Boss; Clerk, role
/// "approver": celina, dawid -> Head; Starter: the fixture's owner -> Head }.
pub(crate) struct Firm {
    pub fixture: Fixture,
    pub admin: ProcessActor,
    pub anna: ProcessActor,
    pub bartek: ProcessActor,
    pub celina: ProcessActor,
    pub dawid: ProcessActor,
    pub board: String,
    pub finance: String,
}

const APPROVER: &str = "role-approver";

impl Firm {
    pub fn new() -> Self {
        let fixture = Fixture::new();
        let [anna, bartek, celina, dawid] = ["anna", "bartek", "celina", "dawid"]
            .map(|name| member(&fixture, name, "role-org-viewer"));
        let admin = member(&fixture, "office", "role-org-admin");
        fixture.db.write().unwrap().execute(
            "INSERT INTO role_catalog(id,org_id,slug,kind) VALUES(?1,?2,'approver','management')",
            [APPROVER, &admin.org_id],
        ).unwrap();
        let day = chrono::Utc::now().date_naive();
        let ctx = org::WriteCtx {
            org_id: &admin.org_id,
            actor_user_id: &admin.user_id,
            confirm_backdated: true,
        };
        let unit = |name: &str, parent: Option<&str>| {
            org::create_unit(&fixture.db, &ctx, &org::NewUnit {
                name: name.into(),
                code: None,
                type_id: None,
                parent_unit_id: parent.map(str::to_string),
                color: None,
                short_name: None,
                valid_from: day,
                valid_to: None,
            }).unwrap().value.unit_id
        };
        let seat = |unit: &str, name: &str, parent: Option<&str>, role: Option<&str>, who: &ProcessActor| {
            let position = org::create_position(&fixture.db, &ctx, &org::NewPosition {
                unit_id: unit.into(),
                name: name.into(),
                code: None,
                role_id: role.map(str::to_string),
                is_manager: None,
                is_staff: false,
                parent_position_id: parent.map(str::to_string),
                valid_from: day,
                valid_to: None,
            }).unwrap().value.position_id;
            org::assign(&fixture.db, &ctx, &org::NewAssignment {
                position_id: position.clone(),
                subject: org::Subject::User(who.user_id.clone()),
                kind: org::AssignmentType::Permanent,
                share: 1.0,
                is_primary: None,
                valid_from: day,
                valid_to: None,
            }).unwrap();
            position
        };
        let board = unit("Board", None);
        let finance = unit("Finance", Some(&board));
        let boss = seat(&board, "Boss", None, None, &anna);
        let head = seat(&finance, "Head", Some(&boss), None, &bartek);
        seat(&finance, "Clerk 1", Some(&head), Some(APPROVER), &celina);
        seat(&finance, "Clerk 2", Some(&head), Some(APPROVER), &dawid);
        seat(&finance, "Starter", Some(&head), None, &fixture.owner);
        org::set_head(&fixture.db, &ctx, &board, Some(&boss), day).unwrap();
        org::set_head(&fixture.db, &ctx, &finance, Some(&head), day).unwrap();
        Self { admin, anna, bartek, celina, dawid, board, finance, fixture }
    }

    fn deputize(&self, person: &ProcessActor, deputy: &ProcessActor) {
        let ctx = org::WriteCtx {
            org_id: &self.admin.org_id,
            actor_user_id: &self.admin.user_id,
            confirm_backdated: true,
        };
        org::set_deputy(&self.fixture.db, &ctx, &org::NewDeputy {
            user_id: person.user_id.clone(),
            deputy_user_id: deputy.user_id.clone(),
            scope: org::availability::DeputyScope::All,
            valid_from: chrono::Utc::now().date_naive(),
            valid_to: None,
        }).unwrap();
    }

    /// Everybody the rule finds, by user id, with the codes of the trace.
    fn found(&self, who: &ProcessTaskWho, variables: Value, away: &[&ProcessActor]) -> (Vec<String>, Vec<String>) {
        let conn = self.fixture.db.read().unwrap();
        let mut day = OrgDay::today(&conn, &self.admin.org_id).unwrap();
        day.avail = day.avail.with_away(away.iter().map(|who| who.user_id.as_str()));
        let case = Case { variables: &variables, starter: &self.fixture.owner.user_id };
        let found = resolve(&day, who, &case);
        (
            found.people.into_iter().map(|person| person.user_id).collect(),
            found.trace.into_iter().map(|reason| reason.code).collect(),
        )
    }

    fn task(&self, instance: &ProcessInstance, who: &ProcessActor) -> anyhow::Result<ProcessUserTask> {
        repository::get_user_task(
            &self.fixture.db, who, &instance.instance_id, &instance.user_tasks[0].user_task_id)
    }

    fn answer(&self, instance: &ProcessInstance, who: &ProcessActor, outputs: Value) -> anyhow::Result<ProcessInstance> {
        repository::complete_user_task(
            &self.fixture.db, who, &stamp("answer"), &instance.instance_id,
            &instance.user_tasks[0].user_task_id, instance.revision, &outputs, None,
            ProcessPlanInput::Canonical, now(),
        ).map(|outcome| outcome.instance)
    }

    fn mine(&self, who: &ProcessActor) -> u32 {
        list_tasks(&self.fixture.db, who, ProcessTaskListScope::Mine, 0, 20, now()).unwrap().1
    }

    fn notices(&self, code: &str) -> Vec<String> {
        let conn = self.fixture.db.read().unwrap();
        let mut statement = conn
            .prepare("SELECT user_id FROM bpmn_task_notices WHERE code=?1 ORDER BY notice_id").unwrap();
        let rows = statement.query_map([code], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }
}

pub(crate) fn code(error: anyhow::Error) -> &'static str {
    error.downcast_ref::<TaskRefusal>().unwrap_or_else(|| panic!("not a coded refusal: {error}")).code
}

fn field(id: &str, kind: ProcessFieldKind, options: &[&str]) -> ProcessFieldSpec {
    ProcessFieldSpec {
        id: id.into(),
        name: id.to_uppercase(),
        kind,
        options: options.iter().map(|option| option.to_string()).collect(),
        unit: None,
        group: None,
        section: None,
    }
}

fn fields() -> Vec<ProcessFieldSpec> {
    use ProcessFieldKind as K;
    vec![
        field("amount", K::Amount, &[]),
        field("day", K::Date, &[]),
        field("risk", K::Choice, &["low", "high"]),
        field("reason", K::Text, &[]),
        field("cost", K::Amount, &[]),
        field("secret", K::Text, &[]),
    ]
}

pub(crate) fn person(who: &ProcessActor) -> ProcessPeopleRule {
    ProcessPeopleRule::Person { user_id: who.user_id.clone() }
}

fn head_of(unit_id: &str) -> ProcessPeopleRule {
    ProcessPeopleRule::UnitHead { unit: ProcessUnitSource::Fixed { unit_id: unit_id.into() } }
}

pub(crate) fn who(rule: ProcessPeopleRule, many: ProcessTaskMany) -> ProcessTaskWho {
    ProcessTaskWho { rule, amount: None, many, agree: ProcessTaskAgree::StrictestWins, not_starter: false }
}

/// Sees the amount; fills in the risk, a cost and, for a high risk, the reason.
fn work(who: ProcessTaskWho) -> ProcessTaskWork {
    let entry = |id: &str, mode, when| ProcessTaskFormField { field_id: id.into(), mode, when };
    let outcome = |id: &str, tone, requires_note| ProcessTaskOutcome {
        id: id.into(), label: id.to_uppercase(), tone, requires_note,
    };
    ProcessTaskWork {
        instructions: "Check the invoice".into(),
        who,
        sees: vec!["amount".into()],
        sections: vec![],
        form: vec![
            entry("risk", ProcessTaskFieldMode::Required, None),
            entry("cost", ProcessTaskFieldMode::Optional, None),
            entry("reason", ProcessTaskFieldMode::RequiredWhen, Some(ProcessTaskFieldWhen {
                field_id: "risk".into(), equals: "high".into(), negate: false,
            })),
            entry("day", ProcessTaskFieldMode::ReadOnly, None),
        ],
        outcomes: vec![
            outcome("approve", ProcessTaskTone::Ok, false),
            outcome("return", ProcessTaskTone::Warn, true),
            outcome("reject", ProcessTaskTone::Bad, false),
        ],
        outcome_variable: "decision".into(),
        due: None,
    }
}

fn model(work: ProcessTaskWork) -> ProcessModel {
    let mut model = user_model(None);
    let ProcessNodeKind::UserTask { output_mapping, work: settings, .. } = &mut model.nodes[1].kind else {
        panic!("the fixture has a user task")
    };
    *output_mapping = ["risk", "cost", "reason"]
        .map(|id| (id.to_string(), format!("outputs.{id}")))
        .into_iter()
        .chain([("decision".to_string(), "outputs.outcome".to_string())])
        .collect();
    *settings = Some(work);
    model.fields = fields();
    model.variables = serde_json::from_value(json!({
        "amount": 1200, "day": "2027-01-15", "secret": "hunter2",
    })).unwrap();
    model
}

#[test]
fn the_amount_picks_the_step_and_a_missing_amount_picks_nobody() {
    let firm = Firm::new();
    let mut who = who(person(&firm.celina), ProcessTaskMany::First);
    who.amount = Some(ProcessTaskAmount {
        field_id: "amount".into(),
        steps: vec![
            ProcessTaskAmountStep { up_to: Some(5000.0), rule: head_of(&firm.finance) },
            ProcessTaskAmountStep { up_to: None, rule: head_of(&firm.board) },
        ],
    });
    assert_eq!(firm.found(&who, json!({"amount": 5000}), &[]).0, [firm.bartek.user_id.clone()]);
    assert_eq!(firm.found(&who, json!({"amount": 5000.01}), &[]).0, [firm.anna.user_id.clone()]);
    for blank in [json!({}), json!({"amount": null}), json!({"amount": "12"})] {
        let (people, trace) = firm.found(&who, blank, &[]);
        assert!(people.is_empty());
        assert_eq!(trace, ["amount_missing"]);
    }
}

#[test]
fn whoever_started_the_case_is_not_chosen_even_as_a_deputy() {
    let firm = Firm::new();
    firm.deputize(&firm.bartek, &firm.fixture.owner);
    let mut who = who(head_of(&firm.finance), ProcessTaskMany::First);
    let away = [&firm.bartek];
    assert_eq!(firm.found(&who, json!({}), &away).0, [firm.fixture.owner.user_id.clone()]);
    who.not_starter = true;
    assert_eq!(firm.found(&who, json!({}), &away).0, [firm.anna.user_id.clone()]);
}

#[test]
fn a_person_of_a_task_sees_its_fields_only_and_nobody_else_may_answer() {
    let firm = Firm::new();
    let instance = start_model(&firm.fixture, &model(work(who(person(&firm.celina), ProcessTaskMany::First))));
    let approve = json!({"outcome": "approve", "risk": "low"});

    let task = firm.task(&instance, &firm.celina).unwrap();
    let shown = task.work.as_ref().unwrap();
    assert!(task.can_complete && shown.can_take);
    assert_eq!(shown.sees.iter().map(|seen| (seen.field.id.as_str(), &seen.value)).collect::<Vec<_>>(),
        [("amount", &json!(1200))]);
    let case = repository::get_instance(&firm.fixture.db, &firm.celina, &instance.instance_id, None).unwrap();
    assert!(case.variables_redacted);
    assert_eq!(case.can_send_message, Some(false));
    let history = repository::list_events(&firm.fixture.db, &firm.celina, &instance.instance_id, 0, 50).unwrap();
    let scope = repository::get_scope(&firm.fixture.db, &firm.celina, &instance.instance_id, &instance.instance_id).unwrap();
    for text in [json!(task).to_string(), json!(case).to_string(), json!(history.0).to_string(), scope.1.to_string()] {
        assert!(!text.contains("hunter2"), "{text}");
    }

    // The initiator reads the task and still may not do it; a stranger learns
    // nothing, not even that it exists.
    assert!(!firm.task(&instance, &firm.fixture.owner).unwrap().can_complete);
    assert_eq!(code(firm.answer(&instance, &firm.fixture.owner, approve.clone()).unwrap_err()), "task_not_yours");
    assert!(is_not_found(&firm.task(&instance, &firm.dawid).unwrap_err()));
    assert!(is_not_found(&firm.answer(&instance, &firm.dawid, approve.clone()).unwrap_err()));
    assert!(is_not_found(&take(&firm.fixture.db, &firm.dawid, &stamp("take"), &instance.instance_id,
        &task.user_task_id, now()).unwrap_err()));

    let after = firm.answer(&instance, &firm.celina, approve).unwrap();
    assert_eq!(after.status, ProcessInstanceStatus::Completed);
    let own = repository::get_instance(&firm.fixture.db, &firm.fixture.owner, &instance.instance_id, None).unwrap();
    assert_eq!((&own.variables["decision"], &own.variables["risk"]), (&json!("approve"), &json!("low")));
    let closed = firm.task(&instance, &firm.celina).unwrap();
    assert_eq!(closed.outputs["outcome"], "approve");
    assert!(closed.work.unwrap().sees.is_empty(), "the case is not shown once the task is closed");
}

#[test]
fn a_task_nobody_can_do_waits_in_the_queue_until_somebody_is_named() {
    let firm = Firm::new();
    let mut settings = work(who(head_of(&firm.finance), ProcessTaskMany::First));
    settings.who.not_starter = true;
    firm.fixture.db.write().unwrap().execute(
        "UPDATE user_accounts SET is_active=0 WHERE id IN (?1,?2)",
        [&firm.bartek.user_id, &firm.anna.user_id],
    ).unwrap();
    let instance = start_model(&firm.fixture, &model(settings));
    let queue = |who: &ProcessActor| {
        list_tasks(&firm.fixture.db, who, ProcessTaskListScope::Unassigned, 0, 20, now()).unwrap().1
    };
    assert_eq!((queue(&firm.fixture.owner), queue(&firm.admin), queue(&firm.dawid)), (1, 1, 0));
    assert!(instance.user_tasks[0].unassigned);
    assert_eq!(firm.notices("unassigned"), [firm.fixture.owner.user_id.clone()]);
    let queued = firm.task(&instance, &firm.admin).unwrap();
    let shown = queued.work.as_ref().unwrap();
    assert!(shown.sees.is_empty() && shown.form.iter().all(|entry| entry.value.is_null()),
        "the queue shows people and the questions, not the case");

    let stands_with = || {
        let filter = repository::InstanceFilter::default();
        let (rows, ..) = repository::list_instances(&firm.fixture.db, &firm.fixture.owner, &filter, 0, 20).unwrap();
        let steps = &rows[0].steps;
        assert_eq!((rows.len(), steps.len(), steps[0].node_id.as_str()), (1, 1, queued.node_id.as_str()));
        steps[0].people.clone()
    };
    assert!(stands_with().is_empty());
    let name = |by: &ProcessActor, target: &ProcessActor| assign(&firm.fixture.db, by, &stamp("assign"),
        &instance.instance_id, &queued.user_task_id, &target.user_id, now());
    assert_eq!(code(name(&firm.admin, &firm.fixture.owner).unwrap_err()), "task_person_not_allowed");
    assert!(is_not_found(&name(&firm.celina, &firm.celina).unwrap_err()));
    name(&firm.admin, &firm.dawid).unwrap();
    assert_eq!((queue(&firm.admin), firm.mine(&firm.dawid)), (0, 1));
    assert_eq!(stands_with().len(), 1);
    assert_eq!(code(name(&firm.fixture.owner, &firm.celina).unwrap_err()), "task_has_performer");
    let after = firm.answer(&instance, &firm.dawid, json!({"outcome": "reject", "risk": "low"})).unwrap();
    assert_eq!(after.status, ProcessInstanceStatus::Completed);
}

#[test]
fn one_person_takes_a_task_offered_to_several() {
    let firm = Firm::new();
    let role = ProcessPeopleRule::RoleInUnit {
        role_id: APPROVER.into(),
        unit: ProcessUnitSource::Fixed { unit_id: firm.board.clone() },
    };
    let instance = start_model(&firm.fixture, &model(work(who(role, ProcessTaskMany::First))));
    let id = &instance.user_tasks[0].user_task_id;
    let taking = stamp("take");
    let taken = take(&firm.fixture.db, &firm.celina, &taking, &instance.instance_id, id, now()).unwrap();
    assert!(taken.work.unwrap().can_release);
    let other = take(&firm.fixture.db, &firm.dawid, &stamp("take 2"), &instance.instance_id, id, now());
    assert_eq!(code(other.unwrap_err()), "task_taken");
    let answer = json!({"outcome": "approve", "risk": "low"});
    assert_eq!(code(firm.answer(&instance, &firm.dawid, answer.clone()).unwrap_err()), "task_taken");
    release(&firm.fixture.db, &firm.celina, &stamp("release"), &instance.instance_id, id, now()).unwrap();
    // The first command arriving again answers, and does not take the task back.
    take(&firm.fixture.db, &firm.celina, &taking, &instance.instance_id, id, now()).unwrap();
    let after = firm.answer(&instance, &firm.dawid, answer).unwrap();
    assert_eq!(after.status, ProcessInstanceStatus::Completed);
}

#[test]
fn the_superior_picks_who_does_the_task() {
    let firm = Firm::new();
    let role = ProcessPeopleRule::RoleInUnit {
        role_id: APPROVER.into(),
        unit: ProcessUnitSource::Fixed { unit_id: firm.finance.clone() },
    };
    let instance = start_model(&firm.fixture, &model(work(who(role, ProcessTaskMany::HeadAssigns))));
    let id = &instance.user_tasks[0].user_task_id;
    let answer = json!({"outcome": "approve", "risk": "low"});
    assert!(is_not_found(&firm.task(&instance, &firm.celina).unwrap_err()), "a candidate has no part yet");
    assert_eq!(code(firm.answer(&instance, &firm.bartek, answer.clone()).unwrap_err()), "task_waits_for_choice");
    let mut offered: Vec<String> = firm.task(&instance, &firm.bartek).unwrap().work.unwrap()
        .assignable.into_iter().map(|option| option.display_name).collect();
    offered.sort();
    assert_eq!(offered, ["bartek", "celina", "dawid"]);
    assign(&firm.fixture.db, &firm.bartek, &stamp("pick"), &instance.instance_id, id,
        &firm.celina.user_id, now()).unwrap();
    assert_eq!((firm.mine(&firm.bartek), firm.mine(&firm.celina), firm.mine(&firm.dawid)), (0, 1, 0));
    assert_eq!(firm.answer(&instance, &firm.celina, answer).unwrap().status, ProcessInstanceStatus::Completed);
}

#[test]
fn everybody_answers_and_the_engine_hears_one_result() {
    let firm = Firm::new();
    let role = ProcessPeopleRule::RoleInUnit {
        role_id: APPROVER.into(),
        unit: ProcessUnitSource::Fixed { unit_id: firm.finance.clone() },
    };
    let instance = start_model(&firm.fixture, &model(work(who(role, ProcessTaskMany::Everyone))));
    let waiting = firm.answer(&instance, &firm.dawid,
        json!({"outcome": "reject", "risk": "high", "reason": "late", "cost": 0.1})).unwrap();
    assert_eq!((waiting.status, waiting.revision), (ProcessInstanceStatus::Waiting, instance.revision));
    assert_eq!(code(firm.answer(&instance, &firm.dawid, json!({"outcome": "approve", "risk": "low"}))
        .unwrap_err()), "task_answered");
    firm.answer(&instance, &firm.celina, json!({"outcome": "approve", "risk": "low", "cost": 0.2})).unwrap();
    let case = repository::get_instance(&firm.fixture.db, &firm.fixture.owner, &instance.instance_id, None).unwrap();
    assert_eq!(case.status, ProcessInstanceStatus::Completed);
    assert_eq!(case.variables["decision"], "reject");
    assert_eq!(case.variables["risk"], "high");
    assert_eq!(case.variables["cost"], json!(0.3));
    assert_eq!(case.variables["reason"], "dawid: late");
}

#[test]
fn the_merged_result_does_not_depend_on_who_answered_first() {
    let mut settings = work(who(ProcessPeopleRule::Starter, ProcessTaskMany::Everyone));
    let given = |name: &str, sent: Value| Given {
        user_id: format!("id-{name}"),
        name: name.into(),
        answer: check_answer(&settings, &fields(), &json!({}), &sent, &NoDirectory).unwrap(),
    };
    let answers = [
        given("a", json!({"outcome": "approve", "risk": "low", "cost": 0.1, "note": "fine"})),
        given("b", json!({"outcome": "return", "risk": "high", "reason": "x", "cost": 0.2, "note": "no"})),
        given("c", json!({"outcome": "approve", "risk": "low", "cost": 0.7})),
    ];
    let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    for (agree, verdict) in [(ProcessTaskAgree::StrictestWins, "return"), (ProcessTaskAgree::Majority, "approve")] {
        settings.who.agree = agree;
        let results = orders.map(|order| {
            merge(&settings, &fields(), &json!({}), &order.map(|index| answers[index].clone()))
        });
        assert!(results.iter().all(|result| result == &results[0]));
        assert_eq!(results[0], json!({"risk": "high", "cost": 1.0, "reason": "b: x",
            "outcome": verdict, "note": "a: fine\nb: no"}));
    }
}

#[test]
fn an_answer_outside_the_form_is_refused() {
    let settings = work(who(ProcessPeopleRule::Starter, ProcessTaskMany::First));
    let refused = |sent: Value| {
        check_answer(&settings, &fields(), &json!({"day": "2027-01-15"}), &sent, &NoDirectory).unwrap_err()
    };
    for (sent, code) in [
        (json!([]), "task_answer_shape"),
        (json!({"risk": "low"}), "task_outcome_missing"),
        (json!({"risk": "low", "outcome": "burn"}), "task_outcome_unknown"),
        (json!({"risk": "low", "outcome": "return"}), "task_note_missing"),
        (json!({"outcome": "approve"}), "task_field_missing"),
        (json!({"risk": "high", "outcome": "approve"}), "task_field_missing"),
        (json!({"risk": "low", "outcome": "approve", "reason": "x"}), "task_field_not_asked"),
        (json!({"risk": "huge", "outcome": "approve"}), "task_field_option"),
        (json!({"risk": "low", "cost": "12", "outcome": "approve"}), "task_field_type"),
        (json!({"risk": "low", "day": "2028-01-01", "outcome": "approve"}), "task_field_read_only"),
        (json!({"risk": "low", "secret": "x", "outcome": "approve"}), "task_field_not_in_form"),
    ] {
        assert_eq!(refused(sent.clone()).code, code, "{sent}");
    }
    assert_eq!(refused(json!({"outcome": "approve"})).params["field"], "RISK");
    let refusal = check_answer(&settings, &fields(), &json!({}), &json!({"outcome": "reject"}), &NoDirectory);
    assert!(refusal.is_ok(), "a refusal does not ask for the finished form");
}

#[test]
fn a_reminder_and_an_escalation_each_happen_once_across_a_restart() {
    let firm = Firm::new();
    let mut settings = work(who(person(&firm.celina), ProcessTaskMany::First));
    settings.due = Some(ProcessTaskDue {
        basis: ProcessTaskDueBasis::AfterStart { amount: 5, unit: ProcessTaskDueUnit::WorkingDays },
        remind_days_before: 2,
        escalate_after_days: Some(1),
        escalate_to: ProcessTaskEscalateTo::Manager,
    });
    let instance = start_model(&firm.fixture, &model(settings));
    let task = firm.task(&instance, &firm.celina).unwrap().work.unwrap();
    let (due, remind, escalate) =
        (task.due_at_ms.unwrap(), task.remind_at_ms.unwrap(), task.escalate_at_ms.unwrap());
    assert!(now() < remind && remind < due && due < escalate);
    assert_eq!(instance.user_tasks[0].due_at_ms, Some(due));

    assert_eq!(drain_due(&firm.fixture.db, remind - 1).unwrap(), 0);
    assert_eq!(drain_due(&firm.fixture.db, remind).unwrap(), 1);
    let reopened = crate::db::init(&firm.fixture.directory.path().join("processes.db")).unwrap();
    assert_eq!(drain_due(&reopened, escalate).unwrap(), 1);
    assert_eq!(drain_due(&firm.fixture.db, escalate + YEAR_MS).unwrap(), 0);
    assert_eq!(firm.notices("reminder"), [firm.celina.user_id.clone()]);
    assert_eq!(firm.notices("escalated"), [firm.bartek.user_id.clone()]);
    // The superior joins the task; the person who had it still may finish it.
    assert!(firm.task(&instance, &firm.bartek).unwrap().can_complete);
    assert!(firm.task(&instance, &firm.celina).unwrap().can_complete);
}

#[test]
fn a_cancelled_case_closes_its_tasks_for_everybody() {
    let firm = Firm::new();
    let mut settings = work(who(person(&firm.celina), ProcessTaskMany::First));
    settings.due = Some(ProcessTaskDue {
        basis: ProcessTaskDueBasis::AfterStart { amount: 1, unit: ProcessTaskDueUnit::WorkingHours },
        remind_days_before: 0,
        escalate_after_days: Some(0),
        escalate_to: ProcessTaskEscalateTo::Manager,
    });
    let instance = start_model(&firm.fixture, &model(settings));
    repository::cancel_instance(&firm.fixture.db, &firm.fixture.owner, &stamp("cancel"),
        &instance.instance_id, instance.revision).unwrap();
    assert_eq!(firm.mine(&firm.celina), 0);
    assert!(is_not_found(&firm.task(&instance, &firm.celina).unwrap_err()));
    let task = firm.task(&instance, &firm.fixture.owner).unwrap().work.unwrap();
    assert_eq!(task.people[0].state, ProcessTaskPersonState::Released);
    assert_eq!(task.log.last().unwrap().code, "cancelled");
    assert_eq!(drain_due(&firm.fixture.db, now() + YEAR_MS).unwrap(), 0, "no deadline outlives the task");
    let waiting: i64 = firm.fixture.db.read().unwrap()
        .query_row("SELECT COUNT(*) FROM bpmn_task_notices WHERE notified_at_ms IS NULL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(waiting, 0);
}

/// Publication hashes the stored JSON, so a model without the settings must
/// keep the very text it had before they existed.
#[test]
fn a_model_without_the_settings_keeps_its_bytes() {
    let text = serde_json::to_string(&user_model(None)).unwrap();
    assert!(text.contains(r#""kind":{"UserTask":{"assignee_user_id":null,"output_mapping":{"answer":"outputs.answer"}}}"#), "{text}");
    assert!(!text.contains("fields"));
}

#[test]
fn the_settings_survive_the_xml_and_an_unfinished_task_is_not_published() {
    let full = model(work(who(head_of("u & <1>"), ProcessTaskMany::Everyone)));
    let xml = crate::processes::bpmn::export_xml(&full).unwrap();
    let (back, problems) = crate::processes::bpmn::import_xml(&xml);
    let back = back.unwrap_or_else(|| panic!("{problems:?}"));
    assert_eq!((&back.nodes[1].kind, &back.fields), (&full.nodes[1].kind, &full.fields));

    let mut unfinished = full;
    let ProcessNodeKind::UserTask { work: Some(settings), .. } = &mut unfinished.nodes[1].kind else { unreachable!() };
    settings.outcomes.clear();
    crate::processes::model::validate_draft(&unfinished).unwrap();
    let refusal = crate::processes::model::validate_model(&unfinished).unwrap_err();
    assert_eq!(refusal.downcast_ref::<TaskRefusal>().unwrap().params["node_id"], "Work");
    assert_eq!(code(refusal), "work_outcomes_missing");
}
