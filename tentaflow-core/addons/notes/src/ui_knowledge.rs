// ============ File: ui_knowledge.rs - Core knowledge handles and local document navigation in Notes ============

use serde_json::{json, Value as JsonValue};
use tentaflow_addon_sdk::ui_v1::{
    bound, state_path, BindSpec, ButtonVariant, Component, EventKind, Handler, IconName,
    KnowledgeView, LocalAction, StateCondition, StateEntry, Toggle, TogglePosition, ToggleSize,
    Tone, Value,
};
use tentaflow_addon_sdk::{
    knowledge_set_graph, knowledge_status, knowledge_view, KnowledgeFilter, KnowledgeViewInput,
    KnowledgeViewKind,
};

use crate::errors::NotesError;
use crate::index::COLLAB_STORE;
use crate::ui::{
    backend_handler, button, entry, fail, local, on, open_note_handler, row, send_state_patch,
    set_op, t, tested, text, with_visible_bound, UI_GRAPH_PROJECTS, UI_LIST_SELECTED,
    UI_LOCAL_GRAPH,
};

const GRAPH: &str = "knowledge.graph";
pub(crate) const CAN_FEDERATE: &str = "knowledge.can_federate";
pub(crate) const CAN_PROJECTS: &str = "knowledge.can_projects";
const CAN_SET_GRAPH: &str = "knowledge.can_set_graph";
const ENABLED: &str = "knowledge.graph_enabled";

pub(crate) fn initial_graph_state() -> Vec<StateEntry> {
    vec![
        entry(tentaflow_addon_sdk::PROJECT_ACCESS_REVISION, text("")),
        entry(GRAPH, Value::Null),
        entry(CAN_FEDERATE, Value::Bool(false)),
        entry(CAN_PROJECTS, Value::Bool(false)),
        entry(ENABLED, Value::Bool(false)),
        entry(CAN_SET_GRAPH, Value::Bool(false)),
    ]
}

/// Search and graph controls share the same capability snapshot.
pub(crate) fn send_readiness(projects_only: bool) -> Result<(), NotesError> {
    let directory = match tentaflow_addon_sdk::projects_for_user() {
        Err(tentaflow_addon_sdk::AbiError::Permission) => Ok(Vec::new()),
        result => result,
    };
    let projects_result =
        crate::projects::publish(directory.as_deref().unwrap_or_default(), !projects_only);
    let projects = directory.as_ref().is_ok_and(|rows| !rows.is_empty());
    let status = knowledge_status(COLLAB_STORE, Vec::new());
    let federate = projects && status.as_ref().is_ok_and(|s| s.can_federate);
    let mut readiness = vec![
        set_op(CAN_PROJECTS, Value::Bool(projects)),
        set_op(CAN_FEDERATE, Value::Bool(federate)),
    ];
    match status {
        Ok(status) if !projects_only => readiness.extend([
            set_op(ENABLED, Value::Bool(status.graph_enabled)),
            set_op(CAN_SET_GRAPH, Value::Bool(status.can_set_graph)),
        ]),
        Ok(_) => {}
        Err(e) => crate::ui::log_error(&NotesError::from_host("knowledge status", e)),
    }
    send_state_patch(readiness);
    projects_result?;
    directory
        .map(|_| ())
        .map_err(|e| NotesError::from_host("project directory", e))
}

/// Only a document of the addon's own source can fill the local selection.
/// Its open action is the same one as for a resolved wiki-link.
pub(crate) fn knowledge_component(id: &str, path: &str, controls: bool) -> Component {
    let mut view = KnowledgeView {
        handle_path: state_path(path),
        controls,
    }
    .into_component(id)
    .expect("KnowledgeView encode");
    view.bind = Some(BindSpec::TwoWay {
        path: state_path(UI_LIST_SELECTED),
    });
    view.handlers = Some(on(
        EventKind::NodeClick,
        open_note_handler(bound(UI_LIST_SELECTED)),
    ));
    tested(view, id)
}

fn reload() -> Handler {
    backend_handler("graph_refresh", Vec::new(), &[UI_GRAPH_PROJECTS])
}

