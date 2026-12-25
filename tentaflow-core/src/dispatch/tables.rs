// =============================================================================
// File: dispatch/tables.rs - messages of the "Tabele i zapytania" app
//       (`TablesPayload`).
//
//       `tables.use` lets a person see whether it works; everything about the
//       programs and the copies of the list of tables is for `tables.admin`.
//       The app works on one node: a request about it goes there, and another
//       node answers `elsewhere`. Collections, rights to them and tables are
//       in `tables/collections.rs`, queries in `tables/queries.rs`.
// =============================================================================

mod collections;
mod files;
mod jobs;
mod queries;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::tables::{
    TablesAdmin, TablesCopy, TablesNeeds, TablesNewer, TablesPayload, TablesProgram, TablesStatus,
    TablesStore,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};
use tentaflow_tables::copies::{Copy, Newer, Why};
use tentaflow_tables::service::{Service, Status, Step};
use tentaflow_tables::stack::{Images, Memory, IMAGES_BYTES};
use tentaflow_tables::trouble::Trouble;

use super::HandlerContext;
use crate::db::repository;
use crate::db::repository::tables as repo;
use crate::s3::setup::reason_of;
use crate::tables::{self as app, PACKAGE_ID};

/// The instance of the app, when the person has `permission` in it and the
/// tables belong to their organization or to nobody yet.
fn require(ctx: &HandlerContext, permission: &str) -> Result<String, ProtocolError> {
    let instance = super::app_gate::require_app_permission(ctx, PACKAGE_ID, permission).map_err(
        |e| match e.code {
            ProtocolErrorCode::PolicyDenied => e.because("role", [("permission", permission)]),
            _ => e,
        },
    )?;
    let settings = repo::tables_settings(&ctx.state.db).map_err(refused)?;
    let mine = |s: &repo::TablesSettings| {
        ctx.org_context
            .as_ref()
            .is_some_and(|o| o.org_id == s.org_id)
    };
    if settings.as_ref().is_some_and(|s| !mine(s)) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "the tables belong to another organization",
        )
        .because("other_organization", NOTHING));
    }
    Ok(instance)
}

/// The reason a person reads. The words of the programs are in `detail`, for
/// the administrators.
fn reason(t: &Trouble) -> ErrorReason {
    ErrorReason {
        code: format!("tables_{}", t.code),
        ..Default::default()
    }
}

fn refused(e: anyhow::Error) -> ProtocolError {
    match reason_of(&e) {
        Some(r) => {
            ProtocolError::new(ProtocolErrorCode::Conflict, e.to_string()).because(r.code, r.params)
        }
        None => {
            tracing::warn!("tables: {e:#}");
            ProtocolError::internal("the app could not be changed").because("internal", NOTHING)
        }
    }
}

const NOTHING: [(&str, &str); 0] = [];

fn trouble(t: Trouble) -> ProtocolError {
    tracing::warn!("tables: {t}");
    let r = reason(&t);
    ProtocolError::new(ProtocolErrorCode::Conflict, t.code).because(r.code, r.params)
}

fn working() -> Result<std::sync::Arc<Service>, ProtocolError> {
    app::running().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::Conflict, "the app is off on this node")
            .because("tables_off", NOTHING)
    })
}

fn state(service: &Service, s: &Status) -> &'static str {
    if service.ending() {
        return if service.over() { "off" } else { "stopping" };
    }
    match s {
        _ if s.step == Some(Step::Restore) => "restoring",
        _ if s.works => "works",
        _ if s.trouble.is_some() => "interrupted",
        _ => "starting",
    }
}

fn step(s: Step) -> &'static str {
    match s {
        Step::Images => "images",
        Step::Database => "database",
        Step::Catalog => "catalog",
        Step::Queries => "queries",
        Step::Restore => "restore",
    }
}

fn copy(c: Copy) -> TablesCopy {
    TablesCopy {
        copy_id: c.id,
        made_ms: c.made_ms,
        bytes: c.bytes,
    }
}

fn newer(n: Newer) -> TablesNewer {
    let why = match n.why {
        Why::Changed => "changed",
        Why::Broken => "broken",
        Why::Missing => "missing",
    };
    TablesNewer {
        schema: n.schema,
        table: n.name,
        why: why.into(),
        written_ms: n.written_ms,
        shown_ms: n.shown_ms,
    }
}

