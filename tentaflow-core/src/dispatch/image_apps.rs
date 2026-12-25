// ===== File: dispatch/image_apps.rs - applications that answer about a picture, built without code =====
//
// An application is a flow of three blocks: the picture, a model that reads it with
// a prompt of the library, the answer. Whoever may edit and publish flows may
// publish one, and gives it to groups. A person who only uses it runs the flow and
// learns its name and description, never the instruction.

use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{json, Value};
use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::image_apps::{ImageAppGroup, ImageAppSetup, ImageAppsPayload};
use tentaflow_protocol::{AppEntryWire, AppFamily, AppGroup, MessageBody, ProtocolError, ProtocolErrorCode};

use super::handlers::{
    audit, flow_write_err, invalidate_flow_cache, require_user_id, user_id_to_uuid,
    validate_flow_json_str,
};
use super::{model_rights, picture, HandlerContext, SessionAuthKind};
use crate::auth::acl;
use crate::db::models::{DbFlow, FlowParams, UserGroup};
use crate::db::repository::{self, access_changes, resource_permissions};
use crate::db::DbPool;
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
            {"id": "model", "type": "vision_llm", "position": {"x": 360, "y": 0}, "config": settings},
            {"id": "answer", "type": "output", "position": {"x": 720, "y": 0}, "config": {}},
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

/// How the applications of one kind look among the tiles.
pub(super) struct Look {
    pub kind: &'static str,
    pub icon: &'static str,
    pub screen: &'static str,
}

/// The applications the person finds among their tiles.
pub(super) fn tiles(ctx: &HandlerContext, user: &str) -> Result<Vec<AppEntryWire>, ProtocolError> {
    let flows = repository::list_active_flows_of(&ctx.state.db, SERVICE_TYPE).map_err(db_err)?;
    let look = Look {
        kind: SERVICE_TYPE,
        icon: "image",
        screen: SCREEN,
    };
    tiles_of(ctx, user, flows, look)
}

