// ===== File: dispatch/flow_apps.rs - a flow as an application: a form, and what the flow made of it =====
//
// The author of a flow chooses the fields people fill in (`FlowDefinition::app`).
// Whoever may use the flow finds it among their applications, sends the values and
// reads the result of the last blocks, whatever model or service stands behind
// them. The work is a job (`api/flow_jobs.rs`), so nobody has to keep the page open.

use std::collections::HashSet;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{json, Map, Value};
use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::flow_apps::{AppField, AppFieldKind, AppFile, AppRun, FlowAppsPayload};
use tentaflow_protocol::{AppEntryWire, MessageBody, ProtocolError, ProtocolErrorCode};

use super::handlers::{require_user_id, user_id_to_uuid};
use super::{documents, image_apps, HandlerContext};
use crate::api::flow_jobs::{self, app_place, Job, Jobs, Order, State, Work};
use crate::auth::acl;
use crate::db::models::DbFlow;
use crate::db::repository;
use crate::flow_engine::types::{FlowApp, FlowDefinition};

const FIELDS_MAX: usize = 40;
const OPTIONS_MAX: usize = 200;
const NAME_MAX_CHARS: usize = 120;
const TEXT_MAX_CHARS: usize = 200_000;
/// All files of one form. The console shows the same limit.
const FILES_MAX_BYTES: usize = 25 * 1024 * 1024;
/// One frame of a result.
const PART_BYTES: u64 = 512 * 1024;
const RUNS_SHOWN: u32 = 20;

fn payload(req: &MessageBody) -> Result<&FlowAppsPayload, ProtocolError> {
    match req {
        MessageBody::FlowAppsBody(p) => Ok(p),
        _ => Err(ProtocolError::bad_request("expected FlowAppsBody")),
    }
}

fn reply(payload: FlowAppsPayload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::FlowAppsBody(payload))
}

fn internal(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("applications with a form: {e:#}"))
}

/// Why the form of an application cannot be saved.
pub(super) fn check(app: &FlowApp) -> Result<(), String> {
    if app.fields.is_empty() || app.fields.len() > FIELDS_MAX {
        return Err(format!("a form has from 1 to {FIELDS_MAX} fields"));
    }
    let mut ids = HashSet::new();
    for AppField {
        id,
        name,
        kind,
        options,
        ..
    } in &app.fields
    {
        let is_name = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if id.is_empty()
            || id.len() > 60
            || id.starts_with(|c: char| c.is_ascii_digit())
            || !id.chars().all(is_name)
        {
            return Err(format!("the field id '{id}' is not a-z, 0-9 and _"));
        }
        if !ids.insert(id) {
            return Err(format!("two fields have the id '{id}'"));
        }
        if name.trim().is_empty() || name.chars().count() > NAME_MAX_CHARS {
            return Err(format!(
                "the field '{id}' needs a name of up to {NAME_MAX_CHARS} characters"
            ));
        }
        let different: HashSet<&str> = options.iter().map(|option| option.trim()).collect();
        let fits = match kind {
            AppFieldKind::Choice => (1..=OPTIONS_MAX).contains(&options.len()),
            _ => options.is_empty(),
        };
        if !fits || different.len() != options.len() || different.contains("") {
            return Err(format!("the field '{id}' has wrong options"));
        }
    }
    Ok(())
}

/// The applications of this kind the person finds among their tiles.
pub(super) fn tiles(ctx: &HandlerContext, user: &str) -> Result<Vec<AppEntryWire>, ProtocolError> {
    let flows = repository::list_active_flow_apps(&ctx.state.db).map_err(internal)?;
    let look = image_apps::Look {
        kind: "flow_app",
        icon: "file-text",
        screen: "flow-app",
    };
    image_apps::tiles_of(ctx, user, flows, look)
}

/// An application and the person who asks for it.
struct Opened {
    flow: DbFlow,
    app: FlowApp,
    user: String,
}

/// An application the caller may use. One they may not is answered as one that is not there.
fn open(ctx: &HandlerContext, id: &str) -> Result<Opened, ProtocolError> {
    let gone = || ProtocolError::not_found("the application no longer exists");
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    let flow = repository::get_flow(&ctx.state.db, id)
        .map_err(internal)?
        .filter(|flow| flow.status == "active")
        .ok_or_else(gone)?;
    let app = serde_json::from_str::<FlowDefinition>(&flow.flow_json)
        .ok()
        .and_then(|flow| flow.app)
        .ok_or_else(gone)?;
    let conn = ctx.state.db.read().map_err(internal)?;
    if acl::may_use_flow(&conn, &user, id, None).map_err(internal)? {
        Ok(Opened { flow, app, user })
    } else {
        Err(gone())
    }
}

fn jobs() -> Result<&'static Arc<Jobs>, ProtocolError> {
    flow_jobs::jobs().ok_or_else(|| {
        ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            "this server takes no work for flows now",
        )
    })
}

fn run(job: Job) -> AppRun {
    AppRun {
        id: job.id,
        state: job.state.as_str().into(),
        created_ms: job.created_ms,
        ended_ms: job.ended_ms,
        error: job.error.map(|(code, _)| code),
    }
}

fn runs(id: &str, user: &str) -> Result<Vec<AppRun>, ProtocolError> {
    let owner = flow_jobs::of_user(user);
    let last = jobs()?.last(&app_place(id), &owner, RUNS_SHOWN);
    Ok(last.map_err(internal)?.into_iter().map(run).collect())
}

