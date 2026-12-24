// =============================================================================
// File: dispatch/s3/journal.rs - who did what with the files, for the audit screen
//
// The access logs of the stores of the caller's organization, on every node that
// keeps files, put together newest first. It needs the right to read the audit
// log and no right to a store: an auditor has none. Only an administrator reads
// the names of the objects; anybody else sees a mark (`audit::object_names`).
// =============================================================================

use std::collections::BTreeMap;
use std::time::Duration;

use tentaflow_protocol::s3::{S3AccessEntry, S3AccessLogFilters, S3NodeRef, S3Payload};
use tentaflow_protocol::{MessageBody, ProtocolError};

use super::objects::subject_name;
use super::{block_on, db_err, org_of, repo, repository, HandlerContext, PACKAGE_ID};
use crate::audit::object_names::ObjectMarks;
use crate::auth::ready_roles::right;
use crate::dispatch::handlers::session_is_admin;
use crate::dispatch::{app_route, read_rights, run_sync_handler};
use crate::s3::access_log::{page_of_file, Before, PageQuery, StoredRecord};
use crate::s3::{self as app};

const PAGE_MAX: u32 = 200;
const ASK_LIMIT: Duration = Duration::from_secs(10);

pub(super) fn list(
    ctx: &HandlerContext,
    filters: &S3AccessLogFilters,
    before: Option<&str>,
    limit: u32,
) -> Result<S3Payload, ProtocolError> {
    read_rights::require(ctx, right::AUDIT_READ)?;
    // A node that puts a page together asks for one record more.
    let most = PAGE_MAX + u32::from(!ctx.origin.is_local());
    let limit = limit.clamp(1, most) as usize;
    let before = before.map(start_of_page).transpose()?;
    let instances = instances_of(ctx)?;
    let names_hidden = !session_is_admin(ctx);

    let mut records = Vec::new();
    for instance_id in &instances {
        let query = PageQuery {
            from_ms: filters.from_ms,
            to_ms: filters.to_ms,
            made_by: made_by(ctx, instance_id, filters.person.as_deref())?,
            bucket: filters.bucket.clone().filter(|b| !b.is_empty()),
            refused: filters.refused,
            before: before.clone(),
            limit: limit + 1,
        };
        records.extend(here(ctx, instance_id, &query, names_hidden)?);
    }
    let mut away = Vec::new();
    // The node that was asked puts the answers together.
    if ctx.origin.is_local() {
        let question = S3Payload::AccessLogRequest {
            filters: filters.clone(),
            before: before.as_ref().map(end_of_page),
            // One more than the page: whether something is left.
            limit: limit as u32 + 1,
        };
        let (told, silent) = ask_others(ctx, &instances, question)?;
        records.extend(told);
        away = silent;
    }
    records.sort_by(|a, b| place(b).cmp(&place(a)));
    let more = records.len() > limit;
    records.truncate(limit);
    Ok(S3Payload::AccessLogResponse {
        next: records
            .last()
            .filter(|_| more)
            .map(|last| end_of_page(&place(last))),
        records,
        names_hidden,
        away,
    })
}

fn place(entry: &S3AccessEntry) -> Before {
    Before {
        time_ms: entry.time_ms,
        request_id: entry.request_id.clone(),
    }
}

fn end_of_page(last: &Before) -> String {
    format!("{}:{}", last.time_ms, last.request_id)
}

fn start_of_page(text: &str) -> Result<Before, ProtocolError> {
    text.split_once(':')
        .and_then(|(time_ms, request_id)| {
            Some(Before {
                time_ms: time_ms.parse().ok()?,
                request_id: request_id.to_string(),
            })
        })
        .ok_or_else(|| ProtocolError::bad_request("that is no place in the access log"))
}

/// The stores of the caller's organization.
fn instances_of(ctx: &HandlerContext) -> Result<Vec<String>, ProtocolError> {
    let org = org_of(ctx)?;
    let mut mine = Vec::new();
    for (instance_id, ..) in
        repository::list_package_instances(&ctx.state.db, PACKAGE_ID).map_err(db_err)?
    {
        let owner = repo::s3_instance_org(&ctx.state.db, &instance_id).map_err(db_err)?;
        if owner.as_deref() == Some(org) {
            mine.push(instance_id);
        }
    }
    Ok(mine)
}

