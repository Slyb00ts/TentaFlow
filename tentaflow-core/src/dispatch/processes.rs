// ============ File: processes.rs - private BPMN authoring and current-participant process commands ============

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::processes::{
    PinnedFlowInfo, ProcessNodeKind, ProcessOptionAgent, ProcessOptionBlock, ProcessOptionFlow,
    ProcessOptionTool, ProcessOptionUser, ProcessPayload as P, ProcessSimulationClock, ProcessSimulationEvent,
    ProcessSimulationSource, ProcessSimulationTraceStep, ProcessSimulationView,
    ServiceImplementation, ServiceImplementationKind,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode, SessionAuth};

use super::HandlerContext;
use crate::flow_engine::dispatcher::{DispatchError, FlowDispatcher};
use crate::processes::agent_pin::AgentPinError;
use crate::processes::human_tasks::{commands as tasks, TaskRefusal};
use crate::processes::{bpmn, repository, runtime, simulation};
use repository::{CommandStamp, PinnedServiceSnapshot, ProcessActor};

/// The refusals an ordinary person meets, as the reasons the console words.
static REFUSALS: [(&str, &str); 4] = [
    ("processes.monitor permission required", super::NO_RIGHT),
    ("only process initiator", "process_starter_only"),
    ("user task is not currently completable", "process_task_not_open"),
    ("process actor is not active", "not_in_organization"),
];

/// Refuses with `message`, and with its reason when it is one of `REFUSALS`.
fn refused(message: String) -> ProtocolError {
    let reason = REFUSALS.iter().find(|(begins, _)| message.starts_with(begins));
    let answer = ProtocolError::new(ProtocolErrorCode::PolicyDenied, message);
    match reason {
        Some((_, code)) => answer.because(*code, [("", ""); 0]),
        None => answer,
    }
}

pub(super) fn error(error: anyhow::Error) -> ProtocolError {
    let message = error.to_string();
    // A coded refusal is worded by the client, so its code comes first: its log
    // form may hold any name, also one the rules below would read as something else.
    if let Some(refusal) = error.downcast_ref::<TaskRefusal>() {
        let answer = if refusal.denied {
            ProtocolError::new(ProtocolErrorCode::PolicyDenied, refusal.to_string())
        } else {
            ProtocolError::bad_request(refusal.to_string())
        };
        return answer.because(refusal.code, refusal.params.clone());
    }
    // A refusal of the simulation carries its stable code at the start of the message;
    // routing it by the words of its detail would lose the code.
    if error.downcast_ref::<simulation::SimulationServiceError>().is_some()
        || error.downcast_ref::<simulation::SimulationUnsupportedActivity>().is_some()
    {
        return ProtocolError::bad_request(message);
    }
    if error.downcast_ref::<repository::ProcessOperationDenied>().is_some() {
        return refused(message);
    }
    if message.contains("not found") || message.contains("Query returned no rows") {
        return ProtocolError::not_found("process resource not found");
    }
    if message.contains("not active")
        || message.contains("not the initiator")
        || message.contains("only process")
        || message.contains("not currently completable")
        || message.contains("access denied")
    {
        return refused(message);
    }
    if error.downcast_ref::<rusqlite::Error>().is_some()
        || error.downcast_ref::<crate::db::DbError>().is_some()
    {
        tracing::error!(error = %error, "process database operation failed");
        return ProtocolError::internal("process database operation failed");
    }
    ProtocolError::bad_request(message)
}

fn actor(ctx: &HandlerContext) -> Result<ProcessActor, ProtocolError> {
    let SessionAuth::UserSession { user_id, .. } = &ctx.session else {
        return Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "a user session is required",
        ));
    };
    let user_id = uuid::Uuid::from_bytes(*user_id).to_string();
    let scope = ctx
        .org_context
        .as_ref()
        .filter(|scope| scope.user_id == user_id)
        .ok_or_else(|| {
            ProtocolError::new(
                ProtocolErrorCode::AuthRequired,
                "a current organization is required",
            )
        })?;
    let current = crate::db::repository::get_user_account_by_id(&ctx.state.db, &user_id)
        .map_err(error)?
        .filter(|user| user.is_active)
        .ok_or_else(|| {
            ProtocolError::new(ProtocolErrorCode::PolicyDenied, "the account is not active")
        })?;
    crate::services::rbac::resolve_org_context(&ctx.state.db, &current.id, Some(&scope.org_id))
        .map_err(|_| {
            ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "the account is not a current organization member",
            )
        })?;
    let org = crate::services::org::repo::get_organization(&ctx.state.db, &scope.org_id)
        .map_err(|error| ProtocolError::internal(error.to_string()))?
        .filter(|org| org.status == "active")
        .ok_or_else(|| {
            ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "the organization is not active",
            )
        })?;
    Ok(ProcessActor {
        org_id: org.org_id,
        user_id,
    })
}

fn dispatcher(ctx: &HandlerContext) -> Result<&std::sync::Arc<FlowDispatcher>, ProtocolError> {
    ctx.state
        .router
        .flow_dispatcher()
        .ok_or_else(|| ProtocolError::internal("the flow executor is unavailable"))
}

pub(super) fn stamp(payload: &P, command_id: &str) -> Result<CommandStamp, ProtocolError> {
    uuid::Uuid::parse_str(command_id)
        .map_err(|_| ProtocolError::bad_request("command_id must be a UUID"))?;
    Ok(CommandStamp {
        command_id: command_id.to_owned(),
        request_hash: repository::request_hash(payload).map_err(error)?,
    })
}

fn simulation_view(view: simulation::SimulationView) -> Result<ProcessSimulationView, anyhow::Error> {
    Ok(ProcessSimulationView {
        simulation_id: view.simulation_id,
        source: ProcessSimulationSource {
            simulation_id: view.source.simulation_id,
            definition_id: view.source.definition_id,
            version: view.source.version,
            model_sha256: view.source.model_sha256,
            selected_process_id: view.source.selected_process_id,
            start_node_id: view.source.start_node_id,
        },
        clock: ProcessSimulationClock {
            start_ms: view.clock.start_ms,
            now_ms: view.clock.now_ms,
            horizon_ms: view.clock.horizon_ms,
            tick_duration_ms: view.clock.tick_duration_ms,
            step_index: view.clock.step_index,
            revision: view.clock.revision,
        },
        instance: view.instance,
        user_tasks: view.user_tasks,
        timers: view.timers,
        incidents: view.incidents,
        events: view
            .events
            .into_iter()
            .map(|event| ProcessSimulationEvent {
                event_id: event.event_id,
                seq: event.seq,
                at_ms: event.at_ms,
                kind: event.kind,
                node_id: event.node_id,
                actor_user_id: event.actor_user_id,
                data: event.data,
                scope_id: event.scope_id,
                instance_id: event.instance_id,
                node_name: event.node_name,
            })
            .collect(),
        trace_steps: view
            .trace_steps
            .into_iter()
            .map(|step| ProcessSimulationTraceStep {
                trace_step_id: step.trace_step_id,
                ordinal: step.ordinal,
                action: step.action,
                at_ms: step.at_ms,
                request_sha256: step.request_sha256,
                result_sha256: step.result_sha256,
                data: step.data,
            })
            .collect(),
        service_waits: view.service_waits,
        subscriptions: view.subscriptions,
        messages: view.messages,
        scopes: view.scopes,
        repetition_groups: view.repetition_groups,
        repetition_occurrences: view.repetition_occurrences,
        instances: view.instances,
        calls: view.calls,
        activity_io_witnesses: view
            .activity_io_witnesses
            .into_iter()
            .map(|witness| serde_json::to_value(witness).map_err(anyhow::Error::from))
            .collect::<Result<Vec<_>, _>>()?,
        events_omitted: view.events_omitted,
        trace_steps_omitted: view.trace_steps_omitted,
    })
}

