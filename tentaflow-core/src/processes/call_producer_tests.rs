// ============ File: processes/call_producer_tests.rs - preserve called-process return and termination guarantees across durable producer transitions ============

use super::{call_tests, messages, repository, runtime};
use runtime::test_support::{publish_model, Fixture};
use serde_json::json;
use std::collections::BTreeMap;
use tentaflow_protocol::processes::{ProcessCallActivity, ProcessInstanceStatus, ProcessNodeKind};

fn return_count(fixture: &Fixture, instance_id: &str) -> usize {
    repository::list_events(&fixture.db, &fixture.owner, instance_id, 0, 200)
        .unwrap()
        .0
        .iter()
        .filter(|event| event.kind == "call_returned")
        .count()
}

fn terminate_child(wait: bool) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = if wait {
        runtime::test_support::user_model(None)
    } else {
        super::model::starter_model()
    };
    model.variables.insert("answer".into(), json!(42));
    model.variables.insert("seed".into(), json!(7));
    for node in &mut model.nodes {
        if node.id == "End_1" {
            node.kind = ProcessNodeKind::TerminateEnd;
        }
        if let ProcessNodeKind::UserTask { output_mapping, .. } = &mut node.kind {
            output_mapping.clear();
        }
    }
    model
}

fn termination_event(fixture: &Fixture, instance_id: &str) -> tentaflow_protocol::processes::ProcessEvent {
    let events = repository::list_events(&fixture.db, &fixture.owner, instance_id, 0, 200).unwrap().0;
    let sources = events.iter().filter(|event| event.kind == "terminate_end_reached").collect::<Vec<_>>();
    assert_eq!(sources.len(), 1);
    let source = sources[0];
    assert_eq!(source.scope_id, instance_id);
    assert_eq!(source.node_id.as_deref(), Some("End_1"));
    uuid::Uuid::parse_str(&source.event_id).unwrap();
    assert_eq!(source.data, json!({
        "source_instance_id":instance_id,"source_event_id":source.event_id,
        "source_token_id":source.data["source_token_id"],"source_scope_id":instance_id,
        "source_node_id":"End_1","terminated_scope_id":instance_id,
    }));
    let completion = events.iter().filter(|event| event.kind == "instance_completed").collect::<Vec<_>>();
    assert_eq!(completion.len(), 1);
    assert_eq!(completion[0].data, json!({
        "reason":"terminate_end","source_instance_id":instance_id,"source_event_id":source.event_id,
        "source_scope_id":instance_id,"source_node_id":"End_1","source_token_id":source.data["source_token_id"],
    }));
    assert!(!events.iter().any(|event| event.kind == "end_reached"));
    let conn = fixture.db.read().unwrap();
    let state: String = conn.query_row("SELECT status FROM bpmn_tokens WHERE token_id=?1 AND instance_id=?2",
        rusqlite::params![source.data["source_token_id"].as_str().unwrap(),instance_id], |row| row.get(0)).unwrap();
    assert_eq!(state,"consumed");
    source.clone()
}

