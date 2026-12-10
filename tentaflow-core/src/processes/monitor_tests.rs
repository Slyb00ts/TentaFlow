// ============ File: monitor_tests.rs - BPMN B4.1 monitor reader: access grounds, redaction, list filters, token view ============

use serde_json::json;
use tentaflow_protocol::processes::ProcessInstanceAccess;

use super::repository::{self, ProcessActor, ProcessAuthorityDenied, ProcessOperationDenied};
use super::runtime::test_support::*;

pub(super) fn member(fixture: &Fixture, name: &str, role_id: &str) -> ProcessActor {
    let id = crate::db::repository::create_user_account(
        &fixture.db, name, "test-password-hash", name, &format!("{name}@example.test"),
    ).expect("create process user");
    crate::services::org::repo::add_membership(
        &fixture.db, crate::services::org::DEFAULT_ORG_ID, &id, role_id, &id,
    ).expect("grant organization membership");
    ProcessActor { org_id: crate::services::org::DEFAULT_ORG_ID.into(), user_id: id }
}

/// The product lets only the owner start an instance, so a different owner is
/// reached by moving the definition in the database.
pub(super) fn move_definition_to(fixture: &Fixture, definition_id: &str, owner: &ProcessActor) {
    fixture.db.write().unwrap().execute(
        "UPDATE bpmn_definitions SET owner_user_id=?1 WHERE definition_id=?2",
        rusqlite::params![owner.user_id, definition_id],
    ).unwrap();
}

pub(super) fn is_not_found(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ProcessAuthorityDenied>().is_some()
        && error.to_string().contains("not found")
}

fn waiting_instance(fixture: &Fixture) -> tentaflow_protocol::processes::ProcessInstance {
    let mut model = user_model(Some(&fixture.participant.user_id));
    model.variables.insert("customer_note".into(), json!("hunter2"));
    model.variables.insert("amount".into(), json!(42));
    start_model(fixture, &model)
}

#[test]
fn the_definition_owner_reads_a_foreign_instance_with_values_and_a_stranger_cannot() {
    let fixture = Fixture::new();
    let started = waiting_instance(&fixture);
    let steward = member(&fixture, "steward", "role-org-viewer");
    let stranger = member(&fixture, "stranger", "role-org-viewer");
    move_definition_to(&fixture, &started.definition_id, &steward);

    let seen = repository::get_instance(&fixture.db, &steward, &started.instance_id, None).unwrap();
    assert_eq!(seen.access, Some(ProcessInstanceAccess::Owner));
    assert!(!seen.variables_redacted);
    assert_eq!(seen.variables["customer_note"], "hunter2");
    assert!(!seen.can_cancel, "the owner reads and retries, only the initiator cancels");
    assert_eq!(repository::get_instance(&fixture.db, &fixture.owner, &started.instance_id, None)
        .unwrap().access, Some(ProcessInstanceAccess::Initiator));
    assert_eq!(repository::get_instance(&fixture.db, &fixture.participant, &started.instance_id, None)
        .unwrap().access, Some(ProcessInstanceAccess::Assignee));

    let events = repository::list_events(&fixture.db, &steward, &started.instance_id, 0, 50).unwrap().0;
    assert!(events.iter().any(|event| !event.data.is_null()));
    repository::get_scope(&fixture.db, &steward, &started.instance_id, &started.instance_id).unwrap();
    repository::get_instance_tokens(&fixture.db, &steward, &started.instance_id, None, None).unwrap();

    for error in [
        repository::get_instance(&fixture.db, &stranger, &started.instance_id, None).unwrap_err(),
        repository::list_events(&fixture.db, &stranger, &started.instance_id, 0, 50).unwrap_err(),
        repository::get_scope(&fixture.db, &stranger, &started.instance_id, &started.instance_id).unwrap_err(),
        repository::get_instance_tokens(&fixture.db, &stranger, &started.instance_id, None, None).unwrap_err(),
    ] {
        assert!(is_not_found(&error), "{error}");
    }
}