/// Resolves a foreign login to an active user of the caller's organization.
/// Anyone else stays unresolved, so an import cannot probe other organizations.
fn assignee_resolver<'a>(
    ctx: &'a HandlerContext,
    actor: &'a ProcessActor,
) -> impl Fn(&str) -> Option<String> + 'a {
    let members = std::cell::OnceCell::new();
    move |login: &str| {
        // Membership is read before the login is looked up, so a login that does
        // not exist costs the same as one that does.
        let members = members.get_or_init(|| {
            crate::services::org::repo::list_memberships_for_org(&ctx.state.db, &actor.org_id)
                .map(|rows| rows.into_iter().map(|(id, _)| id).collect::<Vec<_>>())
                .unwrap_or_default()
        });
        let user = crate::db::repository::get_user_account_by_username(&ctx.state.db, login)
            .ok()
            .flatten()
            .filter(|user| user.is_active)?;
        members.contains(&user.id).then_some(user.id)
    }
}

fn options(ctx: &HandlerContext, actor: &ProcessActor) -> Result<P, ProtocolError> {
    let members =
        crate::services::org::repo::list_memberships_for_org(&ctx.state.db, &actor.org_id)
            .map_err(|error| ProtocolError::internal(error.to_string()))?;
    if members.len() > 1000 {
        return Err(ProtocolError::bad_request(
            "the process assignee catalogue exceeds 1000 entries",
        ));
    }
    let mut assignees = Vec::new();
    for (id, _) in members {
        if let Some(user) = crate::db::repository::get_user_account_by_id(&ctx.state.db, &id)
            .map_err(error)?
            .filter(|user| user.is_active)
        {
            assignees.push(ProcessOptionUser {
                user_id: user.id,
                display_name: bounded_name(&user.display_name),
            });
        }
    }
    let executor = dispatcher(ctx)?;
    let mut service_flows = Vec::new();
    // Unauthorized rows sort among the allowed ones, so a fixed window could
    // hide an allowed flow; read the table page by page on a (name, id) cursor.
    let mut cursor: Option<(String, String)> = None;
    loop {
        let page = crate::db::repository::list_active_flows_after(
            &ctx.state.db,
            cursor.as_ref().map(|(name, id)| (name.as_str(), id.as_str())),
            FLOW_SCAN_PAGE,
        )
        .map_err(error)?;
        let exhausted = (page.len() as i64) < FLOW_SCAN_PAGE;
        cursor = page.last().map(|flow| (flow.name.clone(), flow.id.clone())).or(cursor);
        for flow in page {
            let Ok(meta) =
                executor.authorize_process_flow(&flow.id, &actor.user_id, &actor.org_id)
            else {
                continue;
            };
            if executor.snapshot_flow(&flow.id, &meta).is_ok() {
                service_flows.push(ProcessOptionFlow {
                    flow_id: flow.id,
                    name: bounded_name(&flow.name),
                    description: crate::processes::tool_host::truncate_chars(
                        flow.description.as_deref().unwrap_or_default(),
                    ),
                });
            }
        }
        if exhausted || service_flows.len() > 1000 {
            break;
        }
    }
    if service_flows.len() > 1000 {
        return Err(ProtocolError::bad_request(
            "the process service catalogue exceeds 1000 entries",
        ));
    }
    Ok(P::OptionsResponse {
        assignees,
        service_flows,
        service_blocks: service_block_options(),
        service_tools: service_tool_options(executor, actor)?,
        service_agents: service_agent_options(executor)?,
    })
}

fn bounded_name(name: &str) -> String {
    name.chars().take(MAX_OPTION_NAME_CHARS).collect()
}

/// Largest tool catalogue sent to the designer. Tools beyond it are cut after
/// the stable addon/tool ordering; the Service task inspector still accepts any
/// tool by identifier, so a cut hides a shortcut, not a capability.
const MAX_TOOL_OPTIONS: usize = 1000;
/// Longest flow name or assignee name sent to the designer, in characters.
const MAX_OPTION_NAME_CHARS: usize = 256;
const FLOW_SCAN_PAGE: i64 = 500;
/// Largest agent list sent to the designer, cut after the stable name ordering;
/// the inspector still accepts any agent id the author types.
const MAX_AGENT_OPTIONS: usize = 500;
// Worst-case encoded size of a flow row (36-byte id, a name and a description
// of four-byte characters) and of an assignee row (36-byte id, a name).
const MAX_FLOW_OPTION_BYTES: usize = 36
    + MAX_OPTION_NAME_CHARS * 4
    + crate::processes::tool_host::MAX_OFFERED_TEXT_CHARS * 4
    + crate::processes::tool_host::OFFERED_ENTRY_CBOR_OVERHEAD;
const MAX_ASSIGNEE_OPTION_BYTES: usize =
    36 + MAX_OPTION_NAME_CHARS * 4 + crate::processes::tool_host::OFFERED_ENTRY_CBOR_OVERHEAD;
// The handler refuses more than 1000 assignees and 1000 flows and cuts tools at
// `MAX_TOOL_OPTIONS`; all three bounded catalogues together, with the small
// block list as the margin, stay within the frame share the simulation view
// also uses.
const _: () = assert!(
    MAX_TOOL_OPTIONS * crate::processes::tool_host::MAX_OFFERED_TOOL_BYTES
        + 1000 * MAX_FLOW_OPTION_BYTES
        + MAX_AGENT_OPTIONS * MAX_FLOW_OPTION_BYTES
        + 1000 * MAX_ASSIGNEE_OPTION_BYTES
        <= tentaflow_transport::MAX_FRAME_SIZE / 4 * 3
);

/// Blocks are offered without the per-user checks tools get: the requester is
/// already the authenticated, active member this handler resolved, a block names
/// no model until it is configured, and publication re-authorizes every block
/// against the chosen model (`authorize_process_block`).
fn service_block_options() -> Vec<ProcessOptionBlock> {
    crate::processes::blocks::allowed_block_types()
        .filter_map(|node_type| {
            let (label, description, category) = match node_type {
                "llm" => (
                    "Language model (LLM)",
                    "Generates text from the activity input with a chosen model.",
                    "service",
                ),
                "embeddings" => (
                    "Embeddings",
                    "Turns the activity input text into an embedding vector.",
                    "service",
                ),
                "pii_filter" => (
                    "Personal data filter",
                    "Masks personal data in the activity input text.",
                    "filter",
                ),
                "external_service" => (
                    "Call a service",
                    "Calls an external system an administrator allowed and returns its answer.",
                    "service",
                ),
                _ => return None,
            };
            Some(ProcessOptionBlock {
                node_type: node_type.to_owned(),
                label: label.to_owned(),
                description: description.to_owned(),
                category: category.to_owned(),
                required_settings: crate::processes::blocks::required_settings(node_type),
            })
        })
        .collect()
}

