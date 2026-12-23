// ============ File: app_forms/tests.rs - a record shows and takes only what the process lets each person see and change ============

use std::sync::Mutex;

use serde_json::{json, Value};
use tentaflow_protocol::processes::*;
use tentaflow_sdk_spec::{ProcessRecord, ProcessRecordState};

use super::commands::{self, act, add_comment, complete, create, edit, get};
use super::{delivery, files};
use crate::processes::human_tasks::tests::{code, person, who, Firm};
use crate::processes::repository::ProcessActor;
use crate::processes::runtime::test_support::{publish_model, stamp, user_model};
use crate::processes::tool_host::{
    OfferedTool, ProcessToolDescriptor, ProcessToolHost, RecordDelivery, ToolAccessError,
};

const MANIFEST: &str = r#"
[[process_form]]
id = "lead"
name = "Lead"
plural = "Leads"
icon = "user"
title_field = "topic"
create = ["topic"]
[[process_form.section]]
id = "basic"
name = "Basic"
icon = "user"
[[process_form.section.field]]
id = "topic"
name = "Topic"
kind = "text"
[[process_form.section]]
id = "money"
name = "Money"
icon = "user"
[[process_form.section.field]]
id = "margin"
name = "Margin"
kind = "text"
[[process_form.section]]
id = "work"
name = "Work"
icon = "user"
comments = true
[[process_form.section.field]]
id = "next_step"
name = "Next step"
kind = "text"
[[process_form.section.field]]
id = "papers"
name = "Papers"
kind = "files"
[[process_form.stage]]
id = "new"
name = "New"
[[process_form.stage]]
id = "review"
name = "Review"
[[process_form.stage]]
id = "dropped"
name = "Dropped"
closed = true
[[process_form.action]]
id = "stop"
name = "Stop"
icon = "x"
stage = "dropped"
"#;

fn at() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The fixture's owner builds the process and has no part in the records;
/// dawid creates them, celina does the only task, bartek is dawid's superior.
struct Sales {
    firm: Firm,
    model: ProcessModel,
}

impl Sales {
    fn new(change: impl FnOnce(&mut ProcessModel)) -> Self {
        let firm = Firm::new();
        firm.fixture.db.write().unwrap().execute(
            "INSERT INTO addons(addon_id,name,version,package_id,is_enabled,manifest_json) \
             VALUES('sales','Sales','1','sales',1,?1)",
            [MANIFEST],
        ).unwrap();
        let spec = |id: &str, kind, section: &str| ProcessFieldSpec {
            id: id.into(),
            name: id.into(),
            kind,
            options: Vec::new(),
            unit: None,
            group: None,
            section: Some(section.into()),
        };
        let mut model = user_model(None);
        model.fields = vec![
            spec("topic", ProcessFieldKind::Text, "basic"),
            spec("margin", ProcessFieldKind::Text, "money"),
            spec("next_step", ProcessFieldKind::Text, "work"),
            spec("papers", ProcessFieldKind::Files, "work"),
        ];
        let entry = |id: &str, mode| ProcessTaskFormField { field_id: id.into(), mode, when: None };
        let ProcessNodeKind::UserTask { output_mapping, work, .. } = &mut model.nodes[1].kind else {
            panic!("the fixture has a user task")
        };
        *output_mapping = ["margin", "papers"]
            .map(|id| (id.to_string(), format!("outputs.{id}")))
            .into_iter()
            .chain([("decision".to_string(), "outputs.outcome".to_string())])
            .collect();
        *work = Some(ProcessTaskWork {
            instructions: String::new(),
            who: who(person(&firm.celina), ProcessTaskMany::First),
            sees: vec!["topic".into()],
            sections: vec![],
            form: vec![
                entry("margin", ProcessTaskFieldMode::Required),
                entry("papers", ProcessTaskFieldMode::Optional),
            ],
            outcomes: vec![ProcessTaskOutcome {
                id: "ok".into(),
                label: "OK".into(),
                tone: ProcessTaskTone::Ok,
                requires_note: false,
            }],
            outcome_variable: "decision".into(),
            due: None,
        });
        model.application = Some(ProcessApplication {
            addon_id: "sales".into(),
            form_id: "lead".into(),
            author: ProcessBystander {
                when: vec![ProcessSectionWhen {
                    section: "money".into(),
                    when: ProcessCaseCondition::Step { node_id: "Work".into(), done: true },
                }],
                edit: ["next_step", "papers"]
                    .map(|id| ProcessFieldGrant { field_id: id.into(), when: None })
                    .into(),
                ..Default::default()
            },
            others: ProcessBystander {
                hidden: vec!["money".into()],
                actions_off: vec!["stop".into()],
                ..Default::default()
            },
            stages: vec![ProcessStageAt { node_id: "Work".into(), stage: "review".into() }],
        });
        change(&mut model);
        Self { firm, model }
    }