#[test]
fn a_monitor_reads_names_and_types_never_values_and_cannot_operate() {
    let fixture = Fixture::new();
    let started = waiting_instance(&fixture);
    let monitor = member(&fixture, "auditor", "role-org-admin");

    let seen = repository::get_instance(&fixture.db, &monitor, &started.instance_id, None).unwrap();
    assert_eq!(seen.access, Some(ProcessInstanceAccess::Monitor));
    assert!(seen.variables_redacted);
    assert_eq!(seen.variables, json!({"customer_note": "string", "amount": "number"}));
    assert!(!seen.can_cancel && !seen.can_retry);
    assert!(!serde_json::to_string(&seen).unwrap().contains("hunter2"));

    let (_, variables, _, scope_access) = repository::get_scope(
        &fixture.db, &monitor, &started.instance_id, &started.instance_id).unwrap();
    assert_eq!(scope_access, ProcessInstanceAccess::Monitor);
    assert_eq!(variables, json!({"customer_note": "string", "amount": "number"}));
    let (events, _, _, access) = repository::list_events(&fixture.db, &monitor, &started.instance_id, 0, 50).unwrap();
    assert_eq!(access, ProcessInstanceAccess::Monitor);
    assert!(!events.is_empty() && events.iter().all(|event| event.data.is_null()));

    let retry = repository::retry_job(&fixture.db, &monitor, &stamp("monitor retry"),
        &started.instance_id, "any-job", seen.revision).map(|outcome| outcome.instance).unwrap_err();
    assert!(retry.downcast_ref::<ProcessOperationDenied>().is_some(), "{retry}");
    assert!(repository::cancel_instance(&fixture.db, &monitor, &stamp("monitor cancel"),
        &started.instance_id, seen.revision).is_err());
    let task = repository::get_user_task(&fixture.db, &monitor, &started.instance_id,
        &started.user_tasks[0].user_task_id).unwrap_err();
    assert!(task.to_string().contains("not found"), "{task}");
}

#[test]
fn only_a_participant_may_send_a_message_into_the_instance() {
    let fixture = Fixture::new();
    let started = waiting_instance(&fixture);
    let steward = member(&fixture, "steward", "role-org-viewer");
    let monitor = member(&fixture, "auditor", "role-org-admin");
    move_definition_to(&fixture, &started.definition_id, &steward);
    let can_send = |actor: &ProcessActor| repository::get_instance(&fixture.db, actor, &started.instance_id, None)
        .unwrap().can_send_message;
    assert_eq!(can_send(&fixture.participant), Some(true));
    assert_eq!(can_send(&steward), Some(false));
    assert_eq!(can_send(&monitor), Some(false));
    move_definition_to(&fixture, &started.definition_id, &fixture.owner);
    assert_eq!(can_send(&fixture.owner), Some(true));
}

#[test]
fn a_member_of_another_organization_cannot_read_the_model_even_as_a_monitor() {
    let fixture = Fixture::new();
    let started = waiting_instance(&fixture);
    let other = crate::services::org::repo::create_organization(
        &fixture.db, "Other organization", "other-organization", None, None, None, None,
    ).expect("second active organization");
    let id = crate::db::repository::create_user_account(
        &fixture.db, "outsider", "test-password-hash", "outsider", "outsider@example.test",
    ).expect("create outsider");
    crate::services::org::repo::add_membership(&fixture.db, &other.org_id, &id, "role-org-admin", &id)
        .expect("outsider joins the other organization");
    let outsider = ProcessActor { org_id: other.org_id.clone(), user_id: id };

    let error = repository::get_instance_model(&fixture.db, &outsider, &started.instance_id).unwrap_err();
    assert!(is_not_found(&error), "{error}");
    assert!(is_not_found(&repository::get_instance_tokens(
        &fixture.db, &outsider, &started.instance_id, None, None).unwrap_err()));
}