/// Agents a Service task could run: enabled and running on a model. Agents are
/// open to every signed-in user in the agent list, so the catalogue adds no check
/// of its own; publication pins the chosen agent and `authorize_process_agent`
/// decides again on every run.
fn service_agent_options(executor: &FlowDispatcher) -> Result<Vec<ProcessOptionAgent>, ProtocolError> {
    let agents = crate::db::repository::list_agents(
        executor.process_database(),
        &crate::db::models::AgentListFilter {
            is_enabled: Some(true),
            routable: None,
        },
    )
    .map_err(|_| ProtocolError::internal("the agent catalogue is unavailable"))?;
    Ok(agents
        .into_iter()
        .filter(|agent| {
            matches!(
                crate::agents::AgentRuntime::parse(&agent.runtime_json),
                Ok(crate::agents::AgentRuntime::Llm)
            )
        })
        .take(MAX_AGENT_OPTIONS)
        .map(|agent| ProcessOptionAgent {
            name: bounded_name(agent.display_name.as_deref().unwrap_or(&agent.name)),
            description: crate::processes::tool_host::truncate_chars(&agent.description),
            max_iterations: u32::try_from(agent.max_iterations).unwrap_or(0),
            agent_id: agent.id,
        })
        .collect())
}

fn service_tool_options(
    executor: &FlowDispatcher,
    actor: &ProcessActor,
) -> Result<Vec<ProcessOptionTool>, ProtocolError> {
    let offered = executor
        .offered_process_tools(&actor.user_id, &actor.org_id)
        .map_err(|_| ProtocolError::internal("the addon tool catalogue is unavailable"))?;
    Ok(offered
        .into_iter()
        .take(MAX_TOOL_OPTIONS)
        .map(|tool| ProcessOptionTool {
            addon_id: tool.addon_id,
            tool_name: tool.tool_name,
            description: tool.description,
            addon_name: tool.addon_name,
        })
        .collect())
}

/// Mints the server-side pin of every Service task for publication. This is the
/// one place a publication gets its snapshots, so tests exercise the same code
/// the handler runs.
pub(crate) fn pin_service_snapshots(
    executor: &FlowDispatcher,
    actor: &repository::ProcessActor,
    model: &tentaflow_protocol::processes::ProcessModel,
) -> Result<Vec<PinnedServiceSnapshot>, ProtocolError> {
    let mut snapshots = Vec::new();
    // Every agent step the registry refuses is named, not only the first: the
    // author fixes them in one pass instead of one publication per step.
    let mut refused_agents = Vec::new();
    for node in crate::processes::model::all_nodes(model) {
        let ProcessNodeKind::ServiceTask {
            flow_id,
            implementation,
            verification,
            ..
        } = &node.kind
        else {
            continue;
        };
        let pinned = match implementation {
            ServiceImplementation::Flow => {
                let meta = executor
                    .authorize_process_flow(flow_id, &actor.user_id, &actor.org_id)
                    .map_err(|error| {
                        ProtocolError::new(ProtocolErrorCode::PolicyDenied, error.to_string())
                    })?;
                executor
                    .snapshot_flow(flow_id, &meta)
                    .map_err(|error| ProtocolError::bad_request(error.to_string()))?
            }
            // The denial text is the same whether the addon is missing, stopped
            // or belongs to another organization.
            ServiceImplementation::AddonTool { addon_id, tool_name } => executor
                .snapshot_process_tool(addon_id, tool_name, &actor.user_id, &actor.org_id)
                .map_err(|error| {
                    ProtocolError::new(ProtocolErrorCode::PolicyDenied, error.to_string())
                })?,
            ServiceImplementation::Block { node_type, config } => executor
                .snapshot_process_block(node_type, config, &actor.user_id, &actor.org_id)
                .map_err(|error| match error {
                    DispatchError::Denied { .. } => {
                        ProtocolError::new(ProtocolErrorCode::PolicyDenied, error.to_string())
                    }
                    other => ProtocolError::bad_request(other.to_string()),
                })?,
            ServiceImplementation::Unbound { origin } => {
                return Err(ProtocolError::bad_request(format!(
                    "{}: service task {} has no implementation (imported as {origin})",
                    crate::processes::model::UNBOUND_IMPLEMENTATION,
                    node.id
                )))
            }
            ServiceImplementation::Agent {
                agent_id,
                allowed_tools,
                max_iterations,
                ..
            } => {
                match executor.snapshot_process_agent(
                    agent_id,
                    allowed_tools,
                    *max_iterations,
                    &actor.user_id,
                    &actor.org_id,
                ) {
                    Ok(pinned) => pinned,
                    Err(error @ AgentPinError::Refused(_)) => {
                        refused_agents.push(format!("service task {}: {error}", node.id));
                        continue;
                    }
                    Err(error @ AgentPinError::Initiator) => {
                        return Err(ProtocolError::new(
                            ProtocolErrorCode::PolicyDenied,
                            error.to_string(),
                        ));
                    }
                    Err(error @ AgentPinError::Unavailable) => {
                        return Err(ProtocolError::internal(error.to_string()));
                    }
                }
            }
        };
        snapshots.push(PinnedServiceSnapshot {
            info: PinnedFlowInfo {
                node_id: node.id.clone(),
                flow_id: pinned.flow_id,
                source_version: pinned.source_version,
                graph_sha256: pinned.graph_sha256,
            },
            graph_json: pinned.graph_json,
            role: Default::default(),
            implementation_kind: implementation.kind(),
        });
        // A machine verification is pinned like the source it runs on, beside the
        // pin of the work: the process publishes with the verifier it was checked
        // against.
        if let Some(pinned) = pin_verifier(
            executor, actor, verification, implementation, &node.id, &mut refused_agents,
        )? {
            snapshots.push(pinned);
        }
    }
    if !refused_agents.is_empty() {
        return Err(ProtocolError::bad_request(refused_agents.join("\n")));
    }
    Ok(snapshots)
}

/// The pin of the test flow or critic agent of a node, `None` when the node asks
/// for no machine verification or its critic was refused (the refusal is then in
/// `refused`, reported with the other refused agents).
fn pin_verifier(
    executor: &FlowDispatcher,
    actor: &repository::ProcessActor,
    verification: &tentaflow_protocol::processes::ActivityVerification,
    work: &ServiceImplementation,
    node_id: &str,
    refused: &mut Vec<String>,
) -> Result<Option<PinnedServiceSnapshot>, ProtocolError> {
    use tentaflow_protocol::processes::VerificationKind;
    let Some((kind, reference, _)) = verification.automatic() else {
        return Ok(None);
    };
    let (pinned, implementation_kind) = match kind {
        VerificationKind::Test => {
            // Each refusal names the step and the flow, one line per step, like
            // the refused agents: the author fixes them in one pass.
            let status = executor
                .process_flow_status(reference)
                .map_err(|error| ProtocolError::internal(error.to_string()))?;
            let unusable = |why: &str| format!("service task {node_id} test flow {reference} {why}");
            match status.as_deref() {
                None => {
                    refused.push(unusable("does not exist"));
                    return Ok(None);
                }
                Some("active") => {}
                Some(_) => {
                    refused.push(unusable("is not active"));
                    return Ok(None);
                }
            }
            let pinned = executor
                .authorize_process_flow(reference, &actor.user_id, &actor.org_id)
                .and_then(|meta| executor.snapshot_flow(reference, &meta));
            let pinned = match pinned {
                Ok(pinned) => pinned,
                Err(DispatchError::Denied { .. }) => {
                    refused.push(unusable("is not available to you"));
                    return Ok(None);
                }
                Err(error @ DispatchError::Internal(_)) => {
                    return Err(ProtocolError::internal(error.to_string()));
                }
                Err(error) => {
                    refused.push(unusable(&format!("cannot be used: {error}")));
                    return Ok(None);
                }
            };
            if let Err(error) =
                crate::flow_engine::node_adapters::activity_result::validate_verification_flow(
                    &pinned.graph_json,
                )
            {
                refused.push(format!("service task {node_id} test flow {reference}: {error}"));
                return Ok(None);
            }
            (pinned, ServiceImplementationKind::Flow)
        }
        VerificationKind::Critic => {
            match executor.snapshot_process_critic(
                reference,
                &crate::processes::agent_sink::critic_tools_for(work),
                &actor.user_id,
                &actor.org_id,
            ) {
                Ok(pinned) => (pinned, ServiceImplementationKind::Agent),
                Err(error @ AgentPinError::Refused(_)) => {
                    refused.push(format!("service task {node_id} critic: {error}"));
                    return Ok(None);
                }
                Err(error @ AgentPinError::Initiator) => {
                    return Err(ProtocolError::new(
                        ProtocolErrorCode::PolicyDenied,
                        error.to_string(),
                    ));
                }
                Err(error @ AgentPinError::Unavailable) => {
                    return Err(ProtocolError::internal(error.to_string()));
                }
            }
        }
    };
    Ok(Some(PinnedServiceSnapshot {
        info: PinnedFlowInfo {
            node_id: node_id.to_owned(),
            flow_id: pinned.flow_id,
            source_version: pinned.source_version,
            graph_sha256: pinned.graph_sha256,
        },
        graph_json: pinned.graph_json,
        role: repository::PinnedServiceRole::Verification,
        implementation_kind,
    }))
}