/// The tiles of the flows the person may use.
pub(super) fn tiles_of(
    ctx: &HandlerContext,
    user: &str,
    flows: Vec<DbFlow>,
    look: Look,
) -> Result<Vec<AppEntryWire>, ProtocolError> {
    let may_use = |conn: &Connection, flow: &DbFlow| acl::may_use_flow(conn, user, &flow.id, None);
    let conn = ctx.state.db.read().map_err(db_err)?;
    let mut tiles = Vec::new();
    for flow in flows {
        if !may_use(&conn, &flow).map_err(db_err)? {
            continue;
        }
        tiles.push(AppEntryWire {
            addon_id: flow.id,
            package_id: look.kind.into(),
            kind: "native".into(),
            title: flow.name,
            title_key: None,
            icon: look.icon.into(),
            description: flow.description.unwrap_or_default(),
            description_key: None,
            // After the applications that came with TentaFlow and its add-ons.
            sort_order: 1000,
            enabled: true,
            target: look.screen.into(),
            permissions: Vec::new(),
            layout: "default".into(),
            group: AppGroup::Daily,
            family: AppFamily::Thinking,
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

/// Lets the chosen groups, and no other ones, use the application. This screen gives a right and
/// takes it back; what an administrator has forbidden a group stays forbidden.
fn share(
    tx: &Transaction<'_>,
    by: access_changes::By<'_>,
    id: &str,
    known: &[UserGroup],
    chosen: &[String],
) -> Result<(), ProtocolError> {
    let about = format!("flow:{id}");
    for group in known {
        let rule = |resource_id| access_changes::Rule {
            resource_type: "flow",
            resource_id,
            subject_type: "group",
            subject_id: &group.id,
            action: None,
        };
        let level = |of| access_changes::rule_level(tx, &rule(of)).map_err(db_err);
        let now = level(id)?;
        let wanted = chosen.contains(&group.id);
        if wanted == (now.as_deref() == Some("allow")) {
            continue;
        }
        let forbidden = [now, level(resource_permissions::EVERY)?]
            .iter()
            .any(|level| level.as_deref() == Some("deny"));
        let (entry, level) = match (wanted, forbidden) {
            (true, true) => {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::PolicyDenied,
                    format!("an administrator keeps the group '{}' away", group.name),
                )
                .because("group_forbidden", [("group", group.name.as_str())]))
            }
            (true, false) => ("iam.permission.set", Some("allow")),
            (false, _) => ("iam.permission.clear", None),
        };
        access_changes::change_rule_tx(tx, by, &[(entry, &about)], &rule(id), level)
            .map_err(db_err)?;
    }
    Ok(())
}

/// One write of all that an application is made of: refused or failed midway, it leaves the
/// application as it was, or none at all.
fn in_one_write<T>(
    db: &DbPool,
    write: impl FnOnce(&Transaction<'_>) -> Result<T, ProtocolError>,
) -> Result<T, ProtocolError> {
    let mut conn = db.write().map_err(db_err)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let written = write(&tx)?;
    tx.commit().map_err(db_err)?;
    Ok(written)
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
    let changed = match (id, version) {
        (None, _) => None,
        (Some(id), Some(version)) => {
            let flow = app(ctx, id)?;
            let before = blocks(&flow.flow_json).ok_or_else(|| {
                ProtocolError::bad_request("the application was changed in the flow builder")
            })?;
            Some((flow, before.prompt, *version))
        }
        (Some(_), None) => {
            return Err(ProtocolError::bad_request(
                "a change has to name the version it was made from",
            ))
        }
    };
    let kept = match &changed {
        // A prompt deleted meanwhile is written again as a new one.
        Some((_, prompt, _)) => prompts::get(db, prompt).map_err(db_err)?,
        None => None,
    };
    let planned = graph(settings(model, "", instruction)).to_string();
    validate_flow_json_str(ctx, &planned)?;
    let before = changed.as_ref().map(|(flow, ..)| flow.flow_json.as_str());
    model_rights::require_named_in_flow(ctx, before, &planned)?;

    let changed_meanwhile =
        || ProtocolError::bad_request("somebody else changed the application in the meantime");
    let by = access_changes::By {
        user_id: Some(&user),
        node_id: Some(&ctx.state.local_node_id),
        module: None,
    };
    let id = in_one_write(db, |tx| {
        let prompt = match kept {
            Some(prompt) => {
                match prompts::update_tx(tx, &prompt.id, &prompt.version_id, draft, author) {
                    Ok(_) | Err(WriteError::Unchanged) => prompt.id,
                    Err(WriteError::Outdated(_)) => return Err(changed_meanwhile()),
                    Err(error) => return Err(db_err(error)),
                }
            }
            None => prompts::create_tx(tx, draft, author).map_err(db_err)?.id,
        };
        let flow_json = graph(settings(model, &prompt, instruction)).to_string();
        let params = FlowParams {
            name,
            description: Some(description).filter(|text| !text.is_empty()),
            is_default: false,
            service_type: Some(SERVICE_TYPE),
            flow_json: &flow_json,
            status: "active",
            published_model_name: None,
            actor_user_id: Some(&user),
        };
        let id = match &changed {
            Some((flow, _, version)) => {
                let id = flow.id.as_str();
                repository::update_flow_with_snapshot_tx(tx, id, *version, &params, Some(&user))
                    .map_err(|error| match error.to_string() {
                        text if text.contains("CONFLICT") => changed_meanwhile(),
                        _ => flow_write_err(error),
                    })?;
                flow.id.clone()
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                repository::create_flow_tx(tx, &id, &params).map_err(flow_write_err)?;
                id
            }
        };
        share(tx, by, &id, &known, groups)?;
        Ok(id)
    })?;
    invalidate_flow_cache();
    audit(
        ctx,
        Some(&user),
        match changed {
            Some(_) => "flow.update",
            None => "flow.create",
        },
        Some(&format!("flow:{id}")),
        Some(name),
    );
    reply(ImageAppsPayload::SavedResponse { id })
}

#[cfg(test)]
#[path = "image_apps_tests.rs"]
mod tests;
