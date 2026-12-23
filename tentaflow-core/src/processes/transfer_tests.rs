// ============ File: transfer_tests.rs - a process carried from one server to another ============

use std::collections::{BTreeMap, HashSet};

use tentaflow_protocol::processes::{
    ProcessCallActivity, ProcessCallTarget, ProcessCallableReference, ProcessDefinition,
    ProcessModel, ProcessNodeKind,
};

use super::monitor_tests::member;
use super::repository::{self, ProcessActor};
use super::runtime::test_support::{stamp, user_model, Fixture};
use super::{model, transfer};
use crate::services::config_bundle::preview::{Here, Preview};
use crate::services::config_bundle::{self, items, process, ConfigBundle};

fn save(server: &Fixture, name: &str, model: &ProcessModel) -> ProcessDefinition {
    let (db, owner) = (&server.db, &server.owner);
    repository::save_definition(db, owner, &stamp(name), None, 0, name, "", model).unwrap()
}

fn publish(server: &Fixture, definition_id: &str) {
    let (draft, _) = repository::get_definition(&server.db, &server.owner, definition_id).unwrap();
    let (db, owner, revision) = (&server.db, &server.owner, draft.draft_revision);
    repository::publish_definition(
        db, owner, &stamp("publish"), definition_id, revision, &[], None, "",
    )
    .unwrap();
}

/// The task of `assignee`, then a call of version 1 of `called`.
fn calling_model(assignee: &ProcessActor, called: &ProcessDefinition) -> ProcessModel {
    let mut model = user_model(Some(&assignee.user_id));
    model.nodes[1].name = "Check the invoice".into();
    let last = model.nodes.len() - 1;
    let mut call = model.nodes[last].clone();
    call.id = "Call_1".into();
    call.name = "Accept".into();
    call.kind = ProcessNodeKind::CallActivity(ProcessCallActivity {
        target: ProcessCallTarget::PublishedBody {
            definition_id: called.definition_id.clone(),
            version: 1,
            called_element: ProcessCallableReference {
                namespace_uri: "https://tentaflow.app/bpmn/1".into(),
                process_id: called.model.process_id.clone(),
            },
        },
        input_mapping: BTreeMap::new(),
        output_mapping: BTreeMap::new(),
    });
    let end = model.nodes[last].id.clone();
    let arrow = model.sequence_flows.iter_mut().find(|flow| flow.target_id == end).unwrap();
    arrow.target_id = "Call_1".into();
    let mut onwards = arrow.clone();
    (onwards.id, onwards.source_id, onwards.target_id) = ("Flow_call".into(), "Call_1".into(), end);
    onwards.condition = None;
    model.sequence_flows.push(onwards);
    model.nodes.insert(last, call);
    model
}

fn exported(server: &Fixture) -> ConfigBundle {
    let org_id = &server.owner.org_id;
    config_bundle::export_bundle(&server.db, "source", org_id, &|_, _| false).unwrap().bundle
}

fn preview(server: &Fixture, bundle: &ConfigBundle) -> Preview {
    let org_id = &server.owner.org_id;
    let here = Here::read(&server.db, "target", org_id, &|_, _| false, HashSet::new()).unwrap();
    here.preview(bundle).unwrap()
}

fn needs(preview: &Preview, definition_id: &str) -> Vec<(String, String, String)> {
    let entry = preview.find(&format!("process:{definition_id}")).expect("the process");
    let needs = entry.needs.iter().cloned();
    needs.map(|need| (need.kind, need.name, need.block)).collect()
}

fn need(kind: &str, name: &str, step: &str) -> (String, String, String) {
    (kind.into(), name.into(), step.into())
}

fn bring(server: &Fixture, bundle: &ConfigBundle, definition_id: &str) {
    let mut items = bundle.items.iter();
    let item = items.find(|item| item.kind == items::PROCESS && item.key == definition_id).unwrap();
    let model = process::model(item).unwrap();
    let (db, owner) = (&server.db, &server.owner);
    transfer::save_draft(db, owner, definition_id, &item.name, "", &model, None).unwrap();
}

#[test]
fn a_process_reaches_another_server_as_a_draft_and_says_what_is_missing() {
    let (source, target) = (Fixture::new(), Fixture::new());
    let anna = member(&source, "anna", "role-org-viewer");
    let called = save(&source, "Acceptance", &model::starter_model());
    publish(&source, &called.definition_id);
    // Work in progress: what runs is carried, not this.
    let mut unfinished = called.model.clone();
    unfinished.nodes[0].name = "Unfinished".into();
    let revision = repository::get_definition(&source.db, &source.owner, &called.definition_id)
        .unwrap().0.draft_revision;
    repository::save_definition(
        &source.db, &source.owner, &stamp("later"), Some(&called.definition_id), revision,
        "Acceptance", "", &unfinished,
    )
    .unwrap();
    let caller = save(&source, "Invoice", &calling_model(&anna, &called));

    let bundle = exported(&source);
    assert!(!serde_json::to_string(&bundle).unwrap().contains("Unfinished"));
    let before = preview(&target, &bundle);
    assert_eq!(needs(&before, &called.definition_id), [need("publish_process", "", "")]);
    let missing = [
        need("users", "anna", "Check the invoice"),
        need("process_versions", "Acceptance (1)", "Accept"),
    ];
    assert_eq!(needs(&before, &caller.definition_id), missing);

    bring(&target, &bundle, &called.definition_id);
    bring(&target, &bundle, &caller.definition_id);
    let (draft, _) =
        repository::get_definition(&target.db, &target.owner, &called.definition_id).unwrap();
    assert_eq!((draft.published_version, draft.model), (None, called.model.clone()));

    // The same content published here is the version the step means; another one
    // under the same number is not.
    publish(&target, &called.definition_id);
    let mut changed = bundle.clone();
    let caller_here = changed.items.iter_mut().find(|item| item.key == caller.definition_id);
    caller_here.unwrap().data["description"] = "Changed on the source".into();
    assert_eq!(needs(&preview(&target, &changed), &caller.definition_id), missing[..1]);
    let version = changed.names.iter_mut().find(|named| named.source == "process_versions");
    version.unwrap().content = "another".into();
    assert_eq!(needs(&preview(&target, &changed), &caller.definition_id), missing);
}

#[test]
fn an_import_replaces_the_draft_of_another_owner_but_no_later_change() {
    let server = Fixture::new();
    let admin = member(&server, "office", "role-org-admin");
    let mine = save(&server, "Holiday", &model::starter_model());
    publish(&server, &mine.definition_id);
    let mut incoming = mine.model.clone();
    incoming.nodes[0].name = "Request".into();
    let import = |seen| {
        let (db, id) = (&server.db, &mine.definition_id);
        transfer::save_draft(db, &admin, id, "Holiday", "", &incoming, Some(seen))
    };

    import(&mine.model).unwrap();
    let (held, _) =
        repository::get_definition(&server.db, &server.owner, &mine.definition_id).unwrap();
    assert_eq!((held.published_version, &held.model), (Some(1), &incoming));
    let error = import(&mine.model).unwrap_err();
    assert_eq!(error.to_string(), "import.changed_here");

    let (db, owner, revision) = (&server.db, &server.owner, held.draft_revision);
    let archive = stamp("archive");
    repository::archive_definition(db, owner, &archive, &mine.definition_id, revision, true)
        .unwrap();
    let error = import(&incoming).unwrap_err();
    assert_eq!(error.to_string(), "import.process_closed");
}