#[handler(variant = "ProcessBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn process_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::ProcessBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected a process request"));
    };
    if tentaflow_protocol::cbor::encode(req)
        .map_err(|error| ProtocolError::bad_request(error.to_string()))?
        .len()
        > 960 * 1024
    {
        return Err(ProtocolError::bad_request(
            "the process request exceeds its binary frame budget",
        ));
    }
    let actor = actor(ctx)?;
    let pool = &ctx.state.db;
    let response = match payload {
        P::OptionsRequest {} => options(ctx, &actor)?,
        P::DefinitionListRequest { offset, limit } => {
            let (definitions, total, has_more) =
                repository::list_definitions(pool, &actor, *offset, *limit).map_err(error)?;
            P::DefinitionListResponse {
                definitions,
                total,
                has_more,
            }
        }
        P::DefinitionGetRequest { definition_id } => {
            let (definition, start_catalog) =
                repository::get_definition(pool, &actor, definition_id).map_err(error)?;
            P::DefinitionGetResponse { definition, start_catalog }
        }
        P::DefinitionSaveRequest {
            command_id,
            definition_id,
            expected_revision,
            name,
            description,
            model,
        } => P::DefinitionSaveResponse {
            definition: repository::save_definition(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                definition_id.as_deref(),
                *expected_revision,
                name,
                description,
                model,
            )
            .map_err(error)?,
        },
        P::DefinitionPublishRequest {
            command_id,
            definition_id,
            expected_revision,
            repin_calendar,
            note,
        } => {
            let stamp = stamp(payload, command_id)?;
            if let Some((definition, version)) =
                repository::replay_definition_publication(pool, &actor, &stamp, definition_id)
                    .map_err(error)?
            {
                return Ok(MessageBody::ProcessBody(P::DefinitionPublishResponse {
                    definition: (&definition).into(),
                    version,
                }));
            }
            let (definition, _) =
                repository::get_definition(pool, &actor, definition_id).map_err(error)?;
            crate::processes::model::validate_model(&definition.model).map_err(error)?;
            let snapshots = pin_service_snapshots(dispatcher(ctx)?, &actor, &definition.model)?;
            let (definition, version) = repository::publish_definition(
                pool,
                &actor,
                &stamp,
                definition_id,
                *expected_revision,
                &snapshots,
                *repin_calendar,
                note,
            )
            .map_err(error)?;
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::DefinitionPublishResponse {
                definition: (&definition).into(),
                version,
            }
        }
        P::DefinitionArchiveRequest {
            command_id,
            definition_id,
            expected_revision,
            archived,
        } => {
            let definition = repository::archive_definition(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                definition_id,
                *expected_revision,
                *archived,
            )
            .map_err(error)?;
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::DefinitionArchiveResponse { definition }
        }
        P::VersionListRequest {
            definition_id,
            offset,
            limit,
        } => {
            let (versions, total, has_more) =
                repository::list_versions(pool, &actor, definition_id, *offset, *limit)
                    .map_err(error)?;
            P::VersionListResponse {
                versions,
                total,
                has_more,
            }
        }
        P::VersionGetRequest {
            definition_id,
            version,
        } => {
            let (version, start_catalog) = repository::get_version(
                pool, &actor, definition_id, *version).map_err(error)?;
            P::VersionGetResponse { version, start_catalog }
        },
        // Nothing is stored here: the caller reviews the diagnostics and
        // translations and saves the draft through a separate request.
        P::XmlImportRequest { xml } => {
            let imported = bpmn::import_document(xml, &assignee_resolver(ctx, &actor));
            P::XmlImportResponse {
                model: imported.model,
                diagnostics: imported.diagnostics,
                translations: imported.translations,
            }
        }
        P::XmlExportRequest {
            definition_id,
            version,
        } => {
            let model = match version {
                Some(version) => {
                    repository::get_version(pool, &actor, definition_id, *version)
                        .map_err(error)?
                        .0.model
                }
                None => {
                    repository::get_definition(pool, &actor, definition_id)
                        .map_err(error)?
                        .0
                        .model
                }
            };
            P::XmlExportResponse {
                xml: bpmn::export_xml(&model).map_err(error)?,
            }
        }
        P::InstanceStartRequest {
            command_id,
            definition_id,
            version,
            variables,
            process_id,
            start_node_id,
        } => {
            let stamp = stamp(payload, command_id)?;
            let instance = if let Some(prior) =
                repository::replay_instance_command(pool, &actor, &stamp, None).map_err(error)?
            {
                prior
            } else {
                crate::processes::model::validate_variables(variables).map_err(error)?;
                let instance_id = uuid::Uuid::new_v4().to_string();
                let at_ms = chrono::Utc::now().timestamp_millis();
                repository::start_instance(
                    pool,
                    &actor,
                    &stamp,
                    &instance_id,
                    definition_id,
                    *version,
                    variables,
                    process_id.as_deref(),
                    start_node_id.as_deref(),
                    repository::ProcessPlanInput::Canonical,
                    at_ms,
                )
                .map_err(error)?
            };
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::InstanceStartResponse { instance }
        }
        P::InstanceListRequest {
            definition_id,
            offset,
            limit,
            version,
            status,
            has_incident,
            scope,
        } => {
            let filter = repository::InstanceFilter {
                definition_id: definition_id.clone(),
                version: *version,
                status: status.clone(),
                has_incident: *has_incident,
                scope: *scope,
            };
            let (instances, total, has_more) =
                repository::list_instances(pool, &actor, &filter, *offset, *limit)
                    .map_err(error)?;
            P::InstanceListResponse {
                instances,
                total,
                has_more,
            }
        }
        P::InstanceGetRequest { instance_id, pages } => P::InstanceGetResponse {
            instance: repository::get_instance(pool, &actor, instance_id, pages.as_ref())
                .map_err(error)?,
        },
        P::ScopeGetRequest {
            instance_id,
            scope_id,
        } => {
            let (scope, variables, active_node_ids, variables_redacted) =
                repository::get_scope(pool, &actor, instance_id, scope_id).map_err(error)?;
            P::ScopeGetResponse {
                scope,
                variables,
                active_node_ids,
                variables_redacted,
            }
        }
        P::InstanceTokensGetRequest {
            instance_id,
            scope_id,
            if_revision,
        } => {
            let view = repository::get_instance_tokens(
                pool, &actor, instance_id, scope_id.as_deref(), *if_revision,
            )
            .map_err(error)?;
            P::InstanceTokensGetResponse {
                instance_revision: view.instance_revision,
                not_modified: view.not_modified,
                version: view.version,
                process_id: view.process_id,
                tokens: view.tokens,
                taken_edge_ids: view.taken_edge_ids,
                visited_node_ids: view.visited_node_ids,
                truncated: view.truncated,
            }
        }
        P::InstanceModelGetRequest { instance_id } => {
            let (version, model, structure_only) =
                repository::get_instance_model(pool, &actor, instance_id).map_err(error)?;
            P::InstanceModelGetResponse { version, model, structure_only }
        }
        P::UserTaskGetRequest {
            instance_id,
            user_task_id,
        } => P::UserTaskGetResponse {
            task: repository::get_user_task(pool, &actor, instance_id, user_task_id)
                .map_err(error)?,
        },
        P::PeopleOptionsRequest {} => tasks::people_options(pool, &actor).map_err(error)?,
        P::TaskPeoplePreviewRequest { .. } => {
            tasks::preview_people(pool, &actor, payload, chrono::Utc::now().timestamp_millis())
                .map_err(error)?
        }
        P::TaskListRequest { scope, offset, limit } => {
            let now = chrono::Utc::now().timestamp_millis();
            let (tasks, total, has_more) =
                tasks::list_tasks(pool, &actor, *scope, *offset, *limit, now).map_err(error)?;
            P::TaskListResponse { tasks, total, has_more }
        }
        P::TaskTakeRequest { command_id, instance_id, user_task_id }
        | P::TaskReleaseRequest { command_id, instance_id, user_task_id }
        | P::TaskAssignRequest { command_id, instance_id, user_task_id, .. } => {
            let stamp = stamp(payload, command_id)?;
            let at_ms = chrono::Utc::now().timestamp_millis();
            let task = match payload {
                P::TaskAssignRequest { user_id, .. } => tasks::assign(
                    pool, &actor, &stamp, instance_id, user_task_id, user_id, at_ms),
                P::TaskReleaseRequest { .. } =>
                    tasks::release(pool, &actor, &stamp, instance_id, user_task_id, at_ms),
                _ => tasks::take(pool, &actor, &stamp, instance_id, user_task_id, at_ms),
            }
            .map_err(error)?;
            // The worker pushes the notices the change has queued.
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::TaskPeopleResponse { task }
        }
        P::FormListRequest { .. }
        | P::FormBindingSetRequest { .. }
        | P::RecordListRequest { .. }
        | P::RecordGetRequest { .. }
        | P::RecordCreateRequest { .. }
        | P::RecordStartRequest { .. }
        | P::RecordEditRequest { .. }
        | P::RecordCommentAddRequest { .. }
        | P::RecordCommentRemoveRequest { .. }
        | P::RecordActionRequest { .. }
        | P::RecordRemindRequest { .. }
        | P::RecordTaskCompleteRequest { .. }
        | P::RecordFileAddRequest { .. }
        | P::RecordFileReadRequest { .. }
        | P::RecordLookupRequest { .. } => super::process_records::answer(payload, ctx, &actor)?,
        P::ManualTaskAcknowledgeRequest {
            command_id, instance_id, user_task_id, expected_revision,
        } => {
            let stamp = stamp(payload, command_id)?;
            let instance = if let Some(prior) =
                repository::replay_instance_command(pool, &actor, &stamp, Some(instance_id))
                    .map_err(error)? {
                prior
            } else {
                let at_ms = chrono::Utc::now().timestamp_millis();
                let outcome = repository::acknowledge_manual_task(pool, &actor, &stamp,
                    instance_id, user_task_id, *expected_revision,
                    repository::ProcessPlanInput::Canonical, at_ms)
                    .map_err(error)?;
                if let Some(executor) = ctx.state.router.flow_dispatcher() {
                    runtime::signal_cancelled_claims(executor, &outcome.cancelled_claims);
                }
                outcome.instance
            };
            P::ManualTaskAcknowledgeResponse { instance }
        },
        P::UserTaskCompleteRequest {
            command_id,
            instance_id,
            user_task_id,
            expected_revision,
            outputs,
            approved,
        } => {
            let stamp = stamp(payload, command_id)?;
            let instance = if let Some(prior) =
                repository::replay_instance_command(pool, &actor, &stamp, Some(instance_id))
                    .map_err(error)?
            {
                prior
            } else {
                let at_ms = chrono::Utc::now().timestamp_millis();
                let outcome = repository::complete_user_task(
                    pool,
                    &actor,
                    &stamp,
                    instance_id,
                    user_task_id,
                    *expected_revision,
                    outputs,
                    *approved,
                    repository::ProcessPlanInput::Canonical,
                    at_ms,
                )
                .map_err(error)?;
                if let Some(executor) = ctx.state.router.flow_dispatcher() {
                    runtime::signal_cancelled_claims(executor, &outcome.cancelled_claims);
                }
                outcome.instance
            };
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::UserTaskCompleteResponse { instance }
        }
        P::InstanceCancelRequest {
            command_id,
            instance_id,
            expected_revision,
        } => {
            let outcome = repository::cancel_instance(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                instance_id,
                *expected_revision,
            )
            .map_err(error)?;
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::signal_cancelled_claims(executor, &outcome.cancelled_claims);
            }
            P::InstanceCancelResponse {
                instance: outcome.instance,
            }
        }
        P::JobRetryRequest {
            command_id,
            instance_id,
            job_id,
            expected_revision,
        } => {
            let outcome = repository::retry_job(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                instance_id,
                job_id,
                *expected_revision,
            )
            .map_err(error)?;
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::signal_cancelled_claims(executor, &outcome.cancelled_claims);
                runtime::wake(executor);
            }
            P::JobRetryResponse { instance: outcome.instance }
        }
        P::HistoryRequest {
            instance_id,
            after_seq,
            limit,
        } => {
            let (events, next_seq, has_more, data_redacted) =
                repository::list_events(pool, &actor, instance_id, *after_seq, *limit)
                    .map_err(error)?;
            P::HistoryResponse {
                events,
                next_seq,
                has_more,
                data_redacted,
            }
        }
        P::MessageSendRequest {
            command_id,
            message_id,
            target,
            message_name,
            correlation_key,
            payload: business_payload,
            ttl_seconds,
        } => {
            let prepared = repository::PreparedMessage {
                message_id: message_id.clone(),
                target: target.clone(),
                message_name: message_name.clone(),
                correlation_key: correlation_key.clone(),
                payload: business_payload.clone(),
                ttl_seconds: *ttl_seconds,
            };
            let message = repository::send_message(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                &prepared,
                chrono::Utc::now().timestamp_millis(),
            )
            .map_err(error)?;
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::MessageSendResponse { message }
        }
        P::MessageGetRequest {
            sender_user_id,
            message_id,
        } => P::MessageGetResponse {
            message: repository::get_message(pool, &actor, sender_user_id, message_id)
                .map_err(error)?,
        },
        P::MessageListRequest {
            definition_id,
            instance_id,
            offset,
            limit,
        } => {
            let (messages, total, has_more) = repository::list_messages(
                pool,
                &actor,
                definition_id.as_deref(),
                instance_id.as_deref(),
                *offset,
                *limit,
            )
            .map_err(error)?;
            P::MessageListResponse {
                messages,
                total,
                has_more,
            }
        }
        P::MessageResolveRequest {
            command_id,
            message_id,
            expected_revision,
            instance_id,
            subscription_id,
        } => {
            let message = repository::resolve_message(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                message_id,
                *expected_revision,
                instance_id,
                subscription_id,
                chrono::Utc::now().timestamp_millis(),
            )
            .map_err(error)?;
            if let Some(executor) = ctx.state.router.flow_dispatcher() {
                runtime::wake(executor);
            }
            P::MessageResolveResponse { message }
        }
        P::MessageCancelRequest {
            command_id,
            message_id,
            expected_revision,
        } => P::MessageCancelResponse {
            message: repository::cancel_message(
                pool,
                &actor,
                &stamp(payload, command_id)?,
                message_id,
                *expected_revision,
                chrono::Utc::now().timestamp_millis(),
            )
            .map_err(error)?,
        },
        P::SimulationStartRequest {
            definition_id,
            version,
            selected_process_id,
            start_node_id,
            variables,
            start_ms,
            horizon_ms,
            tick_duration_ms,
            service_fixtures,
        } => {
            let source = repository::capture_simulation_source(
                pool,
                &actor,
                definition_id,
                *version,
                selected_process_id,
                start_node_id,
                variables,
                *start_ms,
                *horizon_ms,
                *tick_duration_ms,
            )
            .map_err(error)?;
            // Prepared answers are held to the model before anything is reserved.
            simulation::check_start_fixtures(&source, service_fixtures).map_err(error)?;
            // Reclaiming scans every retained run and the first Start builds the
            // schema template, so the section runs where the runtime may move other
            // tasks off this worker.
            super::ui_channel::run_blocking(|| -> Result<P, ProtocolError> {
                ctx.state
                    .simulation_registry
                    .reclaim(pool)
                    .map_err(error)?;
                let start_reservation = ctx
                    .state
                    .simulation_registry
                    .reserve_start(&source.input().org_id, &source.input().owner_user_id)
                    .map_err(error)?;
                let mut store = simulation::SimulationStore::create(source).map_err(error)?;
                store.set_service_fixtures(service_fixtures).map_err(error)?;
                let source_pin = store.source().clone();
                let authorization = repository::authorize_simulation_action(
                    pool,
                    &actor,
                    &source_pin,
                )
                .map_err(error)?;
                let view = store.start(authorization, variables.clone()).map_err(error)?;
                let simulation_id = view.simulation_id.clone();
                let response_view = simulation_view(view).map_err(error)?;
                start_reservation
                    .commit(simulation_id.clone(), store.into_database())
                    .map_err(error)?;
                Ok(P::SimulationStartResponse {
                    view: response_view,
                })
            })?
        }
        P::SimulationViewRequest { simulation_id } => {
            let view = ctx
                .state
                .simulation_registry
                .with_authorized_store(pool, &actor, simulation_id, |store, authorization| {
                    store.view(authorization)
                })
                .map_err(error)?;
            P::SimulationViewResponse {
                view: simulation_view(view).map_err(error)?,
            }
        }
        P::SimulationAdvanceRequest { simulation_id } => {
            // A step can run a whole call tree, so it must not park an async worker.
            let view = super::ui_channel::run_blocking(|| {
                ctx.state.simulation_registry.with_authorized_store(pool, &actor, simulation_id, |store, authorization| {
                    store.advance(authorization)
                })
            })
                .map_err(error)?;
            P::SimulationAdvanceResponse {
                view: simulation_view(view).map_err(error)?,
            }
        }
        P::SimulationUserTaskCompleteRequest {
            simulation_id,
            user_task_id,
            outputs,
            approved,
        } => {
            // A step can run a whole call tree, so it must not park an async worker.
            let view = super::ui_channel::run_blocking(|| {
                ctx.state.simulation_registry.with_authorized_store(pool, &actor, simulation_id, |store, authorization| {
                    store.complete_user_task(authorization, user_task_id, outputs.clone(), *approved)
                })
            })
                .map_err(error)?;
            P::SimulationUserTaskCompleteResponse {
                view: simulation_view(view).map_err(error)?,
            }
        }
        P::SimulationManualTaskAcknowledgeRequest {
            simulation_id,
            user_task_id,
        } => {
            // A step can run a whole call tree, so it must not park an async worker.
            let view = super::ui_channel::run_blocking(|| {
                ctx.state.simulation_registry.with_authorized_store(pool, &actor, simulation_id, |store, authorization| {
                    store.acknowledge_manual_task(authorization, user_task_id)
                })
            })
                .map_err(error)?;
            P::SimulationManualTaskAcknowledgeResponse {
                view: simulation_view(view).map_err(error)?,
            }
        }
        P::SimulationServiceResolveRequest {
            simulation_id,
            node_id,
            job_id,
            result,
            verdict,
        } => {
            // A step can run a whole call tree, so it must not park an async worker.
            let view = super::ui_channel::run_blocking(|| {
                ctx.state.simulation_registry.with_authorized_store(pool, &actor, simulation_id, |store, authorization| {
                    store.resolve_service(authorization, node_id, job_id.as_deref(), result.clone(), *verdict)
                })
            })
                .map_err(error)?;
            P::SimulationServiceResolveResponse {
                view: simulation_view(view).map_err(error)?,
            }
        }
        P::SimulationMessageSendRequest {
            simulation_id,
            message_name,
            correlation_key,
            payload,
            ttl_seconds,
            subscription_id,
        } => {
            // A step can run a whole call tree, so it must not park an async worker.
            let view = super::ui_channel::run_blocking(|| {
                ctx.state.simulation_registry.with_authorized_store(pool, &actor, simulation_id, |store, authorization| {
                    store.send_message(
                        authorization,
                        message_name,
                        correlation_key,
                        payload.clone(),
                        *ttl_seconds,
                        subscription_id.as_deref(),
                    )
                })
            })
                .map_err(error)?;
            P::SimulationMessageSendResponse {
                view: simulation_view(view).map_err(error)?,
            }
        }
        P::SimulationReleaseRequest { simulation_id } => {
            ctx.state
                .simulation_registry
                .release(pool, &actor, simulation_id)
                .map_err(error)?;
            P::SimulationReleaseResponse {
                simulation_id: simulation_id.clone(),
            }
        }
        P::MessageSendResponse { .. }
        | P::MessageGetResponse { .. }
        | P::MessageListResponse { .. }
        | P::MessageResolveResponse { .. }
        | P::MessageCancelResponse { .. }
        | P::OptionsResponse { .. }
        | P::DefinitionListResponse { .. }
        | P::DefinitionGetResponse { .. }
        | P::DefinitionSaveResponse { .. }
        | P::DefinitionPublishResponse { .. }
        | P::DefinitionArchiveResponse { .. }
        | P::VersionListResponse { .. }
        | P::VersionGetResponse { .. }
        | P::XmlImportResponse { .. }
        | P::XmlExportResponse { .. }
        | P::InstanceStartResponse { .. }
        | P::InstanceListResponse { .. }
        | P::InstanceGetResponse { .. }
        | P::InstanceTokensGetResponse { .. }
        | P::InstanceModelGetResponse { .. }
        | P::ScopeGetResponse { .. }
        | P::UserTaskGetResponse { .. }
        | P::ManualTaskAcknowledgeResponse { .. }
        | P::UserTaskCompleteResponse { .. }
        | P::InstanceCancelResponse { .. }
        | P::JobRetryResponse { .. }
        | P::HistoryResponse { .. }
        | P::SimulationStartResponse { .. }
        | P::SimulationViewResponse { .. }
        | P::SimulationAdvanceResponse { .. }
        | P::SimulationUserTaskCompleteResponse { .. }
        | P::SimulationManualTaskAcknowledgeResponse { .. }
        | P::SimulationServiceResolveResponse { .. }
        | P::SimulationMessageSendResponse { .. }
        | P::SimulationReleaseResponse { .. }
        | P::PeopleOptionsResponse { .. }
        | P::TaskPeoplePreviewResponse { .. }
        | P::TaskListResponse { .. }
        | P::TaskPeopleResponse { .. }
        | P::FormListResponse { .. }
        | P::FormBindingSetResponse { .. }
        | P::RecordListResponse { .. }
        | P::RecordResponse { .. }
        | P::RecordFileAddResponse { .. }
        | P::RecordFileReadResponse { .. }
        | P::RecordLookupResponse { .. } => {
            return Err(ProtocolError::bad_request(
                "process responses are not accepted as requests",
            ))
        }
    };
    Ok(MessageBody::ProcessBody(response))
}

