// ============ File: process_records.rs - records of application forms steered by a process ============

use tentaflow_protocol::processes::{
    ProcessLookupItem, ProcessPayload as P, ProcessRecordRef, ProcessRecordTarget,
};
use tentaflow_protocol::ProtocolError;

use super::processes::{error, stamp};
use super::HandlerContext;
use crate::processes::app_forms::{commands, files};
use crate::processes::repository::{CancelledJobClaim, ProcessActor};
use crate::processes::runtime;

const MAX_LOOKUP_ITEMS: usize = 20;
const MAX_LOOKUP_CHARS: usize = 200;

/// The worker carries the case on and tells the addon.
fn wake(ctx: &HandlerContext, claims: &[CancelledJobClaim]) {
    if let Some(executor) = ctx.state.router.flow_dispatcher() {
        runtime::signal_cancelled_claims(executor, claims);
    }
}

/// The record after a change. The change may have taken the caller's last ground
/// to see it, which is no failure.
fn shown(
    ctx: &HandlerContext,
    actor: &ProcessActor,
    locale: &str,
    target: &ProcessRecordTarget,
) -> Result<P, ProtocolError> {
    let record = match commands::get(&ctx.state.db, actor, locale, target, None) {
        Ok((record, _)) => record,
        Err(refused) if is_missing(&refused) => None,
        Err(failed) => return Err(error(failed)),
    };
    Ok(P::RecordResponse { record, not_modified: false })
}

fn is_missing(failure: &anyhow::Error) -> bool {
    failure
        .downcast_ref::<crate::processes::human_tasks::TaskRefusal>()
        .is_some_and(|refusal| refusal.code == "record_missing")
}

pub(super) fn answer(
    payload: &P,
    ctx: &HandlerContext,
    actor: &ProcessActor,
) -> Result<P, ProtocolError> {
    let pool = &ctx.state.db;
    let at_ms = chrono::Utc::now().timestamp_millis();
    let whole = |record: &ProcessRecordRef| ProcessRecordTarget::Record(record.clone());
    match payload {
        P::FormListRequest { locale } => Ok(P::FormListResponse {
            forms: commands::list_forms(pool, actor, locale).map_err(error)?,
        }),
        P::FormBindingSetRequest { locale, addon_id, form_id, definition_id } => {
            Ok(P::FormBindingSetResponse {
                form: commands::bind(
                    pool, actor, locale, addon_id, form_id, definition_id.as_deref(), at_ms,
                )
                .map_err(error)?,
            })
        }
        P::RecordListRequest { .. } => commands::list(pool, actor, payload).map_err(error),
        P::RecordGetRequest { locale, target, if_revision } => {
            let (record, not_modified) =
                commands::get(pool, actor, locale, target, *if_revision).map_err(error)?;
            Ok(P::RecordResponse { record, not_modified })
        }
        P::RecordCreateRequest { command_id, locale, addon_id, form_id, values } => {
            let stamp = stamp(payload, command_id)?;
            let record = commands::create(
                pool, actor, &stamp, addon_id, form_id, None, values, at_ms,
            )
            .map_err(error)?;
            wake(ctx, &[]);
            shown(ctx, actor, locale, &whole(&record))
        }
        P::RecordStartRequest { command_id, locale, record } => {
            commands::start(pool, actor, &stamp(payload, command_id)?, record, at_ms)
                .map_err(error)?;
            wake(ctx, &[]);
            shown(ctx, actor, locale, &whole(record))
        }
        P::RecordEditRequest { locale, record, values } => {
            commands::edit(pool, actor, record, values, at_ms).map_err(error)?;
            wake(ctx, &[]);
            shown(ctx, actor, locale, &whole(record))
        }
        P::RecordCommentAddRequest { locale, target, text } => {
            commands::add_comment(pool, actor, target, text, at_ms).map_err(error)?;
            shown(ctx, actor, locale, target)
        }
        P::RecordCommentRemoveRequest { locale, target, comment_id } => {
            commands::remove_comment(pool, actor, target, comment_id).map_err(error)?;
            shown(ctx, actor, locale, target)
        }
        P::RecordActionRequest { command_id, locale, record, action_id, note } => {
            let stamp = stamp(payload, command_id)?;
            let claims = commands::act(pool, actor, &stamp, record, action_id, note, at_ms)
                .map_err(error)?;
            wake(ctx, &claims);
            shown(ctx, actor, locale, &whole(record))
        }
        P::RecordRemindRequest { locale, record, user_task_id } => {
            commands::remind(pool, actor, record, user_task_id, at_ms).map_err(error)?;
            wake(ctx, &[]);
            shown(ctx, actor, locale, &whole(record))
        }
        P::RecordTaskCompleteRequest { command_id, locale, instance_id, user_task_id, outputs } => {
            let stamp = stamp(payload, command_id)?;
            let claims = commands::complete(
                pool, actor, &stamp, instance_id, user_task_id, outputs, at_ms,
            )
            .map_err(error)?;
            wake(ctx, &claims);
            let target = ProcessRecordTarget::Task {
                instance_id: instance_id.clone(),
                user_task_id: user_task_id.clone(),
            };
            shown(ctx, actor, locale, &target)
        }
        P::RecordFileAddRequest { upload_id, name } => {
            let bytes = super::documents::take_upload(upload_id, &actor.user_id)?;
            Ok(P::RecordFileAddResponse {
                file: files::add(pool, actor, name, &bytes, at_ms).map_err(error)?,
            })
        }
        P::RecordFileReadRequest { target, file_id, offset } => {
            let part =
                commands::read_file(pool, actor, target, file_id, *offset).map_err(error)?;
            Ok(P::RecordFileReadResponse { name: part.name, size: part.size, bytes: part.bytes })
        }
        P::RecordLookupRequest { addon_id, form_id, field_id, query } => {
            let tool =
                commands::lookup_of(pool, actor, addon_id, form_id, field_id).map_err(error)?;
            Ok(P::RecordLookupResponse { items: suggestions(ctx, actor, tool, query) })
        }
        _ => Err(ProtocolError::bad_request("expected a record request")),
    }
}

/// Asks the other addon's tool, with the rights of the person who types. A
/// suggestion is a help and never a condition: without the addon, without the
/// right to it or without an answer the field is simply typed by hand.
fn suggestions(
    ctx: &HandlerContext,
    actor: &ProcessActor,
    tool: Option<commands::LookupTool>,
    query: &str,
) -> Vec<ProcessLookupItem> {
    let query: String = query.trim().chars().take(MAX_LOOKUP_CHARS).collect();
    let (Some(tool), Some(manager)) = (tool, &ctx.state.addon_manager) else { return Vec::new() };
    if query.is_empty() {
        return Vec::new();
    }
    let answer = manager.call_tool(
        &tool.addon_id,
        &tool.tool_name,
        serde_json::json!({ "query": query, "limit": MAX_LOOKUP_ITEMS }),
        &actor.user_id,
        &actor.org_id,
    );
    let answer = match answer {
        Ok(answer) => answer,
        Err(failure) => {
            tracing::debug!(addon = %tool.addon_id, error = %failure, "no suggestions for a field");
            return Vec::new();
        }
    };
    let text = |item: &serde_json::Value, key: &str| -> String {
        let text = item.get(key).and_then(serde_json::Value::as_str).unwrap_or_default();
        text.trim().chars().take(MAX_LOOKUP_CHARS).collect()
    };
    answer
        .get("suggestions")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| ProcessLookupItem { value: text(item, "value"), hint: text(item, "hint") })
        .filter(|item| !item.value.is_empty())
        .take(MAX_LOOKUP_ITEMS)
        .collect()
}