/// Memory and disk, before the app is turned on.
fn needs() -> TablesNeeds {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    // Where Docker keeps its images unless somebody moved them.
    let disk = crate::s3::setup::space_of(std::path::Path::new("/var/lib/docker"));
    TablesNeeds {
        memory_bytes: Memory::default().total(),
        memory_free_bytes: system.available_memory(),
        disk_bytes: IMAGES_BYTES,
        disk_free_bytes: disk.map(|s| s.free),
    }
}

fn stores(place: &app::Place<'_>) -> anyhow::Result<Vec<TablesStore>> {
    let names = crate::db::repository::list_package_instances(place.db, crate::s3::PACKAGE_ID)?;
    let ours = place.stores()?;
    Ok(names
        .into_iter()
        .filter(|(id, _, _)| ours.contains(id))
        .map(|(instance_id, _, name)| TablesStore { instance_id, name })
        .collect())
}

fn status(ctx: &HandlerContext) -> Result<TablesStatus, ProtocolError> {
    let instance = require(ctx, "tables.use")?;
    let place = place(ctx, &instance)?;
    let settings = repo::tables_settings(place.db).map_err(refused)?;
    let node_id = settings.as_ref().map(|s| s.node_id.clone());
    if node_id
        .as_ref()
        .is_some_and(|n| *n != crate::s3::local_node_id())
    {
        return Ok(TablesStatus {
            state: "elsewhere".into(),
            node_id,
            ..Default::default()
        });
    }
    let (state, shown) = match app::last() {
        Some(service) => {
            let now = service.status();
            (state(&service, &now), now)
        }
        // On, but it could not even be started; the log says why.
        None if settings.is_some_and(|s| s.on) => {
            let trouble = Some(Trouble::new("start_failed", ""));
            (
                "interrupted",
                Status {
                    trouble,
                    ..Default::default()
                },
            )
        }
        None => ("off", Status::default()),
    };
    let mut status = TablesStatus {
        state: state.into(),
        step: shown.step.map(|s| step(s).into()),
        reason: shown.trouble.as_ref().map(reason),
        node_id,
        admin: None,
    };
    if require(ctx, "tables.admin").is_ok() {
        let programs = Images::current().programs().into_iter();
        status.admin = Some(TablesAdmin {
            needs: needs(),
            stores: stores(&place).map_err(refused)?,
            programs: programs
                .map(|(name, version)| TablesProgram {
                    name: name.into(),
                    version,
                })
                .collect(),
            detail: shown
                .trouble
                .or(shown.kept_earlier.clone())
                .map(|t| t.detail),
            last_copy: shown.last_copy.map(copy),
            copy_reason: shown.copy_trouble.as_ref().map(reason),
            restore_reason: shown.restore_trouble.as_ref().map(reason),
            list_lost: shown.list_lost,
            kept_earlier: shown.kept_earlier.is_some(),
            newer: shown.newer.into_iter().map(newer).collect(),
        });
    }
    Ok(status)
}

fn place<'a>(ctx: &'a HandlerContext, instance: &'a str) -> Result<app::Place<'a>, ProtocolError> {
    let who = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    Ok(app::Place {
        db: &ctx.state.db,
        instance_id: instance,
        org_id: &who.org_id,
        actor: &who.user_id,
    })
}