macro_rules! register_request {
    ($variant:literal) => {
        inventory::submit! {
            super::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: __tentaflow_policy_process_dispatch,
                metric_name: concat!("tentaflow_ws_handler_", $variant),
                dispatch_fn: __tentaflow_dispatch_process_dispatch,
            }
        }
    };
}

register_request!("ProcessOptionsRequest");
register_request!("ProcessDefinitionListRequest");
register_request!("ProcessDefinitionGetRequest");
register_request!("ProcessDefinitionSaveRequest");
register_request!("ProcessDefinitionPublishRequest");
register_request!("ProcessDefinitionArchiveRequest");
register_request!("ProcessVersionListRequest");
register_request!("ProcessVersionGetRequest");
register_request!("ProcessXmlImportRequest");
register_request!("ProcessXmlExportRequest");
register_request!("ProcessInstanceStartRequest");
register_request!("ProcessInstanceListRequest");
register_request!("ProcessInstanceGetRequest");
register_request!("ProcessScopeGetRequest");
register_request!("ProcessInstanceTokensGetRequest");
register_request!("ProcessInstanceModelGetRequest");
register_request!("ProcessUserTaskGetRequest");
register_request!("ProcessUserTaskCompleteRequest");
register_request!("ProcessManualTaskAcknowledgeRequest");
register_request!("ProcessInstanceCancelRequest");
register_request!("ProcessJobRetryRequest");
register_request!("ProcessHistoryRequest");