fn job(id: &str, user: &str, run_id: &str) -> Result<Job, ProtocolError> {
    let owner = flow_jobs::of_user(user);
    jobs()?
        .find(&app_place(id), &owner, run_id)
        .map_err(internal)?
        .ok_or_else(|| ProtocolError::not_found("the result is no longer kept"))
}

/// The document the flow works on: every field is there, an empty one as `null`.
fn document(
    app: &FlowApp,
    values: &str,
    files: &[AppFile],
    user: &str,
) -> Result<Value, ProtocolError> {
    let mut given: Map<String, Value> = serde_json::from_str(values)
        .map_err(|_| ProtocolError::bad_request("the values are not a JSON object"))?;
    let mut document = Map::new();
    let mut left = FILES_MAX_BYTES;
    for field in &app.fields {
        let wrong = |why: &str| {
            ProtocolError::bad_request(format!("the field '{}': {why}", field.id))
                .because("field", [("name", field.name.as_str())])
        };
        let value = given.remove(&field.id).unwrap_or(Value::Null);
        let value = match (field.kind, value) {
            (AppFieldKind::File, _) => match files.iter().find(|file| file.field == field.id) {
                None => Value::Null,
                Some(file) => {
                    let bytes = documents::take_upload(&file.upload_id, user)?;
                    left = left
                        .checked_sub(bytes.len())
                        .ok_or_else(|| wrong("the files are too large"))?;
                    json!({
                        "name": file.name,
                        "type": file.mime,
                        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                    })
                }
            },
            (_, Value::Null) => Value::Null,
            (AppFieldKind::Text | AppFieldKind::LongText, Value::String(text)) => {
                if text.chars().count() > TEXT_MAX_CHARS {
                    return Err(wrong("the text is too long"));
                }
                match text.trim() {
                    "" => Value::Null,
                    _ => Value::String(text),
                }
            }
            (AppFieldKind::Number, value @ Value::Number(_))
            | (AppFieldKind::YesNo, value @ Value::Bool(_)) => value,
            (AppFieldKind::Choice, Value::String(option)) if field.options.contains(&option) => {
                Value::String(option)
            }
            (AppFieldKind::Date, Value::String(day))
                if chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").is_ok() =>
            {
                Value::String(day)
            }
            _ => return Err(wrong("the value does not fit the field")),
        };
        if field.required && value.is_null() {
            return Err(wrong("a value is required"));
        }
        document.insert(field.id.clone(), value);
    }
    match given.keys().next() {
        Some(unknown) => Err(ProtocolError::bad_request(format!(
            "the form has no field '{unknown}'"
        ))),
        None => Ok(Value::Object(document)),
    }
}

#[handler(variant = "FlowAppsGetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn flow_apps_get(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let FlowAppsPayload::GetRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected GetRequest"));
    };
    let Opened { flow, app, user } = open(ctx, id)?;
    reply(FlowAppsPayload::GetResponse {
        name: flow.name,
        description: flow.description.unwrap_or_default(),
        fields: app.fields,
        runs: runs(id, &user)?,
    })
}

#[handler(variant = "FlowAppsStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn flow_apps_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let FlowAppsPayload::StartRequest { id, values, files } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected StartRequest"));
    };
    let Opened { app, user, .. } = open(ctx, id)?;
    let org_id = ctx.org_context.as_ref().map_or_else(
        || crate::services::org::DEFAULT_ORG_ID.to_string(),
        |org| org.org_id.clone(),
    );
    let input = document(&app, values, files, &user)?;
    let order = Order {
        owner: flow_jobs::of_user(&user),
        work: Work::App {
            flow_id: id.clone(),
            user_id: user,
            org_id,
        },
        input,
    };
    let taken = jobs()?.take(&ctx.state.router, order).map_err(internal)?;
    let job = taken.ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::RateLimited, "too much work waits")
            .because("busy", [] as [(&str, &str); 0])
    })?;
    reply(FlowAppsPayload::StartResponse { run: run(job) })
}

#[handler(variant = "FlowAppsRunsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn flow_apps_runs(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let FlowAppsPayload::RunsRequest { id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected RunsRequest"));
    };
    let user = open(ctx, id)?.user;
    let runs = runs(id, &user)?;
    reply(FlowAppsPayload::RunsResponse { runs })
}

#[handler(variant = "FlowAppsResultRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn flow_apps_result(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let FlowAppsPayload::ResultRequest { id, run_id, offset } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected ResultRequest"));
    };
    let job = job(id, &open(ctx, id)?.user, run_id)?;
    if job.state != State::Done {
        return Err(ProtocolError::bad_request("the work has no result"));
    }
    let (total, bytes) = jobs()?.part(&job, *offset, PART_BYTES).map_err(internal)?;
    reply(FlowAppsPayload::ResultResponse {
        mime: job.mime,
        name: job.name,
        total,
        bytes,
    })
}

#[handler(variant = "FlowAppsStopRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn flow_apps_stop(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let FlowAppsPayload::StopRequest { id, run_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected StopRequest"));
    };
    let user = open(ctx, id)?.user;
    let job = job(id, &user, run_id)?;
    jobs()?.stop(&job).map_err(internal)?;
    let runs = runs(id, &user)?;
    reply(FlowAppsPayload::StopResponse { runs })
}

#[cfg(test)]
#[path = "flow_apps_tests.rs"]
mod tests;