#[handler(variant = "TablesBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn tables_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    use TablesPayload as P;
    let MessageBody::TablesBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected TablesBody"));
    };
    let answer = match payload {
        P::StatusRequest {} => P::StatusResponse {
            status: status(ctx)?,
        },
        P::EnableRequest { store_instance_id } => {
            let instance = require(ctx, "tables.admin")?;
            let may_use = |store: &str| {
                let store_package = crate::s3::PACKAGE_ID;
                super::app_gate::require_instance_permission(ctx, store_package, store, "s3.admin")
                    .is_ok()
            };
            place(ctx, &instance)?
                .turn_on(store_instance_id.as_deref(), may_use)
                .await
                .map_err(refused)?;
            P::DoneResponse {}
        }
        P::DisableRequest {} => {
            let instance = require(ctx, "tables.admin")?;
            place(ctx, &instance)?.turn_off().await.map_err(refused)?;
            P::DoneResponse {}
        }
        P::CopyRequest {} => {
            audited(ctx, "tables.copy", None)?;
            working()?.copy_now().await.map_err(trouble)?;
            P::DoneResponse {}
        }
        P::CopyListRequest {} => {
            require(ctx, "tables.admin")?;
            let copies = working()?.copies().await.map_err(trouble)?;
            P::CopyListResponse {
                copies: copies.into_iter().map(copy).collect(),
            }
        }
        P::RestoreRequest { copy_id } => {
            audited(ctx, "tables.restore", Some(copy_id))?;
            let service = working()?;
            if !service.status().works {
                return Err(trouble(
                    service
                        .status()
                        .trouble
                        .unwrap_or_else(|| Trouble::new("starting", "")),
                ));
            }
            let copy = copy_id.clone();
            // The status says how it ended.
            tokio::spawn(async move { service.restore(copy).await });
            P::DoneResponse {}
        }
        P::TakeNewerRequest { schema, table } => {
            audited(ctx, "tables.take_newer", Some(&format!("{schema}.{table}")))?;
            let service = working()?;
            let taken = service.take_newer(schema.clone(), table.clone());
            taken.await.map_err(trouble)?;
            P::DoneResponse {}
        }
        P::LeaveNewerRequest {} => {
            audited(ctx, "tables.leave_newer", None)?;
            working()?.leave_newer().await.map_err(trouble)?;
            P::DoneResponse {}
        }
        P::CollectionListRequest {} => collections::list(ctx).await?,
        P::CollectionAddRequest { schema, about } => {
            collections::add(ctx, schema.as_deref(), about).await?
        }
        P::CollectionChangeRequest {
            collection_id,
            about,
        } => collections::change(ctx, collection_id, about)?,
        P::CollectionRemoveRequest { collection_id } => {
            collections::remove(ctx, collection_id).await?
        }
        P::AccessListRequest { collection_id } => collections::access(ctx, collection_id)?,
        P::AccessSetRequest {
            collection_id,
            subject_type,
            subject_id,
            level,
        } => collections::give(
            ctx,
            collection_id,
            (subject_type, subject_id),
            level.as_deref(),
        )?,
        P::TableListRequest { collection_id } => collections::tables(ctx, collection_id).await?,
        P::TableRequest {
            collection_id,
            table,
        } => collections::table(ctx, collection_id, table).await?,
        P::QueryRequest { ask, csv } => queries::start(ctx, ask, *csv).await?,
        P::QueryPartRequest { run_id } => queries::part(ctx, run_id).await?,
        P::QueryStopRequest { run_id } => queries::stop(ctx, run_id)?,
        P::SavedListRequest {} => queries::saved(ctx)?,
        P::SavedPutRequest { query } => queries::save(ctx, query)?,
        P::SavedRemoveRequest { query_id } => queries::forget(ctx, query_id)?,
        P::JournalRequest {
            filters,
            after,
            limit,
        } => queries::journal(ctx, filters, after.as_deref(), *limit)?,
        P::LimitsRequest {} => queries::limits(ctx)?,
        P::LimitsSetRequest { limits } => queries::set_limits(ctx, limits).await?,
        P::WhoFindRequest { text } => collections::who_find(ctx, text)?,
        P::AppendRequest {
            collection_id,
            table,
            file,
            format,
            header,
        } => jobs::append(ctx, collection_id, table, file, format, *header).await?,
        P::JobRequest { job_id } => jobs::job(ctx, job_id)?,
        P::FilesCheckRequest {} => files::check(ctx)?,
        P::FilesRequest { collection_id, all } => files::list(ctx, collection_id.as_deref(), *all)?,
        P::FileUsesRequest { file } => files::uses(ctx, file).await?,
        P::StatusResponse { .. }
        | P::CopyListResponse { .. }
        | P::DoneResponse {}
        | P::CollectionListResponse { .. }
        | P::CollectionAddResponse { .. }
        | P::AccessListResponse { .. }
        | P::TableListResponse { .. }
        | P::TableResponse { .. }
        | P::QueryResponse { .. }
        | P::QueryPartResponse { .. }
        | P::SavedListResponse { .. }
        | P::SavedPutResponse { .. }
        | P::JournalResponse { .. }
        | P::LimitsResponse { .. }
        | P::WhoFindResponse { .. }
        | P::AppendResponse { .. }
        | P::JobResponse { .. }
        | P::FilesResponse { .. }
        | P::FileUsesResponse { .. } => {
            return Err(ProtocolError::bad_request("an answer is no request"));
        }
    };
    Ok(MessageBody::TablesBody(answer))
}