/// The owners and access keys `text` may mean; `None` = anybody.
fn made_by(
    ctx: &HandlerContext,
    instance_id: &str,
    text: Option<&str>,
) -> Result<Option<Vec<String>>, ProtocolError> {
    let Some(asked) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let text = asked.to_lowercase();
    let holds = |name: &str| name.to_lowercase().contains(&text);
    let people = repository::list_user_accounts(&ctx.state.db).map_err(db_err)?;
    let keys = repo::s3_key_list(&ctx.state.db, instance_id).map_err(db_err)?;
    let people = people
        .iter()
        .filter(|u| holds(&u.username) || holds(&u.display_name))
        .map(|u| format!("user:{}", u.id));
    let named = keys
        .iter()
        .filter(|k| holds(&k.name))
        .map(|k| k.access_key_id.clone());
    // A key that is gone has no name any more, and its requests are still in the log.
    let the_key = std::iter::once(asked.to_string());
    Ok(Some(people.chain(named).chain(the_key).collect()))
}

/// What this node wrote down.
fn here(
    ctx: &HandlerContext,
    instance_id: &str,
    query: &PageQuery,
    names_hidden: bool,
) -> Result<Vec<S3AccessEntry>, ProtocolError> {
    let running = app::running(instance_id);
    let path = match &running {
        Some(run) => run.log.path().to_path_buf(),
        // A store that was turned off keeps its log.
        None => app::instance_data_dir(instance_id)
            .map_err(db_err)?
            .join("access_log.db"),
    };
    if !path.exists() {
        return Ok(Vec::new());
    }
    let rows = run_sync_handler(|| {
        if let Some(run) = &running {
            run.log.flush();
        }
        page_of_file(&path, query)
    })
    .map_err(db_err)?;
    let marks = names_hidden
        .then(|| ObjectMarks::open(&ctx.state.db, &ctx.state.settings_cipher))
        .transpose()
        .map_err(db_err)?;
    let node = S3NodeRef {
        name: app_route::node_display_name(ctx, &app::local_node_id()),
        node_id: app::local_node_id(),
    };
    let mut names: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        if let Some(by) = row.principal.as_ref().filter(|by| !names.contains_key(*by)) {
            names.insert(by.clone(), subject_name(ctx, instance_id, by)?);
        }
        let who = row.principal.as_ref().and_then(|by| names[by].clone());
        entries.push(entry(row, who, marks.as_ref(), &node));
    }
    Ok(entries)
}

fn entry(
    row: StoredRecord,
    who: Option<String>,
    marks: Option<&ObjectMarks>,
    node: &S3NodeRef,
) -> S3AccessEntry {
    let object = match (row.object_key, marks) {
        (Some(key), Some(marks)) => Some(marks.of(row.bucket.as_deref().unwrap_or(""), &key)),
        (key, _) => key,
    };
    S3AccessEntry {
        time_ms: row.time_ms,
        request_id: row.request_id,
        who,
        access_key: row.access_key,
        session_name: row.session_name,
        from: row.remote_ip,
        operation: row.operation,
        bucket: row.bucket,
        object,
        status: row.status,
        error_code: row.error_code,
        bytes_in: row.bytes_in,
        bytes_out: row.bytes_out,
        node: node.clone(),
        trace: row.trace,
    }
}

/// What the other nodes that keep files of these stores wrote down, and those
/// that did not say.
fn ask_others(
    ctx: &HandlerContext,
    instances: &[String],
    question: S3Payload,
) -> Result<(Vec<S3AccessEntry>, Vec<S3NodeRef>), ProtocolError> {
    let local = app::local_node_id();
    let mut nodes = std::collections::BTreeSet::new();
    for instance_id in instances {
        let hosts = repo::s3_hosts(&ctx.state.db, instance_id).map_err(db_err)?;
        nodes.extend(hosts.into_iter().map(|(node, _)| node));
    }
    nodes.remove(&local);
    if nodes.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let body = tentaflow_protocol::cbor::encode(&MessageBody::S3Body(question))
        .map_err(|e| ProtocolError::internal(format!("message body encode failed: {e}")))?;
    let asked = nodes.iter().map(|node| {
        let ask = app_route::forward_to_node(ctx, node, body.clone());
        tokio::time::timeout(ASK_LIMIT, ask)
    });
    // The limit needs the runtime from the start.
    let answers = block_on(async { futures::future::join_all(asked).await })?;
    let (mut told, mut silent) = (Vec::new(), Vec::new());
    for (node_id, answer) in nodes.into_iter().zip(answers) {
        match answer {
            Ok(Ok(MessageBody::S3Body(S3Payload::AccessLogResponse { records, .. }))) => {
                told.extend(records)
            }
            other => {
                if let Ok(Err(e)) = other {
                    tracing::info!(peer = %node_id, "s3 access log: no answer: {}", e.message);
                }
                silent.push(S3NodeRef {
                    name: app_route::node_display_name(ctx, &node_id),
                    node_id,
                });
            }
        }
    }
    Ok((told, silent))
}
