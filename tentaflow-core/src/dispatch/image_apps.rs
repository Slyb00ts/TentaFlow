// ===== File: dispatch/image_apps.rs - applications that answer about a picture, built without code =====
//
// An application is a flow of three blocks: the picture, a model that reads it with
// a prompt of the library, the answer. Whoever may edit and publish flows may
// publish one, and gives it to groups. A person who only uses it runs the flow and
// learns its name and description, never the instruction.

use rusqlite::Connection;
use serde_json::{json, Value};
use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::image_apps::{ImageAppGroup, ImageAppSetup, ImageAppsPayload};
use tentaflow_protocol::{AppEntryWire, MessageBody, ProtocolError, ProtocolErrorCode};

use super::handlers::{
    audit, flow_write_err, invalidate_flow_cache, require_user_id, user_id_to_uuid,
    validate_flow_json_str,
};
use super::{model_rights, picture, HandlerContext, SessionAuthKind};
use crate::auth::acl;
use crate::db::models::{DbFlow, FlowParams};
use crate::db::repository::{self, access_changes, resource_permissions};
use crate::prompts::store::{self as prompts, Author, Draft, WriteError};

/// `flows.service_type` of such an application. The resolver picks no flow by it.
pub(crate) const SERVICE_TYPE: &str = "image_app";
/// The screen of the console that opens one.
const SCREEN: &str = "image-app";

const NAME_MAX_CHARS: usize = 80;
const DESCRIPTION_MAX_CHARS: usize = 300;
const INSTRUCTION_MAX_CHARS: usize = 20_000;

fn payload(req: &MessageBody) -> Result<&ImageAppsPayload, ProtocolError> {
    match req {
        MessageBody::ImageAppsBody(p) => Ok(p),
        _ => Err(ProtocolError::bad_request("expected ImageAppsBody")),
    }
}

fn reply(payload: ImageAppsPayload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::ImageAppsBody(payload))
}

fn db_err(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("database error: {e}"))
}

fn user(ctx: &HandlerContext) -> Result<String, ProtocolError> {
    Ok(user_id_to_uuid(&require_user_id(ctx)?))
}

/// What the instruction and the model of an application are, read from its flow.
#[derive(Debug, PartialEq, Eq)]
struct Blocks {
    model: String,
    prompt: String,
}

/// The settings a published application gives its model. Braces in the instruction are what the
/// author typed, not fields to fill in, so each stands for itself.
fn settings(model: &str, prompt: &str, instruction: &str) -> Value {
    let literal: serde_json::Map<String, Value> = crate::prompts::fields::names(instruction)
        .into_iter()
        .map(|name| (name.clone(), format!("{{{name}}}").into()))
        .collect();
    json!({ "model": model, "library_prompt_id": prompt, "prompt_values": literal })
}

fn graph(settings: Value) -> Value {
    json!({
        "nodes": [
            {"id": "picture", "type": "trigger", "position": {"x": 0, "y": 0}, "config": {}},
            {"id": "model", "type": "vision_llm", "position": {"x": 300, "y": 0}, "config": settings},
            {"id": "answer", "type": "output", "position": {"x": 600, "y": 0}, "config": {}},
        ],
        "edges": [
            {"from_node": "picture", "to_node": "model", "from_port": "image", "to_port": "in", "data_type": "image"},
            {"from_node": "model", "to_node": "answer", "from_port": "full", "to_port": "text", "data_type": "text"},
        ],
    })
}

/// The blocks of an application as this screen publishes it. `None` for one somebody took further
/// in the flow builder: this screen shows less than it holds and would write over the rest.
fn blocks(flow_json: &str) -> Option<Blocks> {
    let flow: Value = serde_json::from_str(flow_json).ok()?;
    let nodes = flow["nodes"].as_array()?;
    let model = nodes.iter().find(|node| node["type"] == "vision_llm")?;
    let own = ["model", "library_prompt_id", "prompt_values"];
    let settings = model["config"].as_object()?;
    if nodes.len() != 3 || !settings.keys().all(|key| own.contains(&key.as_str())) {
        return None;
    }
    Some(Blocks {
        model: settings.get("model")?.as_str()?.to_owned(),
        prompt: settings.get("library_prompt_id")?.as_str()?.to_owned(),
    })
}

/// An application the caller may use. One they may not is answered as one that is not there.
fn app(ctx: &HandlerContext, id: &str) -> Result<DbFlow, ProtocolError> {
    let gone = || ProtocolError::not_found("the application no longer exists");
    let flow = repository::get_flow(&ctx.state.db, id).map_err(db_err)?;
    let flow = flow.filter(|flow| flow.service_type.as_deref() == Some(SERVICE_TYPE));
    let flow = flow.ok_or_else(gone)?;
    let conn = ctx.state.db.read().map_err(db_err)?;
    if acl::may_use_flow(&conn, &user(ctx)?, id, None).map_err(db_err)? {
        Ok(flow)
    } else {
        Err(gone())
    }
}