/// Lets an administrator of the app do `action`, with an audit entry.
fn audited(ctx: &HandlerContext, action: &str, what: Option<&str>) -> Result<(), ProtocolError> {
    let instance = require(ctx, "tables.admin")?;
    let place = place(ctx, &instance)?;
    crate::db::repository::log_audit(
        place.db,
        Some(place.actor),
        Some(&instance),
        action,
        what,
        None,
        None,
        Some(&crate::s3::local_node_id()),
    )
    .map_err(refused)
}

macro_rules! tables_handler_entry {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::UserSession,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_tables_dispatch,
            }
        }
    };
}

tables_handler_entry!("TablesStatusRequest", "tentaflow_ws_handler_tables_status");
tables_handler_entry!("TablesEnableRequest", "tentaflow_ws_handler_tables_enable");
tables_handler_entry!(
    "TablesDisableRequest",
    "tentaflow_ws_handler_tables_disable"
);
tables_handler_entry!("TablesCopyRequest", "tentaflow_ws_handler_tables_copy");
tables_handler_entry!(
    "TablesCopyListRequest",
    "tentaflow_ws_handler_tables_copy_list"
);
tables_handler_entry!(
    "TablesRestoreRequest",
    "tentaflow_ws_handler_tables_restore"
);
tables_handler_entry!(
    "TablesTakeNewerRequest",
    "tentaflow_ws_handler_tables_take_newer"
);
tables_handler_entry!(
    "TablesLeaveNewerRequest",
    "tentaflow_ws_handler_tables_leave_newer"
);
tables_handler_entry!(
    "TablesCollectionListRequest",
    "tentaflow_ws_handler_tables_collection_list"
);
tables_handler_entry!(
    "TablesCollectionAddRequest",
    "tentaflow_ws_handler_tables_collection_add"
);
tables_handler_entry!(
    "TablesCollectionChangeRequest",
    "tentaflow_ws_handler_tables_collection_change"
);
tables_handler_entry!(
    "TablesCollectionRemoveRequest",
    "tentaflow_ws_handler_tables_collection_remove"
);
tables_handler_entry!(
    "TablesAccessListRequest",
    "tentaflow_ws_handler_tables_access_list"
);
tables_handler_entry!(
    "TablesAccessSetRequest",
    "tentaflow_ws_handler_tables_access_set"
);
tables_handler_entry!(
    "TablesTableListRequest",
    "tentaflow_ws_handler_tables_table_list"
);
tables_handler_entry!("TablesTableRequest", "tentaflow_ws_handler_tables_table");
tables_handler_entry!("TablesQueryRequest", "tentaflow_ws_handler_tables_query");
tables_handler_entry!(
    "TablesQueryPartRequest",
    "tentaflow_ws_handler_tables_query_part"
);
tables_handler_entry!(
    "TablesQueryStopRequest",
    "tentaflow_ws_handler_tables_query_stop"
);
tables_handler_entry!(
    "TablesSavedListRequest",
    "tentaflow_ws_handler_tables_saved_list"
);
tables_handler_entry!(
    "TablesSavedPutRequest",
    "tentaflow_ws_handler_tables_saved_put"
);
tables_handler_entry!(
    "TablesSavedRemoveRequest",
    "tentaflow_ws_handler_tables_saved_remove"
);
tables_handler_entry!(
    "TablesJournalRequest",
    "tentaflow_ws_handler_tables_journal"
);
tables_handler_entry!("TablesLimitsRequest", "tentaflow_ws_handler_tables_limits");
tables_handler_entry!(
    "TablesLimitsSetRequest",
    "tentaflow_ws_handler_tables_limits_set"
);
tables_handler_entry!(
    "TablesWhoFindRequest",
    "tentaflow_ws_handler_tables_who_find"
);
tables_handler_entry!("TablesAppendRequest", "tentaflow_ws_handler_tables_append");
tables_handler_entry!("TablesJobRequest", "tentaflow_ws_handler_tables_job");
tables_handler_entry!(
    "TablesFilesCheckRequest",
    "tentaflow_ws_handler_tables_files_check"
);
tables_handler_entry!("TablesFilesRequest", "tentaflow_ws_handler_tables_files");
tables_handler_entry!(
    "TablesFileUsesRequest",
    "tentaflow_ws_handler_tables_file_uses"
);