register_request!("ProcessMessageSendRequest");
register_request!("ProcessMessageGetRequest");
register_request!("ProcessMessageListRequest");
register_request!("ProcessMessageResolveRequest");
register_request!("ProcessMessageCancelRequest");
register_request!("ProcessSimulationStartRequest");
register_request!("ProcessSimulationViewRequest");
register_request!("ProcessSimulationAdvanceRequest");
register_request!("ProcessSimulationUserTaskCompleteRequest");
register_request!("ProcessSimulationManualTaskAcknowledgeRequest");
register_request!("ProcessSimulationServiceResolveRequest");
register_request!("ProcessSimulationMessageSendRequest");
register_request!("ProcessSimulationReleaseRequest");
register_request!("ProcessPeopleOptionsRequest");
register_request!("ProcessTaskPeoplePreviewRequest");
register_request!("ProcessTaskListRequest");
register_request!("ProcessTaskTakeRequest");
register_request!("ProcessTaskReleaseRequest");
register_request!("ProcessTaskAssignRequest");
register_request!("ProcessFormListRequest");
register_request!("ProcessFormBindingSetRequest");
register_request!("ProcessRecordListRequest");
register_request!("ProcessRecordGetRequest");
register_request!("ProcessRecordCreateRequest");
register_request!("ProcessRecordStartRequest");
register_request!("ProcessRecordEditRequest");
register_request!("ProcessRecordCommentAddRequest");
register_request!("ProcessRecordCommentRemoveRequest");
register_request!("ProcessRecordActionRequest");
register_request!("ProcessRecordRemindRequest");
register_request!("ProcessRecordTaskCompleteRequest");
register_request!("ProcessRecordFileAddRequest");
register_request!("ProcessRecordFileReadRequest");
register_request!("ProcessRecordLookupRequest");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::{AppState, RequestOrigin};
    use crate::processes::runtime::test_support;
    use serde_json::json;
    use std::sync::Arc;
    use tentaflow_protocol::processes::{ProcessDefinition, ProcessInstanceStatus};

    fn context(state: &Arc<AppState>, actor: &ProcessActor) -> HandlerContext {
        HandlerContext {
            session: SessionAuth::UserSession {
                user_id: *uuid::Uuid::parse_str(&actor.user_id).unwrap().as_bytes(),
                role: Some("user".into()),
            },
            correlation_id: 1,
            connection_id: 1,
            resume_secret: None,
            state: state.clone(),
            org_context: Some(
                crate::services::rbac::resolve_org_context(
                    &state.db,
                    &actor.user_id,
                    Some(&actor.org_id),
                )
                .unwrap(),
            ),
            origin: RequestOrigin::Local,
        }
    }

    async fn request(ctx: &HandlerContext, payload: P) -> P {
        let response = super::super::dispatch(&MessageBody::ProcessBody(payload), ctx).await;
        assert!(
            !response.1,
            "actual process dispatch failed: {:?}",
            response.0
        );
        let MessageBody::ProcessBody(payload) = response.0 else {
            panic!("typed process response expected")
        };
        payload
    }

    async fn save(
        ctx: &HandlerContext,
        model: tentaflow_protocol::processes::ProcessModel,
    ) -> ProcessDefinition {
        let P::DefinitionSaveResponse { definition } = request(
            ctx,
            P::DefinitionSaveRequest {
                command_id: uuid::Uuid::new_v4().to_string(),
                definition_id: None,
                expected_revision: 0,
                name: "My evidence process".into(),
                description: "".into(),
                model,
            },
        )
        .await
        else {
            panic!("saved definition expected")
        };
        definition
    }

    async fn save_and_publish(
        ctx: &HandlerContext,
        model: tentaflow_protocol::processes::ProcessModel,
    ) -> tentaflow_protocol::processes::ProcessDefinitionSummary {
        let definition = save(ctx, model).await;
        let P::DefinitionPublishResponse { definition: published, .. } = request(
            ctx,
            P::DefinitionPublishRequest {
                command_id: uuid::Uuid::new_v4().to_string(),
                definition_id: definition.definition_id.clone(),
                expected_revision: definition.draft_revision,
                repin_calendar: None,
                note: String::new(),
            },
        )
        .await
        else {
            panic!("published definition expected")
        };
        published
    }

    fn simulation_start(definition_id: &str) -> P {
        P::SimulationStartRequest {
            definition_id: definition_id.to_owned(),
            version: Some(1),
            selected_process_id: "Process_1".into(),
            start_node_id: "Start_1".into(),
            variables: json!({}),
            start_ms: 10_000,
            horizon_ms: 20_000,
            tick_duration_ms: 500,
            service_fixtures: Vec::new(),
        }
    }

    fn production_row_counts(state: &Arc<AppState>) -> std::collections::BTreeMap<String, i64> {
        let conn = state.db.read().unwrap();
        let tables = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND (name LIKE 'bpmn\\_%' ESCAPE '\\' OR name='audit_log' OR name LIKE 'simulation\\_%' ESCAPE '\\') ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(tables.iter().any(|name| name == "audit_log"));
        assert!(tables.iter().any(|name| name == "bpmn_instances"));
        tables
            .into_iter()
            .map(|table| {
                let count = conn
                    .query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |row| row.get(0))
                    .unwrap();
                (table, count)
            })
            .collect()
    }

    #[tokio::test]
    async fn a_simulation_driven_through_dispatch_leaves_production_rows_unchanged() {
        let state = AppState::for_test();
        let actor = test_support::actor(&state.db, "simulation-isolation-owner");
        let ctx = context(&state, &actor);
        let published = save_and_publish(&ctx, test_support::user_model(Some(&actor.user_id))).await;
        let before = production_row_counts(&state);

        let P::SimulationStartResponse { view } =
            request(&ctx, simulation_start(&published.definition_id)).await
        else {
            panic!("private simulation start expected")
        };
        let task_id = view
            .user_tasks
            .iter()
            .find(|task| task.status == tentaflow_protocol::processes::ProcessUserTaskStatus::Open)
            .expect("the simulation opens its user task")
            .user_task_id
            .clone();
        request(
            &ctx,
            P::SimulationAdvanceRequest { simulation_id: view.simulation_id.clone() },
        )
        .await;
        let P::SimulationUserTaskCompleteResponse { view: completed } = request(
            &ctx,
            P::SimulationUserTaskCompleteRequest {
                simulation_id: view.simulation_id.clone(),
                user_task_id: task_id,
                outputs: json!({"answer": "yes"}),
                approved: None,
            },
        )
        .await
        else {
            panic!("private simulation completion expected")
        };
        assert_eq!(
            completed.instance.as_ref().expect("private instance").status,
            ProcessInstanceStatus::Completed
        );
        request(
            &ctx,
            P::SimulationReleaseRequest { simulation_id: view.simulation_id.clone() },
        )
        .await;
        assert_eq!(
            production_row_counts(&state),
            before,
            "a private run must not write a production process or audit row"
        );
    }

    #[tokio::test]
    async fn a_draft_can_be_tried_before_and_after_a_publication_without_leaving_a_version() {
        let state = AppState::for_test();
        let actor = test_support::actor(&state.db, "simulation-draft-owner");
        let ctx = context(&state, &actor);
        let model = test_support::user_model(Some(&actor.user_id));
        for published in [false, true] {
            let definition_id = if published {
                save_and_publish(&ctx, model.clone()).await.definition_id
            } else {
                save(&ctx, model.clone()).await.definition_id
            };
            let before = production_row_counts(&state);
            let mut start = simulation_start(&definition_id);
            if let P::SimulationStartRequest { version, .. } = &mut start {
                *version = None;
            }
            let P::SimulationStartResponse { view } = request(&ctx, start).await else {
                panic!("a trial of the draft expected")
            };
            assert_eq!(view.source.version, if published { 2 } else { 1 });
            advance_simulation(&ctx, &view.simulation_id).await;
            request(&ctx, P::SimulationReleaseRequest { simulation_id: view.simulation_id }).await;
            assert_eq!(production_row_counts(&state), before);
        }
    }

    async fn advance_simulation(
        ctx: &HandlerContext,
        simulation_id: &str,
    ) -> tentaflow_protocol::processes::ProcessSimulationView {
        let P::SimulationAdvanceResponse { view } = request(
            ctx,
            P::SimulationAdvanceRequest { simulation_id: simulation_id.to_owned() },
        )
        .await
        else {
            panic!("private simulation advance expected")
        };
        view
    }

    /// Whoever only has a task in a process is told who may cancel it.
    #[tokio::test]
    async fn cancelling_the_process_of_somebody_else_names_the_one_who_may() {
        let state = AppState::for_test();
        let owner = test_support::actor(&state.db, "refusal-owner");
        let helper = test_support::actor(&state.db, "refusal-helper");
        let ctx = context(&state, &owner);
        let model = test_support::user_model(Some(&helper.user_id));
        let published = save_and_publish(&ctx, model).await;
        let P::InstanceStartResponse { instance } = request(
            &ctx,
            P::InstanceStartRequest {
                command_id: uuid::Uuid::new_v4().to_string(),
                definition_id: published.definition_id,
                version: 1,
                variables: json!({}),
                process_id: None,
                start_node_id: None,
            },
        )
        .await
        else {
            panic!("production instance expected")
        };
        let cancel = MessageBody::ProcessBody(P::InstanceCancelRequest {
            command_id: uuid::Uuid::new_v4().to_string(),
            instance_id: instance.instance_id,
            expected_revision: instance.revision,
        });
        let (answer, _) = super::super::dispatch(&cancel, &context(&state, &helper)).await;
        let MessageBody::Error(refused) = answer else {
            panic!("the helper cancelled the process: {answer:?}")
        };
        assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
        assert_eq!(refused.reason.map(|reason| reason.code).as_deref(), Some("process_starter_only"));
    }

    #[tokio::test]
    async fn a_production_message_never_reaches_a_simulated_run() {
        use crate::processes::messages::{drain_pending, test_support::receiving_model};
        let state = AppState::for_test();
        let actor = test_support::actor(&state.db, "simulation-reverse-owner");
        let ctx = context(&state, &actor);
        let published = save_and_publish(&ctx, receiving_model(false, false)).await;
        let P::InstanceStartResponse { instance } = request(
            &ctx,
            P::InstanceStartRequest {
                command_id: uuid::Uuid::new_v4().to_string(),
                definition_id: published.definition_id.clone(),
                version: 1,
                variables: json!({}),
                process_id: None,
                start_node_id: None,
            },
        )
        .await
        else {
            panic!("production instance expected")
        };
        let P::SimulationStartResponse { view } =
            request(&ctx, simulation_start(&published.definition_id)).await
        else {
            panic!("private simulation start expected")
        };

        let now = chrono::Utc::now().timestamp_millis();
        repository::send_message(
            &state.db,
            &actor,
            &test_support::stamp("production message beside a simulation"),
            &repository::PreparedMessage {
                message_id: uuid::Uuid::new_v4().to_string(),
                target: tentaflow_protocol::processes::ProcessMessageTarget::Catch {
                    definition_id: published.definition_id.clone(),
                    instance_id: Some(instance.instance_id.clone()),
                    subscription_id: None,
                },
                message_name: "EvidenceReady".into(),
                correlation_key: "case-1".into(),
                payload: json!({"value": 1}),
                ttl_seconds: 120,
            },
            now,
        )
        .expect("production send");
        let drained = drain_pending(&state.db, now + 1);
        drained.completion.expect("production drain");
        assert_eq!(drained.delivered, 1, "the production instance received its message");

        let mut latest = view;
        for _ in 0..4 {
            latest = advance_simulation(&ctx, &latest.simulation_id).await;
        }
        assert!(latest.messages.is_empty(), "the run saw no production message");
        assert_eq!(latest.subscriptions.len(), 1, "the run still waits");
        assert!(!latest.events.iter().any(|event| event.kind == "message_delivered"));
        request(
            &ctx,
            P::SimulationReleaseRequest { simulation_id: latest.simulation_id.clone() },
        )
        .await;
    }
}