/// The groups that may use an application.
fn groups_of(ctx: &HandlerContext, id: &str) -> Result<Vec<String>, ProtocolError> {
    let rules = resource_permissions::list_for_resource(&ctx.state.db, "flow", id);
    Ok(rules
        .map_err(db_err)?
        .into_iter()
        .filter(|rule| rule.subject_type == "group" && rule.access_level == "allow")
        .map(|rule| rule.subject_id)
        .collect())
}

/// The applications the person finds among their tiles.
pub(super) fn tiles(ctx: &HandlerContext, user: &str) -> Result<Vec<AppEntryWire>, ProtocolError> {
    let flows = repository::list_active_flows_of(&ctx.state.db, SERVICE_TYPE).map_err(db_err)?;
    let may_use = |conn: &Connection, flow: &DbFlow| acl::may_use_flow(conn, user, &flow.id, None);
    let conn = ctx.state.db.read().map_err(db_err)?;
    let mut tiles = Vec::new();
    for flow in flows {
        if !may_use(&conn, &flow).map_err(db_err)? {
            continue;
        }
        tiles.push(AppEntryWire {
            addon_id: flow.id,
            package_id: SERVICE_TYPE.into(),
            kind: "native".into(),
            title: flow.name,
            title_key: None,
            icon: "image".into(),
            description: flow.description.unwrap_or_default(),
            description_key: None,
            // After the applications that came with TentaFlow and its add-ons.
            sort_order: 1000,
            enabled: true,
            target: SCREEN.into(),
            permissions: Vec::new(),
            layout: "default".into(),
        });
    }
    Ok(tiles)
}

#[handler(variant = "ImageAppsModelsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn image_apps_models(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let ImageAppsPayload::ModelsRequest { flow_id, model_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected ModelsRequest"));
    };
    let model = model_id.as_deref().unwrap_or_default();
    let found = picture::readers(ctx, flow_id.as_deref(), model).await?;
    reply(ImageAppsPayload::ModelsResponse {
        reads: found.reads,
        models: found.models,
        refusal: found.refusal,
    })
}

#[handler(variant = "ImageAppsGetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn image_apps_get(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let ImageAppsPayload::GetRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected GetRequest"));
    };
    let flow = app(ctx, id)?;
    let may_change = SessionAuthKind::PowerUser.session_satisfies(&ctx.session);
    let setup = match blocks(&flow.flow_json).filter(|_| may_change) {
        Some(blocks) => Some(ImageAppSetup {
            // A prompt deleted meanwhile leaves the field empty, to be written again.
            instruction: prompts::get(&ctx.state.db, &blocks.prompt)
                .map_err(db_err)?
                .map(|prompt| prompt.content)
                .unwrap_or_default(),
            model: blocks.model,
            groups: groups_of(ctx, id)?,
            version: flow.version,
        }),
        None => None,
    };
    reply(ImageAppsPayload::GetResponse {
        name: flow.name,
        description: flow.description.unwrap_or_default(),
        setup,
    })
}

#[handler(variant = "ImageAppsGroupsRequest", since = (1, 0))]
#[policy(PowerUser)]
#[observed]
pub fn image_apps_groups(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    payload(req)?;
    let groups = repository::list_groups(&ctx.state.db).map_err(db_err)?;
    reply(ImageAppsPayload::GroupsResponse {
        groups: groups
            .into_iter()
            .map(|group| ImageAppGroup {
                id: group.id,
                name: group.name,
            })
            .collect(),
    })
}

/// A text somebody typed, trimmed and within its limit.
fn typed<'a>(value: &'a str, max: usize, what: &str) -> Result<&'a str, ProtocolError> {
    let value = value.trim();
    if value.chars().count() > max {
        return Err(ProtocolError::bad_request(format!(
            "the {what} is longer than {max} characters"
        )));
    }
    Ok(value)
}

fn required<'a>(value: &'a str, max: usize, what: &str) -> Result<&'a str, ProtocolError> {
    match typed(value, max, what)? {
        "" => Err(ProtocolError::bad_request(format!("the {what} is empty"))),
        value => Ok(value),
    }
}

/// Lets the chosen groups, and no other ones, use the application.
fn share(ctx: &HandlerContext, by: &str, id: &str, chosen: &[String]) -> Result<(), ProtocolError> {
    let about = format!("flow:{id}");
    let set = |group: &str, level: Option<&str>| {
        let entry = match level {
            Some(_) => "iam.permission.set",
            None => "iam.permission.clear",
        };
        access_changes::change_rule(
            &ctx.state.db,
            access_changes::By {
                user_id: Some(by),
                node_id: Some(&ctx.state.local_node_id),
                module: None,
            },
            &[(entry, &about)],
            &access_changes::Rule {
                resource_type: "flow",
                resource_id: id,
                subject_type: "group",
                subject_id: group,
                action: None,
            },
            level,
        )
        .map_err(db_err)
    };
    let had = groups_of(ctx, id)?;
    for group in had.iter().filter(|group| !chosen.contains(group)) {
        set(group, None)?;
    }
    for group in chosen.iter().filter(|group| !had.contains(group)) {
        set(group, Some("allow"))?;
    }
    Ok(())
}