/// A hidden tab keeps its live subscription. Only a first open, a change
/// of the source set or an explicit reload needs another Core handle.
pub(crate) fn refresh_handler() -> Handler {
    local(LocalAction::Conditional {
        when: StateCondition::IsFalsy {
            path: state_path(GRAPH),
        },
        then: Box::new(reload()),
        else_branch: None,
    })
}

pub(crate) fn toggle(id: &str, path: &str, label: &str) -> Component {
    let mut toggle = Toggle {
        bind_path: state_path(path),
        label: Some(t(label)),
        hint: None,
        size: ToggleSize::Sm,
        tone: Tone::Primary,
        disabled: None,
        label_position: TogglePosition::Trailing,
    }
    .into_component(id)
    .expect("Toggle encode");
    toggle.bind = Some(BindSpec::TwoWay {
        path: state_path(path),
    });
    tested(toggle, id)
}

pub(crate) fn graph_view_component() -> Component {
    let mut projects = toggle(
        "ws-graph-projects",
        UI_GRAPH_PROJECTS,
        "notes.graph.projects",
    );
    projects.handlers = Some(on(EventKind::Change, reload()));
    let mut indexing = toggle("ws-graph-index", ENABLED, "notes.graph.index");
    indexing.handlers = Some(on(
        EventKind::Change,
        backend_handler("graph_setting", Vec::new(), &[]),
    ));
    let header = row(
        "ws-graph-scope",
        vec![
            with_visible_bound(projects, CAN_FEDERATE),
            with_visible_bound(indexing, CAN_SET_GRAPH),
            button(
                "ws-graph-reload",
                t("notes.graph.reload"),
                ButtonVariant::Ghost,
                Tone::Neutral,
                Some(IconName::Refresh),
                reload(),
            ),
        ],
    );
    crate::ui_workspace::full_height_column(
        "ws-graph",
        vec![header, knowledge_component("ws-graph-view", GRAPH, true)],
        None,
    )
}

pub(crate) fn local_graph(id: &str) -> Component {
    knowledge_component("ws-ctx-graph", &format!("{UI_LOCAL_GRAPH}.{id}"), false)
}

/// Ask for all three hops at once. The graph starts at one hop and
/// changes depth entirely within its existing visibility mask.
pub(crate) fn graph_handle(center: Option<String>, projects: bool) -> Result<String, NotesError> {
    let federate = federate(projects)?;
    let local = center.is_some();
    knowledge_view(&KnowledgeViewInput {
        source: COLLAB_STORE.into(),
        kind: KnowledgeViewKind::Graph,
        query: String::new(),
        center,
        depth: if local { 3 } else { 0 },
        limit: if local { 500 } else { 50_000 },
        federate,
        filter: KnowledgeFilter::default(),
    })
    .map_err(|e| NotesError::from_host("graph view", e))
}

pub(crate) fn federate(projects: bool) -> Result<bool, NotesError> {
    Ok(projects
        && knowledge_status(COLLAB_STORE, Vec::new())
            .map_err(|e| NotesError::from_host("knowledge status", e))?
            .can_federate)
}

pub(crate) fn action_graph_setting(params: &JsonValue) -> JsonValue {
    let Some(enabled) = params.get("value").and_then(JsonValue::as_bool) else {
        return crate::ui::fail_key("notes.client.invalid");
    };
    match knowledge_set_graph(COLLAB_STORE, enabled) {
        Ok(()) => {
            send_state_patch(vec![set_op(ENABLED, Value::Bool(enabled))]);
            json!({"ok": true})
        }
        Err(e) => {
            if let Ok(status) = knowledge_status(COLLAB_STORE, Vec::new()) {
                send_state_patch(vec![
                    set_op(ENABLED, Value::Bool(status.graph_enabled)),
                    set_op(CAN_SET_GRAPH, Value::Bool(status.can_set_graph)),
                ]);
            }
            fail(&NotesError::from_host("graph indexing", e))
        }
    }
}

pub(crate) fn action_graph_refresh(params: &JsonValue) -> JsonValue {
    let projects = params
        .get(UI_GRAPH_PROJECTS)
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    match graph_handle(None, projects) {
        Ok(handle) => {
            send_state_patch(vec![set_op(GRAPH, text(&handle))]);
            json!({"ok": true})
        }
        Err(e) => {
            send_state_patch(vec![set_op(GRAPH, Value::Null)]);
            fail(&e)
        }
    }
}
