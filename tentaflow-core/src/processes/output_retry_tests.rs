// ============ File: output_retry_tests.rs - BPMN B4.5 applying an accepted Service result again: same result, current variables, no second execution ============

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityVerification, ProcessActivityIo, ProcessBodyModeling, ProcessDataObject, ProcessDataObjectReference, ProcessInstance, ProcessInstanceStatus, ProcessIoDataOutput, ProcessModel, ProcessOutputAssociation, ProcessRetryDenied, ProcessRetryKind};
use tokio_util::sync::CancellationToken;

use super::jobs;
use super::monitor_tests::{is_not_found, member};
use super::repository::{self, ProcessOperationDenied};
use super::runtime::test_support::*;

fn now() -> i64 {
    super::jobs::now_ms()
}

/// A Service step whose configured output association divides by `vars.divisor`:
/// with the divisor at its starting value 0 the mapping of the accepted result
/// fails, and changing the variable is what lets it succeed later.
fn model_with(
    flow_id: &str,
    output_expression: &str,
    verification: ActivityVerification,
) -> ProcessModel {
    let mut model = service_model(flow_id, verification);
    model.variables.insert("divisor".into(), json!(0));
    model.variables.insert("noise".into(), json!(0));
    model.variables.insert("mapped".into(), Value::Null);
    model.modeling = Some(ProcessBodyModeling {
        data_objects: vec![ProcessDataObject {
            id: "Object_Mapped".into(),
            name: None,
        }],
        data_object_references: vec![ProcessDataObjectReference {
            id: "Ref_Mapped".into(),
            name: None,
            data_object_ref: "Object_Mapped".into(),
            variable_binding_key: Some("mapped".into()),
        }],
        ..ProcessBodyModeling::default()
    });
    let service = model
        .nodes
        .iter_mut()
        .find(|node| node.id == "Service")
        .unwrap();
    service.activity_io = Some(ProcessActivityIo {
        data_inputs: Vec::new(),
        data_outputs: vec![ProcessIoDataOutput {
            id: "Output_Mapped".into(),
            name: None,
            value_expression: output_expression.into(),
        }],
        input_set_id: "InputSet_Service".into(),
        input_set: Vec::new(),
        output_set_id: "OutputSet_Service".into(),
        output_set: vec!["Output_Mapped".into()],
        input_associations: Vec::new(),
        output_associations: vec![ProcessOutputAssociation {
            id: "Association_Mapped".into(),
            source_output_id: "Output_Mapped".into(),
            target_object_ref_id: "Ref_Mapped".into(),
        }],
        coordinator_output: None,
    });
    model
}

struct Blocked {
    instance: ProcessInstance,
    job_id: String,
}

/// Runs the Service job to completion; its accepted result then fails to map.
async fn run_until_blocked(fixture: &Fixture, model: &ProcessModel, label: &str) -> Blocked {
    let started = start_model(fixture, model);
    let claim = repository::claim_job(&fixture.db, label, now())
        .unwrap()
        .unwrap();
    let job_id = claim.job.job_id.clone();
    jobs::execute_claimed(
        &fixture.db,
        fixture.dispatcher(),
        label,
        claim,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let instance =
        repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None).unwrap();
    assert_eq!(instance.status, ProcessInstanceStatus::Incident, "{label}");
    Blocked { instance, job_id }
}

fn set_divisor(fixture: &Fixture, instance_id: &str, divisor: i64) {
    let changed = fixture.db.write().unwrap().execute(
        "UPDATE bpmn_instances SET variables_json=json_set(variables_json,'$.divisor',?1) WHERE instance_id=?2",
        rusqlite::params![divisor, instance_id],
    ).unwrap();
    assert_eq!(changed, 1);
}

fn reload(fixture: &Fixture, instance_id: &str) -> ProcessInstance {
    repository::get_instance(&fixture.db, &fixture.owner, instance_id, None).unwrap()
}

#[tokio::test]
async fn only_the_initiator_applies_the_result_again_and_a_stranger_cannot_tell_it_exists() {
    let fixture = Fixture::new();
    let flow_id = flow(&fixture.db, &fixture.owner, &graph("who", None));
    let model = model_with(
        &flow_id,
        "10 / vars.divisor",
        ActivityVerification::Condition {
            expression: "true".into(),
        },
    );
    let blocked = run_until_blocked(&fixture, &model, "who-pass").await;
    set_divisor(&fixture, &blocked.instance.instance_id, 5);
    let monitor = member(&fixture, "auditor", "role-org-admin");
    let seen = repository::get_instance(&fixture.db, &monitor, &blocked.instance.instance_id, None)
        .unwrap();
    let incident = &seen.incidents[0];
    assert_eq!(
        (
            incident.can_retry,
            incident.retry.kind,
            incident.retry.denied_reason
        ),
        (
            false,
            ProcessRetryKind::OutputMapping,
            Some(ProcessRetryDenied::ViewOnly)
        )
    );
    let refused = repository::retry_job(
        &fixture.db,
        &monitor,
        &stamp("monitor"),
        &blocked.instance.instance_id,
        &blocked.job_id,
        seen.revision,
    ).map(|outcome| outcome.instance)
    .unwrap_err();
    assert!(
        refused.downcast_ref::<ProcessOperationDenied>().is_some(),
        "{refused}"
    );
    let stranger = member(&fixture, "stranger", "role-org-viewer");
    let hidden = repository::retry_job(
        &fixture.db,
        &stranger,
        &stamp("stranger"),
        &blocked.instance.instance_id,
        &blocked.job_id,
        seen.revision,
    ).map(|outcome| outcome.instance)
    .unwrap_err();
    assert!(is_not_found(&hidden), "{hidden}");
    assert_eq!(
        reload(&fixture, &blocked.instance.instance_id).status,
        ProcessInstanceStatus::Incident
    );
}