#[handler(variant = "ImageAppsSaveRequest", since = (1, 0))]
#[policy(PowerUser)]
#[observed]
pub fn image_apps_save(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let ImageAppsPayload::SaveRequest {
        id,
        version,
        name,
        description,
        instruction,
        model,
        groups,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected SaveRequest"));
    };
    let user = user(ctx)?;
    let name = required(name, NAME_MAX_CHARS, "name")?;
    let description = typed(description, DESCRIPTION_MAX_CHARS, "description")?;
    let instruction = required(instruction, INSTRUCTION_MAX_CHARS, "instruction")?;
    let model = required(model, 300, "model")?;
    let known = repository::list_groups(&ctx.state.db).map_err(db_err)?;
    if let Some(gone) = groups
        .iter()
        .find(|id| !known.iter().any(|group| group.id == **id))
    {
        return Err(ProtocolError::bad_request(format!(
            "the group '{gone}' does not exist"
        )));
    }
    let db = &ctx.state.db;
    let author = Author {
        user_id: Some(&user),
        node_id: &ctx.state.local_node_id,
    };
    let draft = Draft {
        name,
        description,
        content: instruction,
        note: "",
    };
    let params = |flow_json| FlowParams {
        name,
        description: Some(description).filter(|text| !text.is_empty()),
        is_default: false,
        service_type: Some(SERVICE_TYPE),
        flow_json,
        status: "active",
        published_model_name: None,
        actor_user_id: Some(&user),
    };
    let check = |before: Option<&str>, flow_json: &str| {
        validate_flow_json_str(ctx, flow_json)?;
        model_rights::require_named_in_flow(ctx, before, flow_json)
    };

    let (id, entry) = match (id, version) {
        (None, _) => {
            // The flow names the prompt, so the right to the model is asked before either exists.
            check(None, &graph(settings(model, "", instruction)).to_string())?;
            let prompt = prompts::create(db, draft, author).map_err(db_err)?;
            let flow = graph(settings(model, &prompt.id, instruction)).to_string();
            match repository::create_flow(db, &params(&flow)) {
                Ok(id) => (id, "flow.create"),
                Err(error) => {
                    // Nobody would find the text of an application that was not published.
                    if let Err(left) = prompts::delete(db, &prompt.id, Some(&user)) {
                        tracing::warn!(prompt = %prompt.id, "a prompt without its application stays: {left}");
                    }
                    return Err(flow_write_err(error));
                }
            }
        }
        (Some(id), Some(version)) => {
            let existing = app(ctx, id)?;
            let before = blocks(&existing.flow_json).ok_or_else(|| {
                ProtocolError::bad_request("the application was changed in the flow builder")
            })?;
            let kept = prompts::get(db, &before.prompt).map_err(db_err)?;
            check(
                Some(&existing.flow_json),
                &graph(settings(model, &before.prompt, instruction)).to_string(),
            )?;
            let prompt = match &kept {
                Some(prompt) => prompt.id.clone(),
                None => prompts::create(db, draft, author).map_err(db_err)?.id,
            };
            let flow = graph(settings(model, &prompt, instruction)).to_string();
            repository::update_flow_with_snapshot(db, id, *version, &params(&flow), Some(&user))
                .map_err(|error| match error.to_string() {
                    text if text.contains("CONFLICT") => ProtocolError::new(
                        ProtocolErrorCode::BadRequest,
                        "somebody else changed the application in the meantime",
                    ),
                    _ => flow_write_err(error),
                })?;
            // The version of the flow was checked above, so nobody else is writing the text now.
            if let Some(prompt) = kept {
                match prompts::update(db, &prompt.id, &prompt.version_id, draft, author) {
                    Ok(_) | Err(WriteError::Unchanged) => {}
                    Err(error) => return Err(db_err(error)),
                }
            }
            (id.clone(), "flow.update")
        }
        (Some(_), None) => {
            return Err(ProtocolError::bad_request(
                "a change has to name the version it was made from",
            ))
        }
    };
    share(ctx, &user, &id, groups)?;
    invalidate_flow_cache();
    audit(
        ctx,
        Some(&user),
        entry,
        Some(&format!("flow:{id}")),
        Some(name),
    );
    reply(ImageAppsPayload::SavedResponse { id })
}

#[cfg(test)]
#[path = "image_apps_tests.rs"]
mod tests;