    fn bound() -> Self {
        let sales = Self::new(|_| {});
        let version = publish_model(&sales.firm.fixture, &sales.model);
        commands::bind(
            &sales.firm.fixture.db, &sales.firm.admin, "en", "sales", "lead",
            Some(&version.definition_id), at(),
        ).unwrap();
        sales
    }

    fn new_lead(&self, by: &ProcessActor) -> ProcessRecordRef {
        create(&self.firm.fixture.db, by, &stamp("create"), "sales", "lead", None,
            &json!({"topic": "Audit"}), at()).unwrap()
    }

    fn see(&self, by: &ProcessActor, target: &ProcessRecordTarget) -> anyhow::Result<ProcessRecordView> {
        get(&self.firm.fixture.db, by, "en", target, None).map(|(view, _)| view.expect("a changed record"))
    }

    fn open_task(&self, record: &ProcessRecordRef) -> (String, String) {
        let conn = self.firm.fixture.db.read().unwrap();
        conn.query_row(
            "SELECT t.instance_id,t.user_task_id FROM bpmn_user_tasks t JOIN app_form_records r \
             ON r.instance_id=t.instance_id WHERE r.record_id=?1 AND t.status='open'",
            [&record.record_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap()
    }

    fn change(&self, by: &ProcessActor, record: &ProcessRecordRef, values: Value) -> anyhow::Result<()> {
        edit(&self.firm.fixture.db, by, record, &values, at())
    }
}

fn whole(record: &ProcessRecordRef) -> ProcessRecordTarget {
    ProcessRecordTarget::Record(record.clone())
}

fn sections(view: &ProcessRecordView) -> Vec<&str> {
    view.sections.iter().map(|section| section.id.as_str()).collect()
}

#[test]
fn the_process_decides_what_each_person_sees_and_changes() {
    let sales = Sales::bound();
    let Firm { celina, dawid, bartek, fixture, .. } = &sales.firm;
    let db = &fixture.db;
    // Dawid does not own the process: the binding lets him run it.
    let lead = sales.new_lead(dawid);
    let target = whole(&lead);
    let own = sales.see(dawid, &target).unwrap();
    assert_eq!((own.status, own.stage.as_deref()), (ProcessRecordStatus::Running, Some("review")));
    assert_eq!(sections(&own), ["basic", "work"]);
    assert_eq!(own.waiting.len(), 1);
    assert_eq!(own.actions, ["stop"]);

    // What is hidden or outside the grants is refused, also when asked directly.
    assert_eq!(code(sales.change(dawid, &lead, json!({"margin": "40%"})).unwrap_err()), "record_field_locked");
    assert_eq!(code(sales.change(dawid, &lead, json!({"topic": "Other"})).unwrap_err()), "record_field_locked");
    assert_eq!(code(sales.change(dawid, &lead, json!({"papers": []})).unwrap_err()), "record_field_locked",
        "an open task is filling the field in");
    assert_eq!(code(sales.change(bartek, &lead, json!({"next_step": "x"})).unwrap_err()), "record_field_locked");
    assert_eq!(code(sales.see(celina, &target).map(|view| assert!(!view.full, "{view:?}")).err()
        .unwrap_or_else(|| crate::processes::human_tasks::TaskRefusal::denied("task_only").into())), "task_only");

    // The author goes on writing while celina works, which does not spoil her answer.
    let (instance_id, user_task_id) = sales.open_task(&lead);
    let task = ProcessRecordTarget::Task { instance_id: instance_id.clone(), user_task_id: user_task_id.clone() };
    sales.change(dawid, &lead, json!({"next_step": "Call on Monday"})).unwrap();
    add_comment(db, dawid, &target, "They want it fast", at()).unwrap();
    let hers = sales.see(celina, &task).unwrap();
    assert!(!hers.full && hers.sections.is_empty() && hers.comments.is_empty());
    assert!(!json!(hers).to_string().contains("They want it fast"));
    complete(db, celina, &stamp("answer"), &instance_id, &user_task_id,
        &json!({"outcome": "ok", "margin": "SECRET-41"}), at()).unwrap();

    let own = sales.see(dawid, &target).unwrap();
    assert_eq!(own.status, ProcessRecordStatus::Completed);
    assert_eq!(sections(&own), ["basic", "money", "work"], "the step is behind");
    assert!(json!(own).to_string().contains("SECRET-41"));
    let superior = sales.see(bartek, &target).unwrap();
    assert_eq!(sections(&superior), ["basic", "work"]);
    assert!(!json!(superior).to_string().contains("SECRET-41"));
    let rows = commands::list(db, bartek, &ProcessPayload::RecordListRequest {
        addon_id: "sales".into(), form_id: "lead".into(), filter: ProcessRecordFilter::All,
        search: "SECRET".into(), stage: None, offset: 0, limit: 20,
    }).unwrap();
    assert!(!json!(rows).to_string().contains("SECRET-41"));
    let ProcessPayload::RecordListResponse { total, .. } = rows else { panic!("a list") };
    assert_eq!(total, 0, "a search must not betray a hidden value");
    // Her task is over, and with it her only ground.
    assert_eq!(code(sales.see(celina, &task).unwrap_err()), "record_missing");
    assert_eq!(code(sales.see(&fixture.owner, &target).unwrap_err()), "record_missing",
        "owning the process gives no right to the records");
    let (cases, ..) = crate::processes::repository::list_instances(&fixture.db, &fixture.owner, &Default::default(), 0, 5).unwrap();
    assert_eq!(cases.len(), 1, "the owner of the process finds the case others started");
}

/// After the task its answer decides: "ok" ends the case, "back" leads to `back_to`.
fn send_back_to(model: &mut ProcessModel, back_to: &str) {
    let ProcessNodeKind::UserTask { work: Some(work), .. } = &mut model.nodes[1].kind else {
        panic!("the fixture has a user task")
    };
    work.outcomes.push(ProcessTaskOutcome {
        id: "back".into(),
        label: "Back".into(),
        tone: ProcessTaskTone::Warn,
        requires_note: false,
    });
    let (start, end) = (model.nodes[0].id.clone(), model.nodes[2].id.clone());
    let mut gate = model.nodes[2].clone();
    gate.id = "Gate".into();
    gate.kind = ProcessNodeKind::ExclusiveGateway { default_flow_id: None };
    model.nodes.push(gate);
    let flow = |id: &str, from: &str, to: &str, answer: Option<&str>| ProcessSequenceFlow {
        id: id.into(),
        source_id: from.into(),
        target_id: to.into(),
        condition: answer.map(|answer| format!("vars.decision == \"{answer}\"")),
        call_start_node_id: None,
    };
    model.sequence_flows = vec![
        flow("in", &start, "Work", None),
        flow("asked", "Work", "Gate", None),
        flow("back", "Gate", back_to, Some("back")),
        flow("out", "Gate", &end, Some("ok")),
    ];
    model.diagram = Default::default();
}

#[test]
fn an_arrow_back_gives_the_same_step_again_until_it_is_accepted() {
    let sales = Sales::new(|model| send_back_to(model, "Work"));
    let Firm { celina, dawid, admin, fixture, .. } = &sales.firm;
    let version = publish_model(fixture, &sales.model);
    commands::bind(&fixture.db, admin, "en", "sales", "lead", Some(&version.definition_id), at()).unwrap();
    let lead = sales.new_lead(dawid);
    let mut seen = std::collections::HashSet::new();
    for answer in ["back", "back", "ok"] {
        let (instance_id, user_task_id) = sales.open_task(&lead);
        assert!(seen.insert(user_task_id.clone()), "every pass is a task of its own");
        assert_eq!(sections(&sales.see(dawid, &whole(&lead)).unwrap()), ["basic", "work"],
            "a step that came back is not behind");
        let note = |task: &ProcessUserTask| {
            task.work.as_ref().and_then(|work| work.before.as_ref()).map(|before| before.note.clone())
        };
        let own = ProcessRecordTarget::Task {
            instance_id: instance_id.clone(),
            user_task_id: user_task_id.clone(),
        };
        let expected = (seen.len() > 1).then(|| "Too little".to_string());
        assert_eq!(note(&sales.see(celina, &own).unwrap().tasks[0]), expected, "who corrects it reads why");
        assert_eq!(note(&sales.see(dawid, &whole(&lead)).unwrap().waiting[0]), None);
        complete(&fixture.db, celina, &stamp("answer"), &instance_id, &user_task_id,
            &json!({"outcome": answer, "margin": answer, "note": "Too little"}), at()).unwrap();
    }
    let view = sales.see(dawid, &whole(&lead)).unwrap();
    assert_eq!((view.status, sections(&view).len()), (ProcessRecordStatus::Completed, 3));
}

#[test]
fn a_step_the_case_returns_to_lies_ahead_of_it() {
    let sales = Sales::new(|model| {
        send_back_to(model, "Fix");
        let mut fix = model.nodes[1].clone();
        fix.id = "Fix".into();
        model.nodes.push(fix);
        model.sequence_flows.push(ProcessSequenceFlow {
            id: "fixed".into(),
            source_id: "Fix".into(),
            target_id: "Work".into(),
            condition: None,
            call_start_node_id: None,
        });
    });
    let Firm { celina, dawid, admin, fixture, .. } = &sales.firm;
    let version = publish_model(fixture, &sales.model);
    commands::bind(&fixture.db, admin, "en", "sales", "lead", Some(&version.definition_id), at()).unwrap();
    let lead = sales.new_lead(dawid);
    let (instance_id, user_task_id) = sales.open_task(&lead);
    complete(&fixture.db, celina, &stamp("answer"), &instance_id, &user_task_id,
        &json!({"outcome": "back", "margin": "1", "note": "Too little"}), at()).unwrap();
    let steps = sales.see(dawid, &whole(&lead)).unwrap().steps;
    let way: Vec<_> = steps.iter().map(|step| (step.node_id.as_str(), step.state)).collect();
    assert_eq!(way, [("Fix", ProcessRecordStepState::Current), ("Work", ProcessRecordStepState::Ahead)]);
}

#[test]
fn only_the_author_ends_the_case_and_only_with_the_button_of_the_form() {
    let sales = Sales::bound();
    let Firm { dawid, bartek, fixture, .. } = &sales.firm;
    let lead = sales.new_lead(dawid);
    let (instance_id, _) = sales.open_task(&lead);
    let press = |by: &ProcessActor, action: &str| {
        act(&fixture.db, by, &stamp("act"), &lead, action, "No budget", at())
    };
    assert_eq!(code(press(bartek, "stop").unwrap_err()), "record_action_denied");
    assert_eq!(code(press(dawid, "other").unwrap_err()), "record_action_denied");
    let revision = crate::processes::repository::get_instance(&fixture.db, dawid, &instance_id, None).unwrap().revision;
    let direct = crate::processes::repository::cancel_instance(
        &fixture.db, dawid, &stamp("cancel"), &instance_id, revision);
    assert_eq!(code(direct.unwrap_err()), "record_ends_in_application");
    press(dawid, "stop").unwrap();
    let view = sales.see(dawid, &whole(&lead)).unwrap();
    assert_eq!((view.status, view.stage.as_deref()), (ProcessRecordStatus::Cancelled, Some("dropped")));
    assert!(view.waiting.is_empty() && view.actions.is_empty());
}

#[test]
fn a_file_is_read_only_through_a_field_the_reader_sees() {
    let sales = Sales::bound();
    let Firm { celina, dawid, bartek, fixture, .. } = &sales.firm;
    let db = &fixture.db;
    let lead = sales.new_lead(dawid);
    let (instance_id, user_task_id) = sales.open_task(&lead);
    let file = files::add(db, celina, "../../offer.pdf", b"%PDF content", at()).unwrap();
    assert_eq!(file.name, "offer.pdf");
    let foreign = files::add(db, bartek, "private.pdf", b"private", at()).unwrap();
    let answer = |id: &str| complete(db, celina, &stamp("answer"), &instance_id, &user_task_id,
        &json!({"outcome": "ok", "margin": "m", "papers": [{"id": id}]}), at());
    assert_eq!(code(answer(&foreign.id).unwrap_err()), "task_field_file");
    answer(&file.id).unwrap();
    let read = |by: &ProcessActor, id: &str| commands::read_file(db, by, &whole(&lead), id, 0);
    assert_eq!(read(dawid, &file.id).unwrap().bytes, b"%PDF content");
    assert_eq!(code(read(dawid, &foreign.id).err().unwrap()), "file_missing");
    assert_eq!(code(read(&fixture.owner, &file.id).err().unwrap()), "record_missing");
    // The clean-up takes the upload nobody used and leaves the one in the case.
    files::drop_loose(db, at() + 48 * 3_600_000).unwrap();
    assert!(read(dawid, &file.id).is_ok());
    let left: u32 = db.read().unwrap()
        .query_row("SELECT COUNT(*) FROM app_form_files", [], |row| row.get(0)).unwrap();
    assert_eq!(left, 1);
}

#[test]
fn without_a_binding_a_record_is_a_card_and_nobody_else_runs_the_process() {
    let sales = Sales::new(|_| {});
    let Firm { dawid, bartek, admin, fixture, .. } = &sales.firm;
    let version = publish_model(&fixture, &sales.model);
    let lead = sales.new_lead(dawid);
    let view = sales.see(dawid, &whole(&lead)).unwrap();
    assert_eq!((view.status, sections(&view).len()), (ProcessRecordStatus::Plain, 3));
    sales.change(dawid, &lead, json!({"topic": "Audit 2", "margin": "10%"})).unwrap();
    assert_eq!(code(sales.change(bartek, &lead, json!({"topic": "x"})).unwrap_err()), "record_field_locked");
    let bind = |by: &ProcessActor| commands::bind(&fixture.db, by, "en", "sales", "lead",
        Some(&version.definition_id), at());
    assert_eq!(code(bind(&fixture.owner).unwrap_err()), "app_binding_denied");
    bind(admin).unwrap();
    commands::start(&fixture.db, dawid, &stamp("start"), &lead, at()).unwrap();
    let view = sales.see(dawid, &whole(&lead)).unwrap();
    assert_eq!((view.status, view.title.as_str()), (ProcessRecordStatus::Running, "Audit 2"));
    assert!(commands::start(&fixture.db, dawid, &stamp("start again"), &lead, at()).is_err());
}

struct Addon {
    heard: Mutex<Vec<ProcessRecord>>,
    refuses: Mutex<bool>,
}

impl ProcessToolHost for Addon {
    fn authorize(&self, _: &str, _: &str, _: &str, _: &str) -> Result<ProcessToolDescriptor, ToolAccessError> {
        Err(ToolAccessError::Missing)
    }
    fn offered_tools(&self, _: &str, _: &str) -> Vec<OfferedTool> {
        Vec::new()
    }
    fn call(&self, _: &str, _: &str, _: Value, _: &str, _: &str, _: &str) -> anyhow::Result<Value> {
        anyhow::bail!("no tools")
    }
    fn deliver_record(&self, _: &str, _: &str, record: &ProcessRecord) -> anyhow::Result<RecordDelivery> {
        anyhow::ensure!(!*self.refuses.lock().unwrap(), "busy");
        self.heard.lock().unwrap().push(record.clone());
        Ok(RecordDelivery::Taken)
    }
}

#[test]
fn the_addon_hears_the_newest_state_once_it_takes_it() {
    let sales = Sales::bound();
    let db = &sales.firm.fixture.db;
    let addon = Addon { heard: Mutex::default(), refuses: Mutex::new(true) };
    let open = || commands::open_for_key(db, &sales.firm.dawid, "sales", "lead", "company-7",
        &json!({"topic": "Audit", "margin": "10%"}), at()).unwrap();
    let lead = open();
    assert_eq!(open(), lead, "the open record of the object is the answer");
    delivery::deliver_due(db, &addon, at()).unwrap();
    *addon.refuses.lock().unwrap() = false;
    delivery::deliver_due(db, &addon, at()).unwrap();
    assert!(addon.heard.lock().unwrap().is_empty(), "a refused state waits for its time");
    delivery::deliver_due(db, &addon, at() + 60_000).unwrap();
    delivery::deliver_due(db, &addon, at() + 120_000).unwrap();
    act(db, &sales.firm.dawid, &stamp("act"), &lead, "stop", "", at()).unwrap();
    delivery::deliver_due(db, &addon, at() + 120_000).unwrap();
    let heard = addon.heard.lock().unwrap();
    assert_eq!(heard.iter().map(|record| record.state).collect::<Vec<_>>(),
        [ProcessRecordState::Running, ProcessRecordState::Cancelled]);
    assert_eq!(heard[1].external_key.as_deref(), Some("company-7"));
    drop(heard);
    assert_ne!(open(), lead, "an ended case gives its key to the next one");
}
