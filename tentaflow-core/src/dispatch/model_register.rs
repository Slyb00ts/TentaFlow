// ===== File: dispatch/model_register.rs - handlers of the register of models =====
//
// Reading only: the program writes the history by itself. The register names the
// datasets, the services and the people of the whole organization, so it has a right
// of its own and no role gets in by its name.

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::model_register::{self as wire, Payload};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::handlers::parse_ts;
use super::prompts::Names;
use super::{read_rights, HandlerContext};
use crate::auth::ready_roles::right;
use crate::model_history::register::{self, DataState, Entry, State};
use crate::model_history::{Data, Event, Origin, Stage};
use crate::services::rbac::OrgContext;

/// The organization whose register the caller may read.
fn reader(ctx: &HandlerContext) -> Result<&OrgContext, ProtocolError> {
    read_rights::require(ctx, right::MODEL_REGISTRY_READ)?;
    ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "the register of models belongs to an organization, and this account is in none",
        )
    })
}

fn db_err(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("database error: {e}"))
}

fn reply(payload: Payload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::ModelRegisterBody(payload))
}

fn state(state: State) -> wire::State {
    match state {
        State::InUse => wire::State::InUse,
        State::Training => wire::State::Training,
        State::Unused => wire::State::Unused,
        State::Withdrawn => wire::State::Withdrawn,
    }
}

fn stage(stage: Stage) -> wire::Stage {
    match stage {
        Stage::Import => wire::Stage::Import,
        Stage::Training => wire::Stage::Training,
        Stage::Tuning => wire::Stage::Tuning,
        Stage::Evaluation => wire::Stage::Evaluation,
        Stage::Export => wire::Stage::Export,
        Stage::Deployment => wire::Stage::Deployment,
        Stage::Publication => wire::Stage::Publication,
        Stage::Withdrawal => wire::Stage::Withdrawal,
    }
}

fn moment(event: &Event, names: &mut Names<'_>) -> Result<wire::Moment, ProtocolError> {
    Ok(wire::Moment {
        stage: stage(event.stage),
        at_epoch: parse_ts(&event.at),
        actor: event
            .actor_id
            .as_deref()
            .map(|id| names.author(id))
            .transpose()?,
        reconstructed: event.details.reconstructed,
    })
}

fn model(entry: &Entry, names: &mut Names<'_>) -> Result<wire::Model, ProtocolError> {
    Ok(wire::Model {
        id: entry.model.id.clone(),
        name: entry.model.name.clone(),
        origin: match entry.model.origin {
            Origin::Trained => wire::Origin::Trained,
            Origin::Service => wire::Origin::Service,
            Origin::Provider => wire::Origin::Provider,
        },
        source: entry.source.clone(),
        state: state(entry.state),
        versions: entry
            .versions
            .iter()
            .rev()
            .map(|version| wire::Version {
                id: version.id.clone(),
                number: version.number as u32,
                state: state(version.state),
                since_epoch: parse_ts(&version.since),
            })
            .collect(),
        last: moment(&entry.last, names)?,
    })
}

fn data(item: &Data, state: DataState) -> wire::Data {
    wire::Data {
        asset_id: item.asset_id.clone(),
        version_id: item.version_id.clone(),
        digest: item.digest.clone(),
        name: item.name.clone(),
        rows: item.rows,
        created_at_epoch: parse_ts(&item.created_at),
        state: match state {
            DataState::Current => wire::DataState::Current,
            DataState::Changed => wire::DataState::Changed,
            DataState::Removed => wire::DataState::Removed,
        },
    }
}

fn text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

#[handler(variant = "ModelRegisterListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn model_register_list(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let org = reader(ctx)?;
    let entries = {
        let conn = ctx.state.db.read().map_err(db_err)?;
        register::list(&conn, &org.org_id).map_err(db_err)?
    };
    let mut names = Names::new(ctx);
    let models = entries
        .iter()
        .map(|entry| model(entry, &mut names))
        .collect::<Result<_, _>>()?;
    reply(Payload::ListResponse { models })
}

#[handler(variant = "ModelRegisterGetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn model_register_get(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let org = reader(ctx)?;
    let MessageBody::ModelRegisterBody(Payload::GetRequest { id }) = req else {
        return Err(ProtocolError::bad_request("expected GetRequest"));
    };
    let (entry, events) = {
        let conn = ctx.state.db.read().map_err(db_err)?;
        let (entry, events) = register::page(&conn, &org.org_id, id)
            .map_err(db_err)?
            .ok_or_else(|| ProtocolError::not_found("there is no such model"))?;
        let mut read = Vec::with_capacity(events.len());
        for event in events {
            let used = event
                .details
                .data
                .iter()
                .map(|item| Ok(data(item, register::data_state(&conn, &org.org_id, item)?)))
                .collect::<anyhow::Result<Vec<_>>>()
                .map_err(db_err)?;
            read.push((event, used));
        }
        (entry, read)
    };
    let mut names = Names::new(ctx);
    let events = events
        .into_iter()
        .map(|(event, data)| {
            Ok(wire::Event {
                moment: moment(&event, &mut names)?,
                server: names.server(
                    Some(&event.node_id)
                        .filter(|id| !id.is_empty())
                        .map(|id| &**id),
                ),
                version_id: event.model.version,
                algorithm: event.details.algorithm,
                algorithm_version: event.details.algorithm_version,
                parameters: event
                    .details
                    .parameters
                    .iter()
                    .map(|(name, value)| (name.clone(), text(value)))
                    .collect(),
                metrics: event.details.metrics.into_iter().collect(),
                compared: event.details.compared,
                data,
                data_total: event.details.data_total.map(|total| total as u64),
                seconds: event.details.seconds,
                source: event.details.source,
                service: event.details.service,
                served_as: event.details.served_as,
                task_id: event.details.task_id,
            })
        })
        .collect::<Result<_, ProtocolError>>()?;
    reply(Payload::GetResponse {
        model: model(&entry, &mut names)?,
        events,
    })
}