#[test]
fn canonical_call_start_forgeries_roll_back_all_transition_tables_then_valid_plan_commits() {
    let fixture = Fixture::new();
    let target = publish_model(&fixture,&terminate_child(false));
    let mut caller = call_tests::caller(&target,BTreeMap::new());
    caller.variables.insert("parent_seed".into(),json!(9));
    let ProcessNodeKind::CallActivity(ProcessCallActivity { input_mapping, .. }) = &mut caller.nodes.iter_mut()
        .find(|node| node.id == "Call_1").unwrap().kind else { panic!("real call"); };
    input_mapping.insert("seed".into(),"vars.parent_seed".into());
    let version = publish_model(&fixture,&caller);
    let foreign_version = publish_model(&fixture,&terminate_child(false));
    let foreign = messages::test_support::start_version(&fixture,&foreign_version);
    let foreign_source = termination_event(&fixture,&foreign.instance_id);
    let instance_id = uuid::Uuid::new_v4().to_string();
    let command = runtime::test_support::stamp("canonical child start proof");
    let at = chrono::Utc::now().timestamp_millis();
    let variables = serde_json::to_value(&version.model.variables).unwrap();
    let plan = runtime::plan_start(&version.model, &version.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&version.model),&instance_id,&fixture.owner,&version.definition_id,
        version.version,variables.clone(),runtime::StartCause::Manual,at,runtime::test_support::manual_input(&command), None).unwrap();
    let controls = ["call-id","called-definition","called-version","model-pin","parent-revision","step-index",
        "mapped-child-input","foreign-source-instance","foreign-source-uuid","extra-ready-token","omitted-closure","extra-variable-effect"];
    let before = call_tests::transition_rows(&fixture);
    for (mutation,label) in controls.iter().enumerate() {
        let foreign_instance_id = foreign.instance_id.clone();
        let foreign_event_id = foreign_source.event_id.clone();
        let inspected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = inspected.clone();
        repository::CALL_PLAN_TEST_MUTATOR.with(|slot| *slot.borrow_mut() = Some(Box::new(move |composite| {
            let (step_index,step) = composite.call_steps.iter_mut().enumerate()
                .find(|(_,step)| matches!(step,repository::CallStep::Start {..})).unwrap();
            let repository::CallStep::Start {call,plan} = step else { panic!("actual Start step"); };
            let child_plan = plan.as_mut();
            let repository::TerminationAttempt::Success(source) = &mut child_plan.termination_attempts[0] else { panic!("real child termination"); };
            assert_eq!(source.source_instance_id,call.call.child_instance_id);
            assert_eq!(source.source_scope_id,call.call.child_instance_id);
            assert_eq!(child_plan.event_ids.get(&source.source_event_index),Some(&source.source_event_id));
            assert_eq!(child_plan.events[source.source_event_index].kind,"terminate_end_reached");
            let repository::AcceptedInputRef::Start {instance_id,cause:repository::StartInputRef::CallStart {
                call_id,child_definition_id,child_version,child_model_sha256,parent_instance_revision_at_step,call_step_index,..}} = &mut source.accepted_input
                else { panic!("canonical CallStart authority"); };
            assert_eq!(*instance_id,call.call.child_instance_id);
            assert_eq!(*call_id,call.call.call_id);
            assert_eq!(*child_definition_id,call.call.called_definition_id);
            assert_eq!(*child_version,call.call.called_version);
            assert_eq!(*child_model_sha256,call.call.model_sha256);
            assert_eq!(*call_step_index,step_index);
            assert_eq!(call.call.revision,1);
            assert_eq!(call.variables["seed"],json!(9));
            observed.store(true,std::sync::atomic::Ordering::SeqCst);
            match mutation {
                0 => *call_id = uuid::Uuid::new_v4().to_string(),
                1 => *child_definition_id = uuid::Uuid::new_v4().to_string(),
                2 => *child_version += 1,
                3 => *child_model_sha256 = "0".repeat(64),
                4 => *parent_instance_revision_at_step += 1,
                5 => *call_step_index += 1,
                6 => {
                    call.variables["seed"] = json!(10);
                    child_plan.start_variables.as_mut().unwrap()["seed"] = json!(10);
                    child_plan.variables["seed"] = json!(10);
                }
                7 => source.source_instance_id = foreign_instance_id,
                8 => {
                    let original_event_id = source.source_event_id.clone();
                    source.source_event_id = foreign_event_id.clone();
                    child_plan.event_ids.insert(source.source_event_index,foreign_event_id.clone());
                    for event in &mut child_plan.events {
                        if event.data.get("source_event_id").and_then(serde_json::Value::as_str) == Some(original_event_id.as_str()) {
                            event.data["source_event_id"] = json!(foreign_event_id);
                        }
                    }
                }
                9 => {
                    let mut extra = child_plan.create_tokens.iter().find(|token| token.token_id == source.source_token_id).unwrap().clone();
                    extra.token_id = uuid::Uuid::new_v4().to_string(); extra.status = "ready".into();
                    child_plan.create_tokens.push(extra);
                }
                10 => child_plan.cancel_scope_roots.clear(),
                11 => { child_plan.variables["unmapped_extra"] = json!(true); }
                _ => unreachable!("bounded forgery control"),
            }
        })));
        let attempted = repository::start_instance(&fixture.db,&fixture.owner,&command,&instance_id,
            &version.definition_id,version.version,&variables, None, None,repository::ProcessPlanInput::Supplied(&plan),at);
        repository::CALL_PLAN_TEST_MUTATOR.with(|slot| *slot.borrow_mut() = None);
        assert!(inspected.load(std::sync::atomic::Ordering::SeqCst),"{label} inspected real canonical child plan");
        assert!(attempted.is_err(),"{label} must reject atomically");
        assert_eq!(call_tests::transition_rows(&fixture),before,"{label}: every column of all transition tables");
    }
    let accepted = repository::start_instance(&fixture.db,&fixture.owner,&command,&instance_id,
        &version.definition_id,version.version,&variables, None, None,repository::ProcessPlanInput::Supplied(&plan),at).unwrap();
    assert_eq!(accepted.status,ProcessInstanceStatus::Completed);
    let child_id = call_tests::child_id(&fixture,&instance_id);
    assert_eq!(repository::get_instance(&fixture.db,&fixture.owner,&child_id,None).unwrap().variables["seed"],json!(9));
    termination_event(&fixture,&child_id);
    assert_eq!(return_count(&fixture,&instance_id),1);
    let committed = call_tests::transition_rows(&fixture);
    assert_ne!(committed,before);
    let replay = repository::start_instance(&fixture.db,&fixture.owner,&command,&uuid::Uuid::new_v4().to_string(),
        &version.definition_id,version.version,&variables, None, None,repository::ProcessPlanInput::Supplied(&plan),at).unwrap();
    assert_eq!(replay,accepted);
    assert_eq!(call_tests::transition_rows(&fixture),committed);
}

