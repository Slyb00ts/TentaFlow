// ============ File: repetition_capacity_tests.rs - file-backed repetition byte admission regressions ============

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ProcessInstanceStatus, ProcessRepetitionGroupStatus, ProcessRepetitionOccurrenceStatus, ProcessUserTaskStatus};

use super::repetition_tests::sequential_human_model;
use super::repository::{self, RuntimePlan};
use super::runtime::{self, test_support::{human_input, stamp, start_model, Fixture}};

pub(super) fn physical_retained_bytes(fixture: &Fixture, group_id: &str) -> u64 {
    let conn = fixture.db.read().unwrap();
    let bytes: i64 = conn.query_row(
        "SELECT length(CAST(g.entry_variables_json AS BLOB))
            +COALESCE(length(CAST(g.frozen_collection_json AS BLOB)),0)
            +COALESCE(length(CAST(g.loop_state_json AS BLOB)),0)
            +COALESCE((SELECT SUM(length(CAST(o.item_json AS BLOB))
                +length(CAST(o.input_variables_json AS BLOB))
                +COALESCE(length(CAST(o.aggregate_item_json AS BLOB)),0)
                +COALESCE(length(CAST(o.state_patch_json AS BLOB)),0)
                +COALESCE(length(CAST(o.state_after_json AS BLOB)),0))
                FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id),0)
            +COALESCE((SELECT SUM(length(CAST(j.input_json AS BLOB))
                +COALESCE(length(CAST(j.result_json AS BLOB)),0)) FROM bpmn_jobs j
                WHERE j.instance_id=g.instance_id AND j.job_id IN
                (SELECT o.job_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(length(CAST(v.observed_result_json AS BLOB)))
                FROM bpmn_service_invocations v
                WHERE v.instance_id=g.instance_id AND v.job_id IN
                (SELECT o.job_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(length(CAST(t.outputs_json AS BLOB))) FROM bpmn_user_tasks t
                WHERE t.instance_id=g.instance_id AND t.user_task_id IN
                (SELECT o.user_task_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id
                 UNION SELECT o.verification_user_task_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(COALESCE(length(CAST(m.payload_json AS BLOB)),0))
                FROM bpmn_messages m WHERE m.source_instance_id=g.instance_id
                AND m.source_activation_id IN (SELECT o.token_id FROM bpmn_repetition_occurrences o
                    WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(COALESCE(length(CAST(s.message_name AS BLOB)),0)
                +COALESCE(length(CAST(s.correlation_key AS BLOB)),0))
                FROM bpmn_event_subscriptions s WHERE s.instance_id=g.instance_id
                AND s.token_id IN (SELECT o.token_id FROM bpmn_repetition_occurrences o
                    WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(length(CAST(s.local_variables_json AS BLOB)))
                FROM bpmn_scopes s WHERE s.instance_id=g.instance_id
                AND s.parent_token_id IN (SELECT o.token_id FROM bpmn_repetition_occurrences o
                    WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(length(CAST(i.variables_json AS BLOB)))
                FROM bpmn_calls c JOIN bpmn_instances i ON i.instance_id=c.child_instance_id
                WHERE c.parent_instance_id=g.instance_id
                AND c.parent_token_id IN (SELECT o.token_id FROM bpmn_repetition_occurrences o
                    WHERE o.group_id=g.group_id)),0)
            +COALESCE((SELECT SUM(length(CAST(e.data_json AS BLOB))) FROM bpmn_events e
                WHERE e.instance_id=g.instance_id AND (
                    json_extract(e.data_json,'$.group_id')=g.group_id
                    OR e.event_id IN (SELECT o.accepted_source_event_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id
                        UNION SELECT o.approval_event_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id)
                    OR (e.kind='service_claimed' AND json_extract(e.data_json,'$.job_id') IN
                        (SELECT o.job_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id))
                )),0)
            +COALESCE((SELECT SUM(length(CAST(i.message AS BLOB))) FROM bpmn_incidents i
                WHERE i.instance_id=g.instance_id AND (i.incident_id=g.terminal_incident_id
                    OR i.job_id IN (SELECT o.job_id FROM bpmn_repetition_occurrences o WHERE o.group_id=g.group_id))),0)
            FROM bpmn_repetition_groups g WHERE g.group_id=?1",
        [group_id], |row| row.get(0),
    ).unwrap();
    u64::try_from(bytes).unwrap()
}

fn measured_retained_bytes(fixture: &Fixture, instance_id: &str) -> u64 {
    let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner, instance_id).unwrap();
    snapshot.repetition_groups.iter().map(|group| {
        let physical = physical_retained_bytes(fixture, &group.group_id);
        assert_eq!(group.retained_bytes, physical, "retained counter differs from UTF-8 SQL bytes");
        physical
    }).sum()
}

fn open_work(snapshot: &repository::RuntimeSnapshot) -> (String, u32, String) {
    let occurrence = snapshot.repetition_occurrences.iter()
        .filter(|row| row.status == ProcessRepetitionOccurrenceStatus::Active
            && row.user_task_id.as_ref().is_some_and(|task_id|
                snapshot.user_tasks.iter().any(|task|
                    task.user_task_id == *task_id
                        && task.status == ProcessUserTaskStatus::Open)))
        .min_by_key(|row| (row.ordinal, row.group_id.as_str()))
        .expect("actual open repetition occurrence");
    let task_id = occurrence.user_task_id.as_ref().expect("actual repeated Work task");
    assert!(snapshot.user_tasks.iter().any(|task|
        task.user_task_id == *task_id && task.status == ProcessUserTaskStatus::Open));
    (occurrence.group_id.clone(), occurrence.ordinal, task_id.clone())
}

fn planned_completion(snapshot: &repository::RuntimeSnapshot,
    task_id: &str, command: &repository::CommandStamp, outputs: &Value, at_ms: i64) -> RuntimePlan {
    runtime::plan_user_completion(snapshot, task_id, outputs, None, at_ms,
        human_input(snapshot, task_id, command), None).unwrap()
}

fn assert_rejected_unchanged(fixture: &Fixture, instance_id: &str,
    snapshot: &repository::RuntimeSnapshot, task_id: &str,
    command: &repository::CommandStamp, outputs: &Value, plan: &RuntimePlan, at_ms: i64,
    before: &[Vec<Vec<rusqlite::types::Value>>]) {
    assert!(repository::complete_user_task(&fixture.db, &fixture.owner, command,
        instance_id, task_id, snapshot.instance.revision, outputs, None, repository::ProcessPlanInput::Supplied(plan), at_ms).is_err());
    assert_eq!(super::call_tests::transition_rows(fixture), before);
}

#[test]
fn aggregate_limit_retains_two_accepted_sources_and_rejects_forged_finite_codes() {
    let fixture = Fixture::new();
    let started = start_model(&fixture,
        &sequential_human_model(&fixture.owner.user_id, 2));
    let evidence = "é".repeat(72_500);
    for ordinal in 0..2 {
        let snapshot = repository::runtime_snapshot(&fixture.db, &fixture.owner,
            &started.instance_id).unwrap();
        let (_, _, task_id) = open_work(&snapshot);
        let outputs = json!({"answer":ordinal,"evidence":evidence});
        assert!(serde_json::to_vec(&outputs).unwrap().len() < 256 * 1024);
        let command = stamp("accept genuine large Work output");
        let at_ms = chrono::Utc::now().timestamp_millis();
        let canonical = planned_completion(&snapshot, &task_id,
            &command, &outputs, at_ms);
        if ordinal == 1 {
            let before = super::call_tests::transition_rows(&fixture);
            for both_codes in [false, true] {
                let mut forged = canonical.clone();
                let blocked = forged.events.iter_mut().find(|event|
                    event.kind == "repetition_group_blocked").unwrap();
                assert_eq!(blocked.data["code"], "REPETITION_AGGREGATE_LIMIT");
                blocked.data["code"] = json!("REPETITION_MAPPING_FAILED");
                if both_codes {
                    forged.add_incidents.iter_mut().find(|incident|
                        incident.code == "REPETITION_AGGREGATE_LIMIT").unwrap().code =
                        "REPETITION_MAPPING_FAILED".into();
                }
                assert_rejected_unchanged(&fixture, &started.instance_id, &snapshot,
                    &task_id, &command, &outputs, &forged, at_ms, &before);
            }
        }
        repository::complete_user_task(&fixture.db, &fixture.owner, &command,
            &started.instance_id, &task_id, snapshot.instance.revision,
            &outputs, None, repository::ProcessPlanInput::Supplied(&canonical), at_ms).unwrap();
        if ordinal == 1 {
            let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
            let committed_rows = super::call_tests::transition_rows(&fixture);
            repository::complete_user_task(&reopened, &fixture.owner, &command,
                &started.instance_id, &task_id, snapshot.instance.revision,
                &outputs, None, repository::ProcessPlanInput::Supplied(&canonical), at_ms).unwrap();
            assert_eq!(super::call_tests::transition_rows(&fixture), committed_rows);
        }
    }
    let reopened = crate::db::init(&fixture.directory.path().join("processes.db")).unwrap();
    let persisted = repository::runtime_snapshot(&reopened, &fixture.owner,
        &started.instance_id).unwrap();
    assert_eq!(persisted.instance.status, ProcessInstanceStatus::Incident);
    assert_eq!(persisted.repetition_groups[0].status, ProcessRepetitionGroupStatus::Incident);
    assert_eq!(persisted.repetition_groups[0].completed_count, 2);
    assert_eq!(persisted.repetition_occurrences.iter().filter(|row|
        row.status == ProcessRepetitionOccurrenceStatus::Completed).count(), 2);
    assert_eq!(persisted.instance.variables["results"], json!([]));
    assert!(!persisted.tokens.iter().any(|token| token.node_id == "End_1"));
    assert!(persisted.user_tasks.iter().all(|task|
        task.status != ProcessUserTaskStatus::Open));
    assert!(persisted.incidents.iter().any(|incident|
        incident.code == "REPETITION_AGGREGATE_LIMIT"));
    let (events, _, _, _) = repository::list_events(&reopened, &fixture.owner,
        &started.instance_id, 0, 100).unwrap();
    assert_eq!(events.iter().filter(|event| event.kind == "user_task_completed").count(), 2);
    assert_eq!(events.iter().filter(|event| event.kind == "repetition_group_blocked"
        && event.data["code"] == "REPETITION_AGGREGATE_LIMIT").count(), 1);
    measured_retained_bytes(&fixture, &started.instance_id);
}

