// =============================================================================
// File: dispatch/tentaquant.rs - the TentaQuant request family (plan §11.1).
//
//       TentaQuant is the first MULTI-instance native app: one instance is one
//       laboratory. So every request but `LabListRequest` carries the
//       `instance_id` it means, and the very first thing each handler does is
//       `require_instance_permission` - the gate proves that id is an
//       ENABLED instance of THIS package and then evaluates that instance's
//       permission matrix. Resolving the instance by package would pick an
//       arbitrary lab, which is why nothing here calls the singleton gate.
//
//       Two independent layers of access, and both always apply:
//         * membership of the lab - the instance matrix (Addons) INTERSECTED
//           with the instance's Visibility. `quant.read`/`quant.run` are
//           `default = "allow"` (§10.2), so the matrix alone admits the whole
//           organization; Visibility is what scopes an instance to the group it
//           was created for, and this family enforces it on every request
//           rather than only hiding a tile;
//         * project ownership (ML Studio model, §18 decision 15) decides who
//           sees one project. A supervisor (`quant.instruct`) sees run metadata
//           and course progress, NEVER the content of someone else's private
//           project - there is no bypass in `db::access` and none may be added.
//
//       A caller who is not in a project gets the same `NotFound` as for a
//       project that does not exist: the wire must not reveal that a private
//       project exists.
// =============================================================================

use std::path::PathBuf;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::tentaquant::{
    FileInfo, KataRankingEntry, LabAdminSettings, LabInfo, LabNodeInfo, LabSettings, NotebookInfo,
    NotebookVersionInfo, ProjectInfo, ProjectShareInfo, RunArtifactInfo, RunInfo, RunMetrics,
    SimulateOptions, TentaQuantPayload as P, KATA_SOURCE_MAX_BYTES, PEOPLE_CANDIDATES_LIMIT_MAX,
    RUN_COMPARE_MAX, RUN_EXPORT_PARTS, RUN_STATE_QUERY_TOP_K_MAX,
};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::{HandlerContext, SessionAuthKind};
use crate::addon::native_apps::NODE_STATUS_KEY_PREFIX;
use crate::db::DbPool;
use crate::tentaquant::{
    cas, circuit, compare, db as store, examples, export, kata,
    people::{self, PERM_ADMIN, PERM_INSTRUCT, PERM_READ, PERM_RUN, PERM_RUN_GPU},
    runs::{self, MIME_EXPORT},
    state, targets, PACKAGE_ID,
};

fn tq(body: P) -> MessageBody {
    MessageBody::TentaQuantBody(body)
}

fn internal(scope: &str, error: impl std::fmt::Display) -> ProtocolError {
    tracing::warn!(scope, error = %error, "tentaquant error");
    ProtocolError::internal(format!("tentaquant {scope} failed"))
}

/// The one refusal a caller outside a project may ever see. Identical for
/// "no such project" and "not yours", so the wire leaks no existence.
fn not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "project not found")
}

/// The lab a request named, after the matrix admitted the caller.
struct Lab {
    instance_id: String,
    org_id: String,
    user_id: String,
    db: DbPool,
    data_dir: PathBuf,
}

/// Gate + database + directory of one lab, for one permission. Three conditions
/// and all must hold: the platform's instance gate (an enabled instance of THIS
/// package whose matrix grants `quant.read`), this app's membership rule (that
/// matrix intersected with the instance's Visibility) and `permission` itself.
///
/// They are asked in that order, and they answer differently on purpose.
/// Whether the caller is IN this laboratory at all is an existence question: a
/// missing instance, a disabled one, one of another package, a matrix that
/// withholds `quant.read` and a Visibility that does not reach the caller all
/// come out as `app_gate::unavailable`, which is ONE indistinguishable answer
/// for a non-admin - a caller who can tell those apart has learned that a lab
/// it may not see exists. An admin keeps the gate's own diagnostic reason,
/// because `unavailable` already decides that per session and the two classes
/// only an admin can reach (`quant.read` withheld, Visibility miss) are
/// unreachable for one: the checker and `LabVisibility::admits` both bypass for
/// admins. What a MEMBER may then do is not a secret - `permission` is refused
/// with an honest `PolicyDenied` naming it, the way every other permission
/// decision in the dashboard reads. Only a genuine server fault travels as
/// itself: an internal error does not depend on which instance was named, so it
/// reveals nothing.
fn lab(ctx: &HandlerContext, instance_id: &str, permission: &str) -> Result<Lab, ProtocolError> {
    let org = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    if let Err(error) =
        super::app_gate::require_instance_permission(ctx, PACKAGE_ID, instance_id, PERM_READ)
    {
        return Err(match error.code {
            // Already the uniform refusal, and it carries the admin-only reason
            // the gate chose - forwarding it keeps that diagnostic alive.
            ProtocolErrorCode::AppUnavailable
            | ProtocolErrorCode::Internal
            | ProtocolErrorCode::AuthRequired => error,
            // A withheld `quant.read` would answer `PolicyDenied`, which proves
            // the instance exists and belongs to this package.
            _ => super::app_gate::unavailable(ctx, PACKAGE_ID, "not available to this user"),
        });
    }
    // Membership is the intersection (§10.2): a caller the instance's
    // Visibility does not show it to is not in this laboratory, whatever the
    // matrix defaults say. The refusal is the gate's own uniform one, so the
    // existence of a lab stays as private as its content.
    if !people::is_member(&ctx.state.db, checker(ctx)?, instance_id, &org.user_id) {
        return Err(super::app_gate::unavailable(
            ctx,
            PACKAGE_ID,
            "not visible to this user",
        ));
    }
    // The instance is proven enabled and ours by the call above, so the wider
    // permission is one cache read rather than a second lookup.
    if permission != PERM_READ && !holds(ctx, instance_id, permission) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("{permission} permission required"),
        ));
    }
    let db = crate::tentaquant::open_db(&ctx.state.db, &org.org_id, instance_id)
        .map_err(|e| internal("database", e))?;
    let data_dir = crate::tentaquant::data_dir(&org.org_id, instance_id)
        .map_err(|e| internal("data directory", e))?;
    Ok(Lab {
        instance_id: instance_id.to_string(),
        org_id: org.org_id.clone(),
        user_id: org.user_id.clone(),
        db,
        data_dir,
    })
}

fn checker(
    ctx: &HandlerContext,
) -> Result<&crate::addon::permissions::PermissionChecker, ProtocolError> {
    ctx.state.permission_checker.as_deref().ok_or_else(|| {
        // Fail closed: without the checker nothing can be granted.
        tracing::error!("tentaquant: permission checker not wired");
        ProtocolError::internal("permission checker unavailable")
    })
}

/// Whether the caller holds one permission in this lab, without turning a
/// missing grant into an error - used where a permission WIDENS what a handler
/// does instead of gating it. Only the matrix question: [`lab`] establishes
/// membership and the instance itself before this is ever asked.
fn holds(ctx: &HandlerContext, instance_id: &str, permission: &str) -> bool {
    let (Some(org), Some(checker)) = (
        ctx.org_context.as_ref(),
        ctx.state.permission_checker.as_ref(),
    ) else {
        return false;
    };
    checker
        .check(instance_id, &org.user_id, permission, None)
        .is_granted()
}

// =============================================================================
// Lab
// =============================================================================

/// Nodes of the fleet with this instance's reconcile status, exactly the way
/// TentaNas reads its own: the status rows travel with the instance's config
/// partition, so the node answering the request knows them all without a round
/// trip.
fn lab_nodes(ctx: &HandlerContext, instance_id: &str) -> Vec<LabNodeInfo> {
    let statuses: std::collections::HashMap<String, String> =
        crate::db::repository::list_addon_config_prefixed(
            &ctx.state.db,
            instance_id,
            NODE_STATUS_KEY_PREFIX,
        )
        .unwrap_or_default()
        .into_iter()
        .map(|(node, value, _)| (node, value))
        .collect();
    let local_id = ctx.state.local_node_id.to_string();

    let mut ids: Vec<(String, bool)> = vec![(local_id.clone(), true)];
    if let Some(iroh) = ctx.state.quic_mesh.as_ref() {
        for peer in ctx.state.mesh_peer_store.list() {
            if peer.node_id == local_id || !iroh.is_trusted(&peer.node_id) {
                continue;
            }
            ids.push((peer.node_id.clone(), peer.quic_connected));
        }
    }

    ids.into_iter()
        .map(|(node_id, online)| {
            let instance_status = statuses
                .get(&node_id)
                .and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok())
                .and_then(|v| v.get("status").and_then(|s| s.as_str()).map(str::to_string))
                .unwrap_or_else(|| "unknown".to_string());
            LabNodeInfo {
                node_name: ctx
                    .state
                    .mesh_peer_store
                    .get_hostname(&node_id)
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| node_id.clone()),
                is_local: node_id == local_id,
                online,
                instance_status,
                node_id,
            }
        })
        .collect()
}

/// Labs the caller may enter. This is the ONE request without an instance id,
/// so it evaluates membership itself, per instance: a lab that does not grant
/// the caller `quant.read` OR whose Visibility does not admit them is not
/// listed at all, and every other request about it answers `AppUnavailable`.
///
/// A lab nobody has scoped yet has no visibility rule, which the platform reads
/// as "visible to the organization" - scoping an instance to the group it was
/// created for is the administrator's act at install (plan §10.2), and this
/// handler reports exactly that state rather than inventing a stricter one.
///
/// A DISABLED instance is listed for admins only. It refuses every other
/// request anyway, and an administrator needs to see why the tile is inert.
fn lab_list(ctx: &HandlerContext) -> Result<MessageBody, ProtocolError> {
    let org = ctx.org_context.as_ref().ok_or_else(|| {
        ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required")
    })?;
    let checker = checker(ctx)?;
    let is_admin = SessionAuthKind::Admin.session_satisfies(&ctx.session);
    let instances = crate::db::repository::list_package_instances(&ctx.state.db, PACKAGE_ID)
        .map_err(|e| internal("instance list", e))?;
    // One scan of the accounts for the whole list: per lab the work is then one
    // visibility read plus matrix checks the checker answers from its cache.
    let accounts = people::accounts(&ctx.state.db);

    let mut labs = Vec::new();
    for (instance_id, enabled, display_name) in instances {
        let my_permissions = people::granted_permissions(checker, &instance_id, &org.user_id);
        if !my_permissions.iter().any(|p| p == PERM_READ) {
            continue;
        }
        let visibility = people::LabVisibility::of(&ctx.state.db, &instance_id);
        if !visibility.admits(checker, &org.user_id) {
            continue;
        }
        if !enabled && !is_admin {
            continue;
        }
        // A lab whose database cannot be opened still belongs on the list with
        // zeroed counters: hiding it would make a broken instance look
        // uninstalled, and the node status column is what explains it.
        let (project_count, last_activity_at) =
            match crate::tentaquant::open_db(&ctx.state.db, &org.org_id, &instance_id) {
                Ok(db) => {
                    let projects = store::list_projects(&db, &org.user_id, false)
                        .map_err(|e| internal("project list", e))?;
                    let activity = store::last_activity(&db, &org.user_id)
                        .map_err(|e| internal("activity", e))?;
                    (projects.len() as u32, activity)
                }
                Err(e) => {
                    tracing::warn!(instance_id, error = %e, "tentaquant: lab database unavailable");
                    (0, None)
                }
            };
        labs.push(LabInfo {
            people_count: people::count(&accounts, &visibility, checker, &instance_id),
            my_permissions,
            instance_id,
            display_name,
            enabled,
            project_count,
            last_activity_at,
            nodes: Vec::new(),
        });
    }
    for lab in &mut labs {
        lab.nodes = lab_nodes(ctx, &lab.instance_id);
    }

    Ok(tq(P::LabListResponse {
        labs,
        local_node_id: ctx.state.local_node_id.to_string(),
        // Installing another instance is an administrator's act (the same gate
        // `AddonInstallRequest` applies), so the "+ new lab" tile asks here.
        can_create: is_admin,
    }))
}

fn lab_overview(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let (my_projects, shared_with_me, lab_projects) =
        store::project_counts(&g.db, &g.user_id).map_err(|e| internal("project counts", e))?;
    let (runs_7d_total, runs_7d_succeeded, runs_7d_failed, runs_7d_running) =
        store::run_counts_7d(&g.db, &g.user_id).map_err(|e| internal("run counts", e))?;
    Ok(tq(P::LabOverviewResponse {
        instance_id: g.instance_id.clone(),
        my_projects,
        shared_with_me,
        lab_projects,
        runs_7d_total,
        runs_7d_succeeded,
        runs_7d_failed,
        runs_7d_running,
        people_with_access: people::count(
            &people::accounts(&ctx.state.db),
            &people::LabVisibility::of(&ctx.state.db, &g.instance_id),
            checker(ctx)?,
            &g.instance_id,
        ),
        last_activity_at: store::last_activity(&g.db, &g.user_id)
            .map_err(|e| internal("activity", e))?,
    }))
}

fn lab_people(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_INSTRUCT)?;
    Ok(tq(P::LabPeopleResponse {
        people: people::list(
            &people::accounts(&ctx.state.db),
            &people::LabVisibility::of(&ctx.state.db, &g.instance_id),
            checker(ctx)?,
            &g.instance_id,
        ),
        instance_id: g.instance_id,
    }))
}

/// The share picker's directory: the organization's TentaFlow accounts, with
/// `in_lab` per row. Open to every member (`quant.read` - what [`lab`] already
/// proves), NOT to `quant.instruct` alone: sharing a project is the owner's
/// decision, and an owner who cannot look anybody up cannot make it. It is a
/// wider read than [`lab_people`] on purpose - the answer says who has a
/// TentaFlow account, which the person doing the sharing already knows from
/// every other screen of the dashboard, and `in_lab` is what turns "this share
/// will be dormant" into something the window can warn about BEFORE the click.
///
/// The instance's Visibility is resolved once for the whole answer; per row it
/// would re-read the same rules for every candidate.
fn people_candidates(
    ctx: &HandlerContext,
    instance_id: &str,
    query: &str,
    limit: u32,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let limit = if limit == 0 {
        PEOPLE_CANDIDATES_LIMIT_MAX
    } else {
        limit.min(PEOPLE_CANDIDATES_LIMIT_MAX)
    };
    Ok(tq(P::PeopleCandidatesResponse {
        people: people::candidates(
            &people::accounts(&ctx.state.db),
            &people::LabVisibility::of(&ctx.state.db, &g.instance_id),
            checker(ctx)?,
            &g.instance_id,
            query,
            limit as usize,
        ),
        instance_id: g.instance_id,
    }))
}

/// Every member reads the operational half - the `device="auto"` rule of §4.2
/// runs in the browser and needs the qubit ceilings and the default tier. The
/// admin half (isolation, retention, the trusted-native acknowledgement) is
/// `quant.admin` alone (§10.2), and is OMITTED rather than defaulted for
/// everyone else: a faked value here would be read as the lab's real posture.
fn settings_get(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    Ok(tq(P::SettingsResponse {
        settings: store::settings(&g.db).map_err(|e| internal("settings", e))?,
        admin: admin_half(ctx, &g)?,
        instance_id: g.instance_id,
    }))
}

/// The admin half of the settings, or `None` when the caller may not see it.
fn admin_half(ctx: &HandlerContext, g: &Lab) -> Result<Option<LabAdminSettings>, ProtocolError> {
    if !holds(ctx, &g.instance_id, PERM_ADMIN) {
        return Ok(None);
    }
    Ok(Some(
        store::admin_settings(&g.db).map_err(|e| internal("settings", e))?,
    ))
}

/// Settings are split by who may decide what (§10.2): a supervisor turns the
/// course ranking on and off, everything else - qubit ceilings, timeouts and
/// the whole admin half - is `quant.admin`. So the gate is `instruct`, and any
/// field that actually CHANGES beyond the ranking additionally demands `admin`;
/// sending an unchanged document through as a supervisor is fine.
fn settings_set(
    ctx: &HandlerContext,
    instance_id: &str,
    incoming: &LabSettings,
    incoming_admin: Option<&LabAdminSettings>,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_INSTRUCT)?;
    let current = store::settings(&g.db).map_err(|e| internal("settings", e))?;
    let is_admin = holds(ctx, &g.instance_id, PERM_ADMIN);

    let mut ranking_only = current.clone();
    ranking_only.ranking_enabled = incoming.ranking_enabled;
    if (&ranking_only != incoming || incoming_admin.is_some()) && !is_admin {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "quant.admin permission required to change laboratory limits",
        ));
    }
    validate_settings(incoming)?;
    store::set_settings(&g.db, incoming).map_err(|e| internal("settings write", e))?;
    if let Some(admin) = incoming_admin {
        validate_admin_settings(admin)?;
        store::set_admin_settings(&g.db, admin).map_err(|e| internal("settings write", e))?;
    }
    Ok(tq(P::SettingsResponse {
        settings: store::settings(&g.db).map_err(|e| internal("settings", e))?,
        admin: admin_half(ctx, &g)?,
        instance_id: g.instance_id,
    }))
}

/// Bounds the settings document. The ceilings are not cosmetic: a state vector
/// costs 2^n amplitudes, so an unchecked value is an out-of-memory kill of the
/// node rather than a slow run.
fn validate_settings(s: &LabSettings) -> Result<(), ProtocolError> {
    if !matches!(
        s.default_tier.as_str(),
        "browser" | "core" | "python" | "gpu"
    ) {
        return Err(ProtocolError::bad_request("unknown default tier"));
    }
    for qubits in [
        s.max_qubits_browser,
        s.max_qubits_core,
        s.max_qubits_python,
        s.max_qubits_gpu,
    ] {
        if !(1..=40).contains(&qubits) {
            return Err(ProtocolError::bad_request(
                "qubit ceiling must be between 1 and 40",
            ));
        }
    }
    // The Core ceiling is the only one this build actually allocates against,
    // and the simulator refuses a register above its own limit. Accepting a
    // higher number here would move the refusal from "before the run" (plan
    // §4.2) to the allocator, which is where an out-of-memory kill happens.
    if s.max_qubits_core > circuit::MAX_CORE_QUBITS {
        return Err(ProtocolError::bad_request(format!(
            "the Core tier simulates at most {} qubits",
            circuit::MAX_CORE_QUBITS
        )));
    }
    if s.kernel_idle_ttl_secs == 0 || s.cell_timeout_secs == 0 || s.gpu_cell_timeout_secs == 0 {
        return Err(ProtocolError::bad_request("timeouts must be positive"));
    }
    // Every concurrent run holds a state vector, so this is the number that
    // decides how much memory the laboratory may commit at once. Unbounded, it
    // is the concurrency guard switched off.
    if !(1..=MAX_CONCURRENT_CORE_RUNS).contains(&s.max_concurrent_core_runs) {
        return Err(ProtocolError::bad_request(format!(
            "concurrent Core runs must be between 1 and {MAX_CONCURRENT_CORE_RUNS}"
        )));
    }
    Ok(())
}

/// Upper bound on `max_concurrent_core_runs`. Each slot may hold a state
/// vector of `max_qubits_core`, so the product is what the node has to survive.
const MAX_CONCURRENT_CORE_RUNS: u32 = 32;

/// Bounds the admin half. Retention of zero days would delete every artifact
/// the moment the sweep runs, which is a data-loss switch, not a setting.
fn validate_admin_settings(s: &LabAdminSettings) -> Result<(), ProtocolError> {
    if !matches!(s.isolation_mode.as_str(), "container" | "trusted_native") {
        return Err(ProtocolError::bad_request("unknown isolation mode"));
    }
    if s.retention_days == 0 {
        return Err(ProtocolError::bad_request("retention must be positive"));
    }
    Ok(())
}

// =============================================================================
// Projects
// =============================================================================

/// The caller's role on a project, or the uniform NotFound.
fn role(g: &Lab, project_id: &str) -> Result<store::ProjectRole, ProtocolError> {
    store::access(&g.db, project_id, &g.user_id)
        .map_err(|e| internal("project access", e))?
        .ok_or_else(not_found)
}

/// Role for a mutation: a `viewer` may read and run in the browser, never
/// write (§10.3), and an archived project is read-only until it is restored.
fn writable_role(g: &Lab, project_id: &str) -> Result<store::ProjectRole, ProtocolError> {
    let role = role(g, project_id)?;
    if !role.may_write() {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "viewer role cannot modify this project",
        ));
    }
    let project = store::project(&g.db, project_id)
        .map_err(|e| internal("project", e))?
        .ok_or_else(not_found)?;
    if project.archived_at.is_some() {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "project is archived and read-only",
        ));
    }
    Ok(role)
}

/// Only the owner may change ownership, sharing or the project's existence.
fn owner_only(g: &Lab, project_id: &str) -> Result<(), ProtocolError> {
    if role(g, project_id)? != store::ProjectRole::Owner {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only the project owner may do this",
        ));
    }
    Ok(())
}

/// Publishing to the whole lab is a supervisor's act (§10.3), so the value is
/// validated against the caller's permissions, not only against the schema.
fn validate_visibility(
    ctx: &HandlerContext,
    instance_id: &str,
    visibility: &str,
) -> Result<(), ProtocolError> {
    match visibility {
        "private" => Ok(()),
        "lab" => {
            if holds(ctx, instance_id, PERM_INSTRUCT) {
                Ok(())
            } else {
                Err(ProtocolError::new(
                    ProtocolErrorCode::PolicyDenied,
                    "quant.instruct permission required to publish to the laboratory",
                ))
            }
        }
        _ => Err(ProtocolError::bad_request(
            "visibility must be private or lab",
        )),
    }
}

fn validate_name(name: &str) -> Result<String, ProtocolError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err(ProtocolError::bad_request("name must be 1-120 characters"));
    }
    Ok(trimmed.to_string())
}

/// One project row for the wire. Owner name and counters are passed in, not
/// looked up: a single project answers with one query each, a listing resolves
/// both in bulk, and neither shape is hidden inside this mapping.
///
/// `role` is `None` only where the caller has just lost their access - a
/// transfer of a private project - and the wire says `"none"` rather than
/// naming a role the very next request would refuse.
fn project_info(
    record: &store::ProjectRecord,
    role: Option<store::ProjectRole>,
    owner_name: String,
    stats: store::ProjectStats,
) -> ProjectInfo {
    ProjectInfo {
        project_id: record.id.clone(),
        name: record.name.clone(),
        description: record.description.clone(),
        owner_name,
        owner_user_id: record.owner_user_id.clone(),
        visibility: record.visibility.clone(),
        my_role: role.map_or("none", store::ProjectRole::as_str).to_string(),
        share_count: stats.shares,
        file_count: stats.files,
        notebook_count: stats.notebooks,
        run_count: stats.runs,
        linked_project_id: record.linked_project_id.clone(),
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
        archived_at: record.archived_at.clone(),
    }
}

/// [`project_info`] for ONE project, resolving the owner's name and counters
/// the single-row way.
fn one_project_info(
    ctx: &HandlerContext,
    g: &Lab,
    record: &store::ProjectRecord,
    role: Option<store::ProjectRole>,
) -> Result<ProjectInfo, ProtocolError> {
    let stats =
        store::project_stats(&g.db, &record.id).map_err(|e| internal("project stats", e))?;
    Ok(project_info(
        record,
        role,
        people::display_name(&ctx.state.db, &record.owner_user_id),
        stats,
    ))
}

/// Answers create/update/archive/transfer with the project as it now stands.
fn project_answer(
    ctx: &HandlerContext,
    g: &Lab,
    project_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let record = store::project(&g.db, project_id)
        .map_err(|e| internal("project", e))?
        .ok_or_else(not_found)?;
    let role = role(g, project_id)?;
    Ok(tq(P::ProjectResponse {
        instance_id: g.instance_id.clone(),
        project: one_project_info(ctx, g, &record, Some(role))?,
    }))
}

fn project_list(
    ctx: &HandlerContext,
    instance_id: &str,
    include_archived: bool,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let records = store::list_projects(&g.db, &g.user_id, include_archived)
        .map_err(|e| internal("project list", e))?;
    // Three bulk reads for the whole list - the caller's share rows, every
    // project's counters and one scan of the org roster - instead of four
    // queries per listed project across two databases.
    let shares = store::shared_roles(&g.db, &g.user_id).map_err(|e| internal("shares", e))?;
    let stats = store::project_stats_all(&g.db).map_err(|e| internal("project stats", e))?;
    let names = people::name_index(&people::accounts(&ctx.state.db));
    let mut projects = Vec::with_capacity(records.len());
    for record in records {
        // `list_projects` already filtered to the visible set, so a record
        // without a role here would be a disagreement between the two rules -
        // and the safe reading of that is to leave it out.
        let Some(role) = store::role_of(&record, &g.user_id, &shares) else {
            continue;
        };
        let owner_name = names
            .get(&record.owner_user_id)
            .cloned()
            .unwrap_or_else(|| record.owner_user_id.clone());
        projects.push(project_info(
            &record,
            Some(role),
            owner_name,
            stats.get(&record.id).copied().unwrap_or_default(),
        ));
    }
    Ok(tq(P::ProjectListResponse {
        instance_id: g.instance_id,
        projects,
    }))
}

/// Share rows resolved for display, each carrying whether the person is in the
/// lab at all - a share to somebody the lab does not admit is dormant, and the
/// UI has to say so rather than imply access that does not exist.
fn shares_of(
    ctx: &HandlerContext,
    g: &Lab,
    project_id: &str,
) -> Result<Vec<ProjectShareInfo>, ProtocolError> {
    let checker = checker(ctx)?;
    // One visibility read for the whole share list: every row asks the same
    // membership question about a different person in the SAME lab.
    let visibility = people::LabVisibility::of(&ctx.state.db, &g.instance_id);
    Ok(store::list_shares(&g.db, project_id)
        .map_err(|e| internal("shares", e))?
        .into_iter()
        .map(|s| ProjectShareInfo {
            display_name: people::display_name(&ctx.state.db, &s.user_id),
            has_lab_access: people::is_member_of(&visibility, checker, &g.instance_id, &s.user_id),
            user_id: s.user_id,
            role: s.role,
            granted_by: s.granted_by,
            granted_at: s.granted_at,
        })
        .collect())
}

fn project_get(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let role = role(&g, project_id)?;
    let record = store::project(&g.db, project_id)
        .map_err(|e| internal("project", e))?
        .ok_or_else(not_found)?;
    // Who a project is shared with is the owner's business; a reader gets the
    // project without the guest list.
    let shares = if role == store::ProjectRole::Owner {
        shares_of(ctx, &g, project_id)?
    } else {
        Vec::new()
    };
    Ok(tq(P::ProjectGetResponse {
        project: one_project_info(ctx, &g, &record, Some(role))?,
        instance_id: g.instance_id,
        shares,
    }))
}

fn project_create(
    ctx: &HandlerContext,
    instance_id: &str,
    name: &str,
    description: &str,
    visibility: &str,
    linked_project_id: Option<&str>,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    let name = validate_name(name)?;
    validate_visibility(ctx, &g.instance_id, visibility)?;
    let id = store::create_project(
        &g.db,
        &g.user_id,
        &name,
        description.trim(),
        visibility,
        linked_project_id,
    )
    .map_err(|e| internal("project create", e))?;
    project_answer(ctx, &g, &id)
}

fn project_update(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    name: &str,
    description: &str,
    visibility: &str,
    linked_project_id: Option<&str>,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    writable_role(&g, project_id)?;
    let name = validate_name(name)?;
    validate_visibility(ctx, &g.instance_id, visibility)?;
    let before = store::project(&g.db, project_id)
        .map_err(|e| internal("project", e))?
        .ok_or_else(not_found)?;
    store::update_project(
        &g.db,
        project_id,
        &name,
        description.trim(),
        visibility,
        linked_project_id,
    )
    .map_err(|e| internal("project update", e))?;
    let (from, to) = (Some(before.visibility.as_str()), Some(visibility));
    log_right(ctx, &g, project_id, ("lab", &g.instance_id), from, to)?;
    project_answer(ctx, &g, project_id)
}

fn project_archive(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    archived: bool,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    owner_only(&g, project_id)?;
    store::set_project_archived(&g.db, project_id, archived)
        .map_err(|e| internal("project archive", e))?;
    project_answer(ctx, &g, project_id)
}

fn project_transfer(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    new_owner_user_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    owner_only(&g, project_id)?;
    // Handing a project to somebody the lab does not admit would make it
    // unreachable for everyone, including the person who gave it away.
    if !people::is_member(
        &ctx.state.db,
        checker(ctx)?,
        &g.instance_id,
        new_owner_user_id,
    ) {
        return Err(ProtocolError::bad_request(
            "the new owner has no access to this laboratory",
        ));
    }
    store::transfer_project(&g.db, project_id, new_owner_user_id)
        .map_err(|e| internal("project transfer", e))?;
    let owner = Some("owner");
    log_right(ctx, &g, project_id, ("user", &g.user_id), owner, None)?;
    log_right(
        ctx,
        &g,
        project_id,
        ("user", new_owner_user_id),
        None,
        owner,
    )?;
    let record = store::project(&g.db, project_id)
        .map_err(|e| internal("project", e))?
        .ok_or_else(not_found)?;
    // Handing a PRIVATE project away leaves the former owner with no role at
    // all, and the answer has to say exactly that: the project is gone from
    // their list and the next `ProjectGetRequest` is the uniform NotFound.
    // Reporting `viewer` here would be an access the very next request refuses.
    // A lab-visible project, or one the new owner shares back, still resolves
    // to a real role, which is why this reads the access rather than assuming.
    let role =
        store::access(&g.db, project_id, &g.user_id).map_err(|e| internal("project access", e))?;
    Ok(tq(P::ProjectResponse {
        instance_id: g.instance_id.clone(),
        project: one_project_info(ctx, &g, &record, role)?,
    }))
}

fn project_delete(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    owner_only(&g, project_id)?;
    store::delete_project(&g.db, project_id).map_err(|e| internal("project delete", e))?;
    Ok(tq(P::ProjectDeleteResponse {
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
    }))
}

/// Writes in the audit log that a right to a project changed: a person's, or
/// that of everybody in the laboratory.
fn log_right(
    ctx: &HandlerContext,
    g: &Lab,
    project_id: &str,
    subject: (&str, &str),
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(), ProtocolError> {
    use crate::db::repository::access_changes::{log_right, By, Right};
    let by = By {
        user_id: Some(&g.user_id),
        node_id: Some(&ctx.state.local_node_id),
        module: Some(&g.instance_id),
    };
    let right = Right { subject, from, to };
    let about = format!("quant_project:{project_id}");
    log_right(&ctx.state.db, by, "tentaquant.share", &about, &right)
        .map_err(|e| internal("share entry", e))
}

/// The role a person was given in a project, `None` when it is not shared with
/// them.
fn shared_role(g: &Lab, project_id: &str, user_id: &str) -> Result<Option<String>, ProtocolError> {
    let shares =
        store::list_shares(&g.db, project_id).map_err(|e| internal("project shares", e))?;
    Ok(shares
        .into_iter()
        .find(|share| share.user_id == user_id)
        .map(|share| share.role))
}

fn share_set(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    user_id: &str,
    role_name: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    owner_only(&g, project_id)?;
    if store::ProjectRole::parse_share(role_name).is_none() {
        return Err(ProtocolError::bad_request("role must be editor or viewer"));
    }
    if user_id == g.user_id {
        return Err(ProtocolError::bad_request(
            "the owner already has full access",
        ));
    }
    // A share to somebody outside the lab is ACCEPTED and stored dormant: the
    // administrator may grant them `quant.read` later, and refusing here would
    // force the owner to redo the sharing after that.
    let was = shared_role(&g, project_id, user_id)?;
    store::set_share(&g.db, project_id, user_id, role_name, &g.user_id)
        .map_err(|e| internal("share set", e))?;
    let role = Some(role_name);
    log_right(ctx, &g, project_id, ("user", user_id), was.as_deref(), role)?;
    Ok(tq(P::ProjectSharesResponse {
        shares: shares_of(ctx, &g, project_id)?,
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
    }))
}

fn share_remove(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    user_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    owner_only(&g, project_id)?;
    let was = shared_role(&g, project_id, user_id)?;
    store::remove_share(&g.db, project_id, user_id).map_err(|e| internal("share remove", e))?;
    log_right(ctx, &g, project_id, ("user", user_id), was.as_deref(), None)?;
    Ok(tq(P::ProjectSharesResponse {
        shares: shares_of(ctx, &g, project_id)?,
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
    }))
}

// =============================================================================
// Files
// =============================================================================

fn file_info(record: store::FileRecord) -> FileInfo {
    FileInfo {
        file_id: record.id,
        project_id: record.project_id,
        path: record.path,
        kind: record.kind,
        sha256: record.sha256,
        size_bytes: record.size_bytes,
        updated_at: record.updated_at,
    }
}

fn file_list(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    role(&g, project_id)?;
    Ok(tq(P::FileListResponse {
        files: store::list_files(&g.db, project_id)
            .map_err(|e| internal("file list", e))?
            .into_iter()
            .map(file_info)
            .collect(),
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
    }))
}

#[allow(clippy::too_many_arguments)]
async fn file_upload_chunk(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    upload_id: &str,
    path: &str,
    kind: &str,
    seq: u32,
    total_chunks: u32,
    bytes: &[u8],
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    writable_role(&g, project_id)?;
    let path = cas::validate_path(path).map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    let kind = cas::validate_kind(kind)
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?
        .to_string();
    // Refuse before the transfer, not after: a notebook's backing row may not
    // be retargeted, and finding that out on the last chunk would waste the
    // whole upload.
    if store::path_backs_notebook(&g.db, project_id, &path).map_err(|e| internal("file path", e))? {
        return Err(notebook_backed_path());
    }

    let (org_id, instance, user_id, project, upload, dir, payload) = (
        g.org_id.clone(),
        g.instance_id.clone(),
        g.user_id.clone(),
        project_id.to_string(),
        upload_id.to_string(),
        g.data_dir.clone(),
        bytes.to_vec(),
    );
    let outcome = tokio::task::spawn_blocking(move || {
        cas::accept_chunk(
            &org_id,
            &instance,
            &user_id,
            &project,
            &dir,
            &upload,
            seq,
            total_chunks,
            &payload,
        )
    })
    .await
    .map_err(|_| ProtocolError::internal("upload task panicked"))?
    .map_err(|e| ProtocolError::bad_request(format!("upload rejected: {e}")))?;

    let (received_chunks, received_bytes, file) = match outcome {
        cas::ChunkOutcome::Buffered {
            received_chunks,
            received_bytes,
        } => (received_chunks, received_bytes, None),
        cas::ChunkOutcome::Finalized {
            sha256,
            received_chunks,
            size_bytes,
        } => {
            match store::upsert_file(&g.db, project_id, &path, &kind, &sha256, size_bytes)
                .map_err(|e| internal("file record", e))?
            {
                store::FileUpsert::Stored(record) => {
                    (received_chunks, size_bytes, Some(file_info(record)))
                }
                store::FileUpsert::NotebookBacking => return Err(notebook_backed_path()),
            }
        }
    };
    Ok(tq(P::FileUploadChunkResponse {
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
        upload_id: upload_id.to_string(),
        received_chunks,
        received_bytes,
        complete: file.is_some(),
        file,
    }))
}

/// The refusal both upload checks answer with - the pre-transfer one and the
/// one at the write - so an uploader cannot tell which of the two stopped it
/// and gets the same instruction either way.
fn notebook_backed_path() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::PolicyDenied,
        "that path backs a notebook: save the notebook instead of writing its file",
    )
}

fn file_delete(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    file_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    writable_role(&g, project_id)?;
    // The blob stays: it is content-addressed and another project of the same
    // lab may point at the identical bytes. Reclaiming it belongs to the
    // retention sweep, which can see every reference and does not exist in this
    // phase (see the note in `tentaquant/cas.rs`).
    match store::delete_file(&g.db, project_id, file_id).map_err(|e| internal("file delete", e))? {
        store::FileDeletion::Deleted => {}
        store::FileDeletion::Missing => {
            return Err(ProtocolError::new(
                ProtocolErrorCode::NotFound,
                "file not found",
            ))
        }
        store::FileDeletion::NotebookBacking => {
            return Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "file backs a notebook: delete the notebook, not its file",
            ))
        }
    }
    Ok(tq(P::FileDeleteResponse {
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
        file_id: file_id.to_string(),
    }))
}

// =============================================================================
// Notebooks
// =============================================================================

fn notebook_info(record: store::NotebookRecord) -> NotebookInfo {
    NotebookInfo {
        notebook_id: record.id,
        project_id: record.project_id,
        file_id: record.file_id,
        name: record.name,
        current_version: record.current_version,
        updated_by: record.updated_by,
        updated_at: record.updated_at,
    }
}

fn notebook_list(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    role(&g, project_id)?;
    Ok(tq(P::NotebookListResponse {
        notebooks: store::list_notebooks(&g.db, project_id)
            .map_err(|e| internal("notebook list", e))?
            .into_iter()
            .map(notebook_info)
            .collect(),
        instance_id: g.instance_id,
        project_id: project_id.to_string(),
    }))
}

fn notebook_create(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    name: &str,
    cells_json: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    writable_role(&g, project_id)?;
    let name = validate_name(name)?;
    let cells = if cells_json.trim().is_empty() {
        "[]"
    } else {
        cells_json
    };
    validate_cells(cells)?;
    // The notebook's file path is derived from its name so the file list and
    // the notebook list describe the same object; the CAS never sees the path.
    let path = cas::validate_path(&format!("notebooks/{}.ipynb", slug(&name)))
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    match store::create_notebook(&g.db, project_id, &name, &path, cells, &g.user_id)
        .map_err(|e| internal("notebook create", e))?
    {
        store::NotebookCreation::Created(record) => Ok(tq(P::NotebookResponse {
            instance_id: g.instance_id,
            notebook: notebook_info(record),
        })),
        store::NotebookCreation::PathTaken => Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("'{path}' already exists in this project - choose another name"),
        )),
    }
}

/// Cells travel as JSON and are stored verbatim; the server does not interpret
/// them, but it refuses anything that is not a JSON array, so a corrupt save
/// cannot make a notebook unopenable later.
fn validate_cells(cells_json: &str) -> Result<(), ProtocolError> {
    match serde_json::from_str::<serde_json::Value>(cells_json) {
        Ok(serde_json::Value::Array(_)) => Ok(()),
        Ok(_) => Err(ProtocolError::bad_request("cells must be a JSON array")),
        Err(e) => Err(ProtocolError::bad_request(format!(
            "invalid cells json: {e}"
        ))),
    }
}

/// Filesystem-safe stem for a notebook's path. Non-alphanumerics collapse into
/// single dashes, so different names ("Bell" and "bell!") can land on one stem;
/// `create_notebook` answers that collision with `PathTaken`, which this family
/// turns into a Conflict the author can act on, rather than overwriting.
fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "notebook".to_string()
    } else {
        trimmed
    }
}

fn notebook_get(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    notebook_id: &str,
    version: Option<u32>,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    role(&g, project_id)?;
    let record = store::notebook(&g.db, project_id, notebook_id)
        .map_err(|e| internal("notebook", e))?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "notebook not found"))?;
    let wanted = version.unwrap_or(record.current_version);
    let cells_json = store::notebook_cells(&g.db, notebook_id, wanted)
        .map_err(|e| internal("notebook version", e))?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "version not found"))?;
    Ok(tq(P::NotebookGetResponse {
        instance_id: g.instance_id,
        notebook: notebook_info(record),
        version: wanted,
        cells_json,
    }))
}

fn notebook_save(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    notebook_id: &str,
    cells_json: &str,
    expected_version: u32,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    writable_role(&g, project_id)?;
    validate_cells(cells_json)?;
    match store::save_notebook(
        &g.db,
        project_id,
        notebook_id,
        cells_json,
        expected_version,
        &g.user_id,
    )
    .map_err(|e| internal("notebook save", e))?
    {
        store::SaveOutcome::Saved(_) => {
            let record = store::notebook(&g.db, project_id, notebook_id)
                .map_err(|e| internal("notebook", e))?
                .ok_or_else(|| {
                    ProtocolError::new(ProtocolErrorCode::NotFound, "notebook not found")
                })?;
            Ok(tq(P::NotebookResponse {
                instance_id: g.instance_id,
                notebook: notebook_info(record),
            }))
        }
        store::SaveOutcome::Conflict => Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "the notebook changed since it was loaded - reload before saving",
        )),
        store::SaveOutcome::NotFound => Err(ProtocolError::new(
            ProtocolErrorCode::NotFound,
            "notebook not found",
        )),
    }
}

fn notebook_versions(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: &str,
    notebook_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    role(&g, project_id)?;
    if store::notebook(&g.db, project_id, notebook_id)
        .map_err(|e| internal("notebook", e))?
        .is_none()
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::NotFound,
            "notebook not found",
        ));
    }
    Ok(tq(P::NotebookVersionsResponse {
        versions: store::notebook_versions(&g.db, notebook_id)
            .map_err(|e| internal("notebook versions", e))?
            .into_iter()
            .map(|v| NotebookVersionInfo {
                version: v.version,
                sha256: v.sha256,
                author: v.author,
                created_at: v.created_at,
            })
            .collect(),
        instance_id: g.instance_id,
        notebook_id: notebook_id.to_string(),
    }))
}

// =============================================================================
// Circuits (tier T1)
// =============================================================================

/// The node this Core is, as a [`targets::NodeCandidate`]. A T1 run executes
/// where the request lands, so this is the node every placement decision and
/// every started run is stamped with.
fn local_candidate(ctx: &HandlerContext, instance_id: &str) -> targets::NodeCandidate {
    let local_id = ctx.state.local_node_id.to_string();
    lab_nodes(ctx, instance_id)
        .into_iter()
        .find(|node| node.is_local)
        .map(|node| targets::NodeCandidate {
            node_id: node.node_id,
            node_name: node.node_name,
            is_local: true,
            online: true,
            instance_status: node.instance_status,
        })
        .unwrap_or(targets::NodeCandidate {
            node_name: local_id.clone(),
            node_id: local_id,
            is_local: true,
            online: true,
            instance_status: "unknown".to_string(),
        })
}

/// A parse diagnostic as a wire refusal. The message already names the line
/// and the column, and the code says which half of the contract broke.
fn diagnostic_error(
    diagnostic: &tentaflow_protocol::tentaquant::CircuitDiagnostic,
) -> ProtocolError {
    ProtocolError::bad_request(diagnostic.message.clone())
}

/// Parse without running. Answers the IR the editor draws, or the diagnostic
/// with its position - a rejected program is the normal case here, not an
/// error response: the editor calls this while the user types.
fn circuit_validate(
    ctx: &HandlerContext,
    instance_id: &str,
    qasm3: &str,
    inputs_json: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let answer = match circuit::parse(qasm3, inputs_json) {
        Ok(parsed) => P::CircuitValidateResponse {
            instance_id: g.instance_id,
            valid: true,
            num_qubits: parsed.circuit.num_qubits() as u32,
            num_clbits: parsed.circuit.num_clbits() as u32,
            is_clifford: parsed.circuit.is_clifford(),
            ir_json: parsed.ir_json,
            errors: Vec::new(),
        },
        Err(diagnostic) => P::CircuitValidateResponse {
            instance_id: g.instance_id,
            valid: false,
            num_qubits: 0,
            num_clbits: 0,
            is_clifford: false,
            ir_json: String::new(),
            errors: vec![diagnostic],
        },
    };
    Ok(tq(answer))
}

/// Canonical OpenQASM 3, a Qiskit program or the JSON IR - all three out of
/// the circuit that would run, so an export is never a different program.
fn circuit_export(
    ctx: &HandlerContext,
    instance_id: &str,
    qasm3: &str,
    format: &str,
    inputs_json: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let parsed = circuit::parse(qasm3, inputs_json).map_err(|d| diagnostic_error(&d))?;
    let (content, filename) = circuit::export(&parsed.circuit, &parsed.ir_json, format)
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    Ok(tq(P::CircuitExportResponse {
        instance_id: g.instance_id,
        format: format.to_string(),
        content,
        filename,
    }))
}

/// Starts a T1 run of one circuit on THIS node and answers with the row.
///
/// Everything that can refuse the run does so before the row exists: the
/// permission, the project role, the parse and - the one plan §4.2 insists on
/// - the qubit ceiling, which is a validation error naming the tiers above,
/// never an out-of-memory kill halfway through.
fn circuit_simulate(
    ctx: &HandlerContext,
    instance_id: &str,
    qasm3: &str,
    options: &SimulateOptions,
    project_id: Option<&str>,
    notebook_id: Option<&str>,
    cell_id: Option<&str>,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    // A run writes into the project (its outputs and its row), so a viewer -
    // who may only run in the browser, without storing anything (§10.3) - is
    // refused here rather than at the artifact.
    if let Some(project_id) = project_id {
        writable_role(&g, project_id)?;
    }
    let settings = store::settings(&g.db).map_err(|e| internal("settings", e))?;
    let parsed = circuit::parse(qasm3, &options.inputs_json).map_err(|d| diagnostic_error(&d))?;
    let num_qubits = parsed.circuit.num_qubits() as u32;
    // The setting, never above what the simulator will allocate: a laboratory
    // configured past this build's ceiling still refuses BEFORE the row exists
    // (plan §4.2) instead of failing inside the allocator.
    let max_qubits = settings.max_qubits_core.min(circuit::MAX_CORE_QUBITS);
    if num_qubits > max_qubits {
        return Err(ProtocolError::bad_request(
            circuit::capacity_diagnostic(num_qubits, max_qubits).message,
        ));
    }
    if options.shots > MAX_SHOTS {
        return Err(ProtocolError::bad_request(format!(
            "a run takes at most {MAX_SHOTS} shots"
        )));
    }
    // The keyframe budgets are allocation sizes inside the simulator and they
    // come straight from the wire, so they are refused here - before the row
    // exists and before anything is allocated - exactly like the qubit ceiling
    // above (plan §4.2, §13.6).
    // An explicit one is refused; a budget that only the §13.6 size rule asked
    // for is dropped by the executor with a note, because a default must not
    // make a runnable circuit unrunnable.
    if options.record_evolution == Some(true) {
        if let Err(reason) =
            circuit::validate_keyframe_budget(num_qubits, parsed.circuit.ops().len(), options)
        {
            return Err(ProtocolError::bad_request(reason));
        }
    }

    let local = local_candidate(ctx, &g.instance_id);
    if let Some(reason) = targets::NodeCandidate::blocked_reason(&local) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("this node cannot run the laboratory: {reason}"),
        ));
    }
    let run_id = uuid::Uuid::new_v4().to_string();
    let cell_id = match cell_id {
        Some(id) => validated_cell_id(id)?,
        None => run_id.clone(),
    };
    let record = store::create_run(
        &g.db,
        &store::NewRun {
            id: run_id.clone(),
            project_id: project_id.map(str::to_string),
            notebook_id: notebook_id.map(str::to_string),
            cell_id: Some(cell_id.clone()),
            kind: if notebook_id.is_some() {
                "cell"
            } else {
                "circuit"
            }
            .to_string(),
            target: format!("core:{}", local.node_id),
            node_id: Some(local.node_id.clone()),
            user_id: g.user_id.clone(),
            // Stored with the row because the scientific package contains
            // `circuit.qasm` (plan §13.6) and a generated note may not invent
            // the program it describes.
            source_qasm: Some(qasm3.to_string()),
        },
    )
    .map_err(|e| internal("run insert", e))?;

    // The stream is opened and the run is ARMED before the task is spawned. A
    // spawned task does not run until the runtime polls it, and in that window
    // the row exists with nobody watching: a `RunGet` would read it as
    // orphaned by a restart and close it, and a cancel would find no token.
    // Doing both here makes that window empty; subscribing the instant this
    // answer arrives also cannot miss the first keyframe.
    runs::open_stream(&run_id);
    let cancel = runs::arm(&run_id);
    let job = runs::Job {
        instance_id: g.instance_id.clone(),
        run_id: run_id.clone(),
        cell_id,
        circuit: parsed.circuit,
        options: options.clone(),
        settings,
        data_dir: g.data_dir.clone(),
        pool: g.db.clone(),
    };
    let user_name = people::display_name(&ctx.state.db, &g.user_id);
    let closing_name = user_name.clone();
    tokio::spawn(runs::supervise(job, cancel, move |row| {
        let reason = if row.status == "cancelled" {
            runs::END_CANCELLED
        } else {
            runs::END_COMPLETED
        };
        runs::close_stream(
            &row.id,
            Some(run_info(row, &closing_name, Vec::new())),
            reason,
        );
    }));

    Ok(tq(P::RunResponse {
        instance_id: g.instance_id,
        run: run_info(&record, &user_name, Vec::new()),
    }))
}

// =============================================================================
// Runs
// =============================================================================

/// Upper bound on shots for one run. A histogram is drawn from the state, so
/// this bounds the answer's size and the sampling pass, not the simulation.
const MAX_SHOTS: u64 = 1_000_000;

/// Default and maximum page of a run listing.
const RUN_PAGE: u32 = 100;
const RUN_PAGE_MAX: u32 = 500;

fn run_info(
    record: &store::RunRecord,
    user_name: &str,
    artifacts: Vec<RunArtifactInfo>,
) -> RunInfo {
    RunInfo {
        run_id: record.id.clone(),
        project_id: record.project_id.clone(),
        notebook_id: record.notebook_id.clone(),
        cell_id: record.cell_id.clone(),
        kind: record.kind.clone(),
        target: record.target.clone(),
        node_id: record.node_id.clone(),
        status: record.status.clone(),
        started_at: record.started_at.clone(),
        ended_at: record.ended_at.clone(),
        error: record.error.clone(),
        metrics: record
            .metrics_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<RunMetrics>(json).ok()),
        user_id: record.user_id.clone(),
        user_name: user_name.to_string(),
        pinned_at: record.pinned_at.clone(),
        // Carried verbatim: the column IS the document the client parses, so a
        // decode-and-re-encode here would only add a way for the two to drift.
        tile_json: record.tile_json.clone(),
        keyframes_sha256: record.keyframes_sha256.clone(),
        artifacts,
    }
}

/// Whether the caller sees every run's metadata (`quant.instruct`, §10.3).
fn supervises_runs(ctx: &HandlerContext, instance_id: &str) -> bool {
    holds(ctx, instance_id, PERM_INSTRUCT)
}

/// One run the caller may see, with the orphan sweep applied. A run this node
/// left open across a restart is closed HERE rather than shown as eternally
/// running - the same lazy reconciliation ML Studio does, with the same exact
/// condition and no time heuristic.
fn visible_run(
    ctx: &HandlerContext,
    g: &Lab,
    run_id: &str,
) -> Result<store::RunRecord, ProtocolError> {
    let mut record = store::visible_run(
        &g.db,
        run_id,
        &g.user_id,
        supervises_runs(ctx, &g.instance_id),
    )
    .map_err(|e| internal("run", e))?
    .ok_or_else(run_not_found)?;
    runs::reconcile_orphan_local_run(&g.db, &mut record, &ctx.state.local_node_id.to_string());
    Ok(record)
}

/// The one refusal a caller who may not see a run gets - identical to the one
/// for a run that does not exist.
fn run_not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "run not found")
}

/// Whether the caller may read a run's RESULTS, not just its row.
///
/// `quant.instruct` widens the row listing to everybody's runs (§10.3) and
/// stops there: counts, state vectors and recorded evolutions are the content
/// of somebody's work, and a supervisor who may not open the project may not
/// open its outputs either. So this asks the same question WITHOUT the
/// supervisor bypass.
fn may_read_outputs(g: &Lab, run_id: &str) -> Result<bool, ProtocolError> {
    Ok(store::visible_run(&g.db, run_id, &g.user_id, false)
        .map_err(|e| internal("run", e))?
        .is_some())
}

fn run_list(
    ctx: &HandlerContext,
    instance_id: &str,
    project_id: Option<&str>,
    pinned_only: bool,
    limit: u32,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    // A project filter is answered only for a project the caller can open, so
    // a run listing can never confirm that a private project exists.
    if let Some(project_id) = project_id {
        role(&g, project_id)?;
    }
    let limit = if limit == 0 {
        RUN_PAGE
    } else {
        limit.min(RUN_PAGE_MAX)
    };
    let mut records = store::list_runs(
        &g.db,
        &g.user_id,
        supervises_runs(ctx, &g.instance_id),
        project_id,
        pinned_only,
        limit,
    )
    .map_err(|e| internal("run list", e))?;
    let local_node = ctx.state.local_node_id.to_string();
    for record in &mut records {
        runs::reconcile_orphan_local_run(&g.db, record, &local_node);
    }
    let names = people::name_index(&people::accounts(&ctx.state.db));
    Ok(tq(P::RunListResponse {
        runs: records
            .iter()
            .map(|record| {
                let name = names
                    .get(&record.user_id)
                    .cloned()
                    .unwrap_or_else(|| record.user_id.clone());
                run_info(record, &name, Vec::new())
            })
            .collect(),
        instance_id: g.instance_id,
    }))
}

fn run_get(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let record = visible_run(ctx, &g, run_id)?;
    let artifacts = if may_read_outputs(&g, &record.id)? {
        runs::artifacts_of(&g.db, &record.id).map_err(|e| internal("run outputs", e))?
    } else {
        Vec::new()
    };
    let name = people::display_name(&ctx.state.db, &record.user_id);
    Ok(tq(P::RunResponse {
        run: run_info(&record, &name, artifacts),
        instance_id: g.instance_id,
    }))
}

/// Asks a run to stop. Cancelling is a `quant.run` act on one's OWN run: a
/// supervisor reads everybody's runs but does not reach into them, and a run
/// this process does not hold is closed on the spot if it was orphaned.
fn run_cancel(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    let mut record = visible_run(ctx, &g, run_id)?;
    if record.user_id != g.user_id {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only the person who started a run may cancel it",
        ));
    }
    if !store::is_terminal_status(&record.status) && !runs::request_cancel(&record.id) {
        // Not terminal, not held by this process: either it belongs to another
        // node (which the client must ask instead) or the row is an orphan the
        // sweep above already closed.
        if record.node_id.as_deref() == Some(ctx.state.local_node_id.as_ref()) {
            store::finish_run(
                &g.db,
                &record.id,
                "cancelled",
                Some("cancelled by the user"),
                None,
            )
            .map_err(|e| internal("run cancel", e))?;
        } else {
            return Err(ProtocolError::new(
                ProtocolErrorCode::Conflict,
                "this run executes on another node; cancel it there",
            ));
        }
    }
    record = store::run_row(&g.db, &record.id)
        .map_err(|e| internal("run", e))?
        .ok_or_else(run_not_found)?;
    let name = people::display_name(&ctx.state.db, &record.user_id);
    Ok(tq(P::RunResponse {
        run: run_info(&record, &name, Vec::new()),
        instance_id: g.instance_id,
    }))
}

/// Pins a run into the project's results gallery (plan §13.6). Pinning is a
/// judgement about one's own work, so it follows the same rule as cancelling.
fn run_pin(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
    pinned: bool,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    let record = visible_run(ctx, &g, run_id)?;
    if record.user_id != g.user_id {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only the person who started a run may pin it",
        ));
    }
    store::set_run_pinned(&g.db, &record.id, pinned).map_err(|e| internal("run pin", e))?;
    let record = store::run_row(&g.db, &record.id)
        .map_err(|e| internal("run", e))?
        .ok_or_else(run_not_found)?;
    let name = people::display_name(&ctx.state.db, &record.user_id);
    Ok(tq(P::RunResponse {
        run: run_info(&record, &name, Vec::new()),
        instance_id: g.instance_id,
    }))
}

/// The recorded evolution of a run, read back from the content store.
fn run_keyframes(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let record = visible_run(ctx, &g, run_id)?;
    if !may_read_outputs(&g, &record.id)? {
        return Err(run_not_found());
    }
    let keyframes = match record.keyframes_sha256.as_deref() {
        Some(sha256) => {
            runs::stored_keyframes(&g.data_dir, sha256).map_err(|e| internal("keyframes", e))?
        }
        // A run without a recorded evolution is not an error: recording is
        // opt-in (plan §13.6) and the run view falls back to the final state.
        None => Vec::new(),
    };
    Ok(tq(P::RunKeyframesResponse {
        instance_id: g.instance_id,
        run_id: record.id,
        keyframes,
    }))
}

/// Mints a signed URL for one artifact of a run. The hash must belong to THAT
/// run: a caller who may read one run must not be able to name any blob in the
/// laboratory's store.
fn run_artifact(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
    sha256: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let record = visible_run(ctx, &g, run_id)?;
    if !may_read_outputs(&g, &record.id)? {
        return Err(run_not_found());
    }
    let artifacts =
        runs::artifacts_of(&g.db, &record.id).map_err(|e| internal("run outputs", e))?;
    // ONE lookup covers every blob a run owns. The recorded evolution is one
    // of these rows (`runs.keyframes_sha256` is a pointer to it, not a second
    // place a blob can live) and so is the scientific package, which is why
    // the export writes an output row instead of a column of its own.
    let (size_bytes, mime) = artifacts
        .into_iter()
        .find(|a| a.sha256.as_deref() == Some(sha256))
        .map(|artifact| (artifact.size_bytes, artifact.mime))
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "artifact not found"))?;

    let signed = crate::api::tentaquant_artifact::issue(&g.org_id, &g.instance_id, sha256)
        .map_err(|e| internal("artifact url", e))?;
    Ok(tq(P::RunArtifactResponse {
        instance_id: g.instance_id,
        run_id: record.id,
        sha256: sha256.to_string(),
        url: signed.url,
        expires_at_ms: signed.expires_at_ms,
        size_bytes,
        mime,
    }))
}

/// The cell id an export writes its archive under. It is deliberately not a
/// real cell: a notebook would render a `cell_outputs` row keyed by one of its
/// cells as a result of that cell, and the package is a result of the RUN.
/// Under a key no cell can have, the archive is still a first-class artifact -
/// `RunArtifact` mints a fresh URL for it after this one expires - without
/// appearing anywhere a cell's outputs are drawn.
///
/// `#` is outside the alphabet `validated_cell_id` accepts, so no caller can
/// claim this key: `cell_outputs` is an upsert on `(run_id, cell_id, seq)`, and
/// a run whose own output landed here would have its counts overwritten by its
/// own export.
const EXPORT_CELL_ID: &str = "#export";

/// The longest cell id a run may be filed under. Ids are minted by the
/// dashboard (`cells.js`), never typed, so this is a bound on a wire string
/// that becomes part of a primary key - not a shape anybody has to satisfy by
/// hand.
const MAX_CELL_ID_LEN: usize = 128;

/// A cell id off the wire, checked before it becomes a `cell_outputs` key. The
/// alphabet matches the one the content store already applies to upload ids,
/// and it excludes the `#` of [`EXPORT_CELL_ID`].
fn validated_cell_id(cell_id: &str) -> Result<String, ProtocolError> {
    if cell_id.is_empty()
        || cell_id.len() > MAX_CELL_ID_LEN
        || !cell_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(ProtocolError::bad_request(format!(
            "a cell id is 1 to {MAX_CELL_ID_LEN} letters, digits, '_' or '-'"
        )));
    }
    Ok(cell_id.to_string())
}

/// What a run is called in a comparison and in its method note. A run carries
/// no title of its own, so this is derived: the project it belongs to,
/// otherwise the kind of run it was.
fn run_label(g: &Lab, record: &store::RunRecord) -> String {
    record
        .project_id
        .as_deref()
        .and_then(|id| store::project(&g.db, id).ok().flatten())
        .map(|project| project.name)
        .unwrap_or_else(|| record.kind.clone())
}

fn run_metrics(record: &store::RunRecord) -> Option<RunMetrics> {
    record
        .metrics_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<RunMetrics>(json).ok())
}

/// One run of a comparison or an export, resolved through the CONTENT rule:
/// `may_read_outputs`, without the supervisor bypass, because counts and state
/// vectors are the content of somebody's work (§10.3).
fn readable_run(
    ctx: &HandlerContext,
    g: &Lab,
    run_id: &str,
) -> Result<store::RunRecord, ProtocolError> {
    let record = visible_run(ctx, g, run_id)?;
    if !may_read_outputs(g, &record.id)? {
        return Err(run_not_found());
    }
    Ok(record)
}

/// Compares up to `RUN_COMPARE_MAX` runs on one aligned axis (plan §13.6).
///
/// The visibility of EVERY named run is resolved before anything is read: one
/// run the caller may not see refuses the whole request, because an answer
/// missing exactly one entry would say that run exists.
async fn run_compare(
    ctx: &HandlerContext,
    instance_id: &str,
    run_ids: &[String],
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    if run_ids.is_empty() {
        return Err(ProtocolError::bad_request(
            "a comparison names at least one run",
        ));
    }
    if run_ids.len() > RUN_COMPARE_MAX {
        return Err(ProtocolError::bad_request(format!(
            "a comparison holds at most {RUN_COMPARE_MAX} runs"
        )));
    }
    let mut records = Vec::with_capacity(run_ids.len());
    for run_id in run_ids {
        records.push(readable_run(ctx, &g, run_id)?);
    }

    // Reading up to `RUN_COMPARE_MAX` histograms is file work whose size grows
    // with the number of distinct outcomes, so it goes to a blocking thread.
    let pool = g.db.clone();
    let data_dir = g.data_dir.clone();
    let ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();
    let distributions: Vec<compare::Distribution> = tokio::task::spawn_blocking(move || {
        ids.iter()
            .map(|run_id| {
                Ok(match runs::stored_counts(&pool, &data_dir, run_id)? {
                    Some(counts) => compare::Distribution {
                        counts: counts.counts,
                        shots: counts.shots,
                    },
                    // A run that measured nothing still belongs in the table:
                    // it has a target, a backend and a time, and its absent
                    // metrics say the rest.
                    None => compare::Distribution::default(),
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()
    })
    .await
    .map_err(|e| internal("compare task", e))?
    .map_err(|e| internal("run counts", e))?;
    let axis = compare::axis(&distributions);
    let diff = compare::diff_row(&distributions, &axis);
    // Borrowed, not cloned: a million shots can leave a million distinct
    // outcomes, and the reference is only ever read.
    let reference = &distributions[0];
    let runs = records
        .iter()
        .zip(distributions.iter())
        .enumerate()
        .map(|(index, (record, distribution))| {
            let metrics = run_metrics(record);
            compare::compare_one(
                record.id.clone(),
                run_label(&g, record),
                record.target.clone(),
                metrics
                    .as_ref()
                    .map(|m| m.backend.clone())
                    .unwrap_or_default(),
                record.started_at.clone(),
                metrics.as_ref().map(|m| m.duration_ms).unwrap_or(0),
                distribution,
                reference,
                index == 0,
                &axis,
            )
        })
        .collect();

    Ok(tq(P::RunCompareResponse {
        instance_id: g.instance_id,
        bitstrings: axis,
        runs,
        diff,
    }))
}

/// Builds the scientific package of one run and answers with the link to it
/// (plan §13.6). The zip is built on a blocking thread - it reads a state
/// vector of up to the storage ceiling and deflates it - and lands in the
/// laboratory's content store as an artifact of the run.
async fn run_export(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
    parts: &[String],
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let record = readable_run(ctx, &g, run_id)?;
    if !store::is_terminal_status(&record.status) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "this run has not finished yet",
        ));
    }
    for part in parts {
        if !RUN_EXPORT_PARTS.contains(&part.as_str()) {
            return Err(ProtocolError::bad_request(format!(
                "'{part}' is not a part of the results package"
            )));
        }
    }
    let metrics = run_metrics(&record);
    let project_name = record
        .project_id
        .as_deref()
        .and_then(|id| store::project(&g.db, id).ok().flatten())
        .map(|project| project.name);
    let user_name = people::display_name(&ctx.state.db, &record.user_id);
    let parts = parts.to_vec();
    let data_dir = g.data_dir.clone();
    let pool = g.db.clone();

    let (sha256, size_bytes, entries) = tokio::task::spawn_blocking(move || {
        export::package(
            &pool,
            &data_dir,
            &record,
            metrics,
            &user_name,
            project_name.as_deref(),
            &parts,
        )
    })
    .await
    .map_err(|e| internal("export task", e))?
    .map_err(|e| match e {
        // A refusal is the caller's answer - the state over the §18 decision 9
        // ceiling - while a fault is ours and must not read as a bad request.
        export::ExportError::Refused(why) => ProtocolError::bad_request(why),
        export::ExportError::Internal(error) => internal("export", error),
    })?;

    // One package per run, replaced when a different selection is asked for:
    // the row makes the archive an artifact `RunArtifact` can re-sign, and a
    // second row per selection would leave a laboratory keeping every archive
    // anybody ever built.
    store::append_cell_output(
        &g.db,
        &store::CellOutputRecord {
            run_id: run_id.to_string(),
            cell_id: EXPORT_CELL_ID.to_string(),
            seq: 0,
            mime_json: serde_json::json!({ MIME_EXPORT: {
                "sha256": sha256,
                "size_bytes": size_bytes,
            }})
            .to_string(),
            artifact_sha256: Some(sha256.clone()),
        },
    )
    .map_err(|e| internal("export row", e))?;

    let signed = crate::api::tentaquant_artifact::issue(&g.org_id, &g.instance_id, &sha256)
        .map_err(|e| internal("artifact url", e))?;
    Ok(tq(P::RunExportResponse {
        instance_id: g.instance_id,
        run_id: run_id.to_string(),
        sha256,
        url: signed.url,
        expires_at_ms: signed.expires_at_ms,
        size_bytes,
        entries,
    }))
}

/// Reduced quantities of a run's state, on demand (plan §13.6, §11.1
/// `StateQuery`): from the stored final state when the run has one, otherwise
/// from the last recorded keyframe.
async fn run_state_query(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
    pairs: &[[u32; 2]],
    top_k: u32,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let record = readable_run(ctx, &g, run_id)?;
    let top_k = top_k.min(RUN_STATE_QUERY_TOP_K_MAX);
    let pool = g.db.clone();
    let data_dir = g.data_dir.clone();
    let run = record.id.clone();
    let keyframes = record.keyframes_sha256.clone();
    let pairs = pairs.to_vec();

    let answer = tokio::task::spawn_blocking(move || {
        state::answer(&pool, &data_dir, &run, keyframes.as_deref(), &pairs, top_k)
    })
    .await
    .map_err(|e| internal("state query task", e))?
    .map_err(|e| match e {
        state::StateQueryError::Invalid(why) => ProtocolError::bad_request(why),
        state::StateQueryError::Missing => ProtocolError::new(
            ProtocolErrorCode::NotFound,
            "this run stored no final state and recorded no evolution, so it has no state to \
             query",
        ),
        state::StateQueryError::Internal(error) => internal("state query", error),
    })?;

    Ok(tq(P::RunStateQueryResponse {
        instance_id: g.instance_id,
        run_id: record.id,
        source: answer.source.to_string(),
        step: answer.step,
        num_qubits: answer.num_qubits,
        bloch: answer.bloch,
        purity: answer.purity,
        pairs: answer.pairs,
        probs_top: answer.probs_top,
    }))
}

/// Gate of the run stream, shared with the stream handler: it resolves the
/// same three conditions as every other request of this family, and hands back
/// what the stream needs.
pub(crate) struct RunStreamTarget {
    pub instance_id: String,
    pub run_id: String,
    pub pool: DbPool,
    pub user_name: String,
}

pub(crate) fn open_run_stream(
    ctx: &HandlerContext,
    instance_id: &str,
    run_id: &str,
) -> Result<RunStreamTarget, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let record = visible_run(ctx, &g, run_id)?;
    // The stream carries outputs and keyframes, so it follows the content rule
    // rather than the row rule: a supervisor watching somebody else's run
    // would otherwise read exactly what `RunKeyframes` refuses them.
    if !may_read_outputs(&g, &record.id)? {
        return Err(run_not_found());
    }
    Ok(RunStreamTarget {
        instance_id: g.instance_id,
        user_name: people::display_name(&ctx.state.db, &record.user_id),
        run_id: record.id,
        pool: g.db,
    })
}

/// The terminal state of a run whose stream this process no longer holds, so a
/// late subscriber is answered from the row instead of being told "not found".
pub(crate) fn finished_run_event(
    target: &RunStreamTarget,
) -> Option<tentaflow_protocol::tentaquant::RunEvent> {
    let record = store::run_row(&target.pool, &target.run_id)
        .ok()
        .flatten()?;
    if !store::is_terminal_status(&record.status) {
        return None;
    }
    let artifacts = runs::artifacts_of(&target.pool, &record.id).unwrap_or_default();
    Some(tentaflow_protocol::tentaquant::RunEvent {
        seq: 0,
        kind: tentaflow_protocol::tentaquant::RUN_EVENT_DONE.to_string(),
        output: None,
        keyframe: None,
        metrics: None,
        run: Some(run_info(&record, &target.user_name, artifacts)),
    })
}

// =============================================================================
// Targets
// =============================================================================

/// Every node of the fleet as a placement candidate for this laboratory.
fn node_candidates(ctx: &HandlerContext, instance_id: &str) -> Vec<targets::NodeCandidate> {
    lab_nodes(ctx, instance_id)
        .into_iter()
        .map(|node| targets::NodeCandidate {
            node_id: node.node_id,
            node_name: node.node_name,
            is_local: node.is_local,
            online: node.online,
            instance_status: node.instance_status,
        })
        .collect()
}

fn target_list(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let settings = store::settings(&g.db).map_err(|e| internal("settings", e))?;
    let nodes = node_candidates(ctx, &g.instance_id);
    Ok(tq(P::TargetListResponse {
        targets: targets::list(&settings, &nodes),
        unavailable: targets::missing_tiers(),
        local_node_id: ctx.state.local_node_id.to_string(),
        instance_id: g.instance_id,
    }))
}

fn target_resolve(
    ctx: &HandlerContext,
    instance_id: &str,
    num_qubits: u32,
    from_browser: bool,
    needs_kernel: bool,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let settings = store::settings(&g.db).map_err(|e| internal("settings", e))?;
    let local = local_candidate(ctx, &g.instance_id);
    let resolution = targets::resolve(
        &settings,
        &local,
        num_qubits,
        from_browser,
        needs_kernel,
        holds(ctx, &g.instance_id, PERM_RUN_GPU),
    );
    Ok(tq(P::TargetResolveResponse {
        instance_id: g.instance_id,
        target: resolution.target,
        tier: resolution.tier,
        node_id: resolution.node_id,
        reason: resolution.reason,
        unavailable: resolution.unavailable,
    }))
}

// =============================================================================
// Course (Kurs, plan §12.3)
// =============================================================================

fn kata_not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "kata not found")
}

/// The caller's own rows of the course.
fn kata_rows(g: &Lab) -> Result<std::collections::HashMap<String, kata::Progress>, ProtocolError> {
    store::kata_progress(&g.db, &g.user_id).map_err(|e| internal("kata progress", e))
}

/// A kata the caller may open: it exists AND its group is open for them. A
/// locked kata answers exactly like an unknown one, so the task text of a group
/// is not readable ahead of its turn.
fn open_kata(
    progress: &std::collections::HashMap<String, kata::Progress>,
    kata_id: &str,
) -> Result<&'static kata::Kata, ProtocolError> {
    let catalog = kata::catalog();
    let found = catalog.kata(kata_id).ok_or_else(kata_not_found)?;
    if !catalog.is_unlocked(found, progress) {
        return Err(kata_not_found());
    }
    Ok(found)
}

fn kata_list(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let overview = kata::catalog().overview(&kata_rows(&g)?);
    Ok(tq(P::KataListResponse {
        instance_id: g.instance_id,
        groups: overview.groups,
        katas: overview.katas,
        passed_count: overview.passed_count,
        total_count: overview.total_count,
        points: overview.points,
        max_points: overview.max_points,
    }))
}

fn kata_get(
    ctx: &HandlerContext,
    instance_id: &str,
    kata_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let progress = kata_rows(&g)?;
    let found = open_kata(&progress, kata_id)?;
    Ok(tq(P::KataGetResponse {
        instance_id: g.instance_id,
        kata: kata::catalog().info(found, true, &progress),
        task: found.task.clone(),
        starter_code: found.starter.clone(),
    }))
}

/// Grades one program and records the attempt. Grading is a few microseconds of
/// simulation on at most a handful of qubits, so it runs inline rather than on
/// a blocking thread; the size cap is what keeps that true.
fn kata_submit(
    ctx: &HandlerContext,
    instance_id: &str,
    kata_id: &str,
    qasm3: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    if qasm3.len() > KATA_SOURCE_MAX_BYTES {
        return Err(ProtocolError::bad_request(format!(
            "a kata answer is at most {KATA_SOURCE_MAX_BYTES} bytes"
        )));
    }
    let progress = kata_rows(&g)?;
    let found = open_kata(&progress, kata_id)?;
    let grade = kata::grade(found, qasm3);

    // A program the front end rejected is not an attempt at the answer, so it
    // neither counts nor writes: the editor shows the diagnostic and nothing
    // else about the kata changes.
    let mut after = progress;
    let mut points_awarded = 0;
    if grade.outcome != kata::OUTCOME_INVALID {
        let (row, awarded) =
            store::update_kata_progress(&g.db, &g.user_id, &found.id, |previous| {
                kata::record(previous, found, &grade)
            })
            .map_err(|e| internal("kata progress write", e))?;
        after.insert(found.id.clone(), row);
        points_awarded = awarded;
    }
    Ok(tq(P::KataSubmitResponse {
        instance_id: g.instance_id,
        kata: kata::catalog().info(found, true, &after),
        grade,
        points_awarded,
    }))
}

fn kata_ranking(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let enabled = store::settings(&g.db)
        .map_err(|e| internal("settings", e))?
        .ranking_enabled;
    if !enabled {
        return Ok(tq(P::KataRankingResponse {
            instance_id: g.instance_id,
            enabled: false,
            total: 0,
            entries: Vec::new(),
            me: None,
        }));
    }
    let standings = store::kata_standings(&g.db).map_err(|e| internal("kata standings", e))?;
    let (total, top, me) = kata::ranking(standings, &g.user_id);
    let entry = |(position, standing): (u32, kata::Standing)| KataRankingEntry {
        position,
        display_name: people::display_name(&ctx.state.db, &standing.user_id),
        is_me: standing.user_id == g.user_id,
        user_id: standing.user_id,
        katas_passed: standing.katas_passed,
        points: standing.points,
    };
    Ok(tq(P::KataRankingResponse {
        instance_id: g.instance_id.clone(),
        enabled: true,
        total,
        entries: top.into_iter().map(entry).collect(),
        me: me.map(entry),
    }))
}

// =============================================================================
// Examples (Przykłady, plan §12.1)
// =============================================================================

fn example_not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "example not found")
}

/// An example and the width a request asked for, refused with a `BadRequest`
/// the caller can show when the width does not belong to it.
fn example_at(
    example_id: &str,
    qubits: Option<u32>,
) -> Result<(&'static examples::Example, u32), ProtocolError> {
    let example = examples::catalog()
        .example(example_id)
        .ok_or_else(example_not_found)?;
    let width = example.width(qubits).map_err(ProtocolError::bad_request)?;
    Ok((example, width))
}

fn example_list(ctx: &HandlerContext, instance_id: &str) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let examples = examples::catalog()
        .examples
        .iter()
        .map(|example| example.info(example.qubits_default))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| internal("example list", e))?;
    Ok(tq(P::ExampleListResponse {
        instance_id: g.instance_id,
        examples,
    }))
}

fn example_get(
    ctx: &HandlerContext,
    instance_id: &str,
    example_id: &str,
    qubits: Option<u32>,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_READ)?;
    let (example, width) = example_at(example_id, qubits)?;
    Ok(tq(P::ExampleGetResponse {
        instance_id: g.instance_id,
        example: example
            .info(width)
            .map_err(|e| internal("example info", e))?,
        readme: example.readme.clone(),
        qasm3: example.qasm_at(width),
        expected: example.expected_at(width),
    }))
}

/// The text of a language map in the caller's language, then English.
fn pick_language<'a>(
    texts: &'a std::collections::BTreeMap<String, String>,
    language: &str,
) -> &'a str {
    texts
        .get(language)
        .or_else(|| texts.get("en"))
        .map_or("", String::as_str)
}

/// Copies an example into a new private project of the caller's: one notebook
/// whose first cell is the README and whose second is the circuit. It goes
/// through the same two store writes as creating a project and a notebook by
/// hand, so a fork is an ordinary project from the first moment - owned,
/// shareable and deletable like any other. A notebook that cannot be written
/// takes the project it was meant for with it, so a failed fork leaves nothing
/// half-made behind.
fn example_fork(
    ctx: &HandlerContext,
    instance_id: &str,
    example_id: &str,
    qubits: Option<u32>,
    language: &str,
) -> Result<MessageBody, ProtocolError> {
    let g = lab(ctx, instance_id, PERM_RUN)?;
    let (example, width) = example_at(example_id, qubits)?;
    let title = validate_name(pick_language(&example.titles, language))?;
    let description = pick_language(&example.descriptions, language);
    let readme = pick_language(&example.readme, language);

    let circuit_cell_id = uuid::Uuid::new_v4().to_string();
    let cells = serde_json::json!([
        { "id": uuid::Uuid::new_v4().to_string(), "kind": "markdown", "source": readme },
        { "id": circuit_cell_id, "kind": "circuit", "source": example.qasm_at(width) },
    ])
    .to_string();
    let path = cas::validate_path(&format!("notebooks/{}.ipynb", slug(&title)))
        .map_err(|e| internal("example notebook path", e))?;

    let project_id = store::create_project(&g.db, &g.user_id, &title, description, "private", None)
        .map_err(|e| internal("example project", e))?;
    let notebook =
        match store::create_notebook(&g.db, &project_id, &title, &path, &cells, &g.user_id) {
            Ok(store::NotebookCreation::Created(record)) => record,
            Ok(store::NotebookCreation::PathTaken) => {
                // A brand-new project has no files, so this is unreachable; still
                // roll the project back rather than leave an empty one.
                discard_project(&g, &project_id);
                return Err(internal("example notebook", "path already taken"));
            }
            Err(e) => {
                discard_project(&g, &project_id);
                return Err(internal("example notebook", e));
            }
        };
    let record = store::project(&g.db, &project_id)
        .map_err(|e| internal("project", e))?
        .ok_or_else(not_found)?;
    let role = role(&g, &project_id)?;
    Ok(tq(P::ExampleForkResponse {
        instance_id: g.instance_id.clone(),
        project: one_project_info(ctx, &g, &record, Some(role))?,
        notebook: notebook_info(notebook),
        circuit_cell_id,
    }))
}

fn discard_project(g: &Lab, project_id: &str) {
    if let Err(e) = store::delete_project(&g.db, project_id) {
        tracing::warn!(error = %e, project_id, "could not roll back a failed example fork");
    }
}

// =============================================================================
// Dispatcher
// =============================================================================

#[handler(variant = "TentaQuantBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn tentaquant_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::TentaQuantBody(p) => p,
        _ => return Err(ProtocolError::bad_request("expected TentaQuantBody")),
    };
    match payload {
        P::LabListRequest {} => lab_list(ctx),
        P::LabOverviewRequest { instance_id } => lab_overview(ctx, instance_id),
        P::LabPeopleRequest { instance_id } => lab_people(ctx, instance_id),
        P::PeopleCandidatesRequest {
            instance_id,
            query,
            limit,
        } => people_candidates(ctx, instance_id, query, *limit),
        P::SettingsGetRequest { instance_id } => settings_get(ctx, instance_id),
        P::SettingsSetRequest {
            instance_id,
            settings,
            admin,
        } => settings_set(ctx, instance_id, settings, admin.as_ref()),

        P::ProjectListRequest {
            instance_id,
            include_archived,
        } => project_list(ctx, instance_id, *include_archived),
        P::ProjectGetRequest {
            instance_id,
            project_id,
        } => project_get(ctx, instance_id, project_id),
        P::ProjectCreateRequest {
            instance_id,
            name,
            description,
            visibility,
            linked_project_id,
        } => project_create(
            ctx,
            instance_id,
            name,
            description,
            visibility,
            linked_project_id.as_deref(),
        ),
        P::ProjectUpdateRequest {
            instance_id,
            project_id,
            name,
            description,
            visibility,
            linked_project_id,
        } => project_update(
            ctx,
            instance_id,
            project_id,
            name,
            description,
            visibility,
            linked_project_id.as_deref(),
        ),
        P::ProjectArchiveRequest {
            instance_id,
            project_id,
            archived,
        } => project_archive(ctx, instance_id, project_id, *archived),
        P::ProjectTransferRequest {
            instance_id,
            project_id,
            new_owner_user_id,
        } => project_transfer(ctx, instance_id, project_id, new_owner_user_id),
        P::ProjectDeleteRequest {
            instance_id,
            project_id,
        } => project_delete(ctx, instance_id, project_id),
        P::ProjectShareSetRequest {
            instance_id,
            project_id,
            user_id,
            role,
        } => share_set(ctx, instance_id, project_id, user_id, role),
        P::ProjectShareRemoveRequest {
            instance_id,
            project_id,
            user_id,
        } => share_remove(ctx, instance_id, project_id, user_id),

        P::FileListRequest {
            instance_id,
            project_id,
        } => file_list(ctx, instance_id, project_id),
        P::FileUploadChunkRequest {
            instance_id,
            project_id,
            upload_id,
            path,
            kind,
            seq,
            total_chunks,
            bytes,
        } => {
            file_upload_chunk(
                ctx,
                instance_id,
                project_id,
                upload_id,
                path,
                kind,
                *seq,
                *total_chunks,
                bytes,
            )
            .await
        }
        P::FileDeleteRequest {
            instance_id,
            project_id,
            file_id,
        } => file_delete(ctx, instance_id, project_id, file_id),

        P::NotebookListRequest {
            instance_id,
            project_id,
        } => notebook_list(ctx, instance_id, project_id),
        P::NotebookCreateRequest {
            instance_id,
            project_id,
            name,
            cells_json,
        } => notebook_create(ctx, instance_id, project_id, name, cells_json),
        P::NotebookGetRequest {
            instance_id,
            project_id,
            notebook_id,
            version,
        } => notebook_get(ctx, instance_id, project_id, notebook_id, *version),
        P::NotebookSaveRequest {
            instance_id,
            project_id,
            notebook_id,
            cells_json,
            expected_version,
        } => notebook_save(
            ctx,
            instance_id,
            project_id,
            notebook_id,
            cells_json,
            *expected_version,
        ),
        P::NotebookVersionsRequest {
            instance_id,
            project_id,
            notebook_id,
        } => notebook_versions(ctx, instance_id, project_id, notebook_id),

        P::CircuitValidateRequest {
            instance_id,
            qasm3,
            inputs_json,
        } => circuit_validate(ctx, instance_id, qasm3, inputs_json),
        P::CircuitExportRequest {
            instance_id,
            qasm3,
            format,
            inputs_json,
        } => circuit_export(ctx, instance_id, qasm3, format, inputs_json),
        P::CircuitSimulateRequest {
            instance_id,
            qasm3,
            options,
            project_id,
            notebook_id,
            cell_id,
        } => circuit_simulate(
            ctx,
            instance_id,
            qasm3,
            options,
            project_id.as_deref(),
            notebook_id.as_deref(),
            cell_id.as_deref(),
        ),

        P::RunListRequest {
            instance_id,
            project_id,
            pinned_only,
            limit,
        } => run_list(
            ctx,
            instance_id,
            project_id.as_deref(),
            *pinned_only,
            *limit,
        ),
        P::RunGetRequest {
            instance_id,
            run_id,
        } => run_get(ctx, instance_id, run_id),
        P::RunCancelRequest {
            instance_id,
            run_id,
        } => run_cancel(ctx, instance_id, run_id),
        P::RunPinRequest {
            instance_id,
            run_id,
            pinned,
        } => run_pin(ctx, instance_id, run_id, *pinned),
        P::RunKeyframesRequest {
            instance_id,
            run_id,
        } => run_keyframes(ctx, instance_id, run_id),
        P::RunArtifactRequest {
            instance_id,
            run_id,
            sha256,
        } => run_artifact(ctx, instance_id, run_id, sha256),
        P::RunCompareRequest {
            instance_id,
            run_ids,
        } => run_compare(ctx, instance_id, run_ids).await,
        P::RunExportRequest {
            instance_id,
            run_id,
            parts,
        } => run_export(ctx, instance_id, run_id, parts).await,
        P::RunStateQueryRequest {
            instance_id,
            run_id,
            pairs,
            top_k,
        } => run_state_query(ctx, instance_id, run_id, pairs, *top_k).await,

        P::KataListRequest { instance_id } => kata_list(ctx, instance_id),
        P::KataGetRequest {
            instance_id,
            kata_id,
        } => kata_get(ctx, instance_id, kata_id),
        P::KataSubmitRequest {
            instance_id,
            kata_id,
            qasm3,
        } => kata_submit(ctx, instance_id, kata_id, qasm3),
        P::KataRankingRequest { instance_id } => kata_ranking(ctx, instance_id),

        P::ExampleListRequest { instance_id } => example_list(ctx, instance_id),
        P::ExampleGetRequest {
            instance_id,
            example_id,
            qubits,
        } => example_get(ctx, instance_id, example_id, *qubits),
        P::ExampleForkRequest {
            instance_id,
            example_id,
            qubits,
            language,
        } => example_fork(ctx, instance_id, example_id, *qubits, language),

        P::TargetListRequest { instance_id } => target_list(ctx, instance_id),
        P::TargetResolveRequest {
            instance_id,
            num_qubits,
            from_browser,
            needs_kernel,
        } => target_resolve(ctx, instance_id, *num_qubits, *from_browser, *needs_kernel),

        // Response variants share the enum with the requests; a client sending
        // one back is a protocol error, not a request this server can answer.
        other => Err(ProtocolError::bad_request(format!(
            "'{}' is not a TentaQuant request",
            variant_of(other)
        ))),
    }
}

fn variant_of(payload: &P) -> String {
    serde_json::to_value(payload)
        .ok()
        .and_then(|v| v.as_object().and_then(|m| m.keys().next().cloned()))
        .unwrap_or_else(|| "unknown".to_string())
}

// =============================================================================
// Variant registration
// =============================================================================

/// `#[handler]` registers the dispatcher under the family name, which no frame
/// ever carries - `variant_name_of` reports the concrete variant. Each request
/// variant therefore needs its own registry entry pointing at the same
/// dispatch wrapper, or `dispatch::find` answers NotImplemented.
macro_rules! register_tentaquant_variant {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::UserSession,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_tentaquant_dispatch,
            }
        }
    };
}

register_tentaquant_variant!(
    "TentaQuantLabListRequest",
    "tentaflow_ws_handler_tq_lab_list"
);
register_tentaquant_variant!(
    "TentaQuantLabOverviewRequest",
    "tentaflow_ws_handler_tq_lab_overview"
);
register_tentaquant_variant!(
    "TentaQuantLabPeopleRequest",
    "tentaflow_ws_handler_tq_lab_people"
);
register_tentaquant_variant!(
    "TentaQuantPeopleCandidatesRequest",
    "tentaflow_ws_handler_tq_people_candidates"
);
register_tentaquant_variant!(
    "TentaQuantSettingsGetRequest",
    "tentaflow_ws_handler_tq_settings_get"
);
register_tentaquant_variant!(
    "TentaQuantSettingsSetRequest",
    "tentaflow_ws_handler_tq_settings_set"
);
register_tentaquant_variant!(
    "TentaQuantProjectListRequest",
    "tentaflow_ws_handler_tq_project_list"
);
register_tentaquant_variant!(
    "TentaQuantProjectGetRequest",
    "tentaflow_ws_handler_tq_project_get"
);
register_tentaquant_variant!(
    "TentaQuantProjectCreateRequest",
    "tentaflow_ws_handler_tq_project_create"
);
register_tentaquant_variant!(
    "TentaQuantProjectUpdateRequest",
    "tentaflow_ws_handler_tq_project_update"
);
register_tentaquant_variant!(
    "TentaQuantProjectArchiveRequest",
    "tentaflow_ws_handler_tq_project_archive"
);
register_tentaquant_variant!(
    "TentaQuantProjectTransferRequest",
    "tentaflow_ws_handler_tq_project_transfer"
);
register_tentaquant_variant!(
    "TentaQuantProjectDeleteRequest",
    "tentaflow_ws_handler_tq_project_delete"
);
register_tentaquant_variant!(
    "TentaQuantProjectShareSetRequest",
    "tentaflow_ws_handler_tq_share_set"
);
register_tentaquant_variant!(
    "TentaQuantProjectShareRemoveRequest",
    "tentaflow_ws_handler_tq_share_remove"
);
register_tentaquant_variant!(
    "TentaQuantFileListRequest",
    "tentaflow_ws_handler_tq_file_list"
);
register_tentaquant_variant!(
    "TentaQuantFileUploadChunkRequest",
    "tentaflow_ws_handler_tq_file_upload"
);
register_tentaquant_variant!(
    "TentaQuantFileDeleteRequest",
    "tentaflow_ws_handler_tq_file_delete"
);
register_tentaquant_variant!(
    "TentaQuantNotebookListRequest",
    "tentaflow_ws_handler_tq_notebook_list"
);
register_tentaquant_variant!(
    "TentaQuantNotebookCreateRequest",
    "tentaflow_ws_handler_tq_notebook_create"
);
register_tentaquant_variant!(
    "TentaQuantNotebookGetRequest",
    "tentaflow_ws_handler_tq_notebook_get"
);
register_tentaquant_variant!(
    "TentaQuantNotebookSaveRequest",
    "tentaflow_ws_handler_tq_notebook_save"
);
register_tentaquant_variant!(
    "TentaQuantNotebookVersionsRequest",
    "tentaflow_ws_handler_tq_notebook_versions"
);
register_tentaquant_variant!(
    "TentaQuantCircuitValidateRequest",
    "tentaflow_ws_handler_tq_circuit_validate"
);
register_tentaquant_variant!(
    "TentaQuantCircuitExportRequest",
    "tentaflow_ws_handler_tq_circuit_export"
);
register_tentaquant_variant!(
    "TentaQuantCircuitSimulateRequest",
    "tentaflow_ws_handler_tq_circuit_simulate"
);
register_tentaquant_variant!(
    "TentaQuantRunListRequest",
    "tentaflow_ws_handler_tq_run_list"
);
register_tentaquant_variant!("TentaQuantRunGetRequest", "tentaflow_ws_handler_tq_run_get");
register_tentaquant_variant!(
    "TentaQuantRunCancelRequest",
    "tentaflow_ws_handler_tq_run_cancel"
);
register_tentaquant_variant!("TentaQuantRunPinRequest", "tentaflow_ws_handler_tq_run_pin");
register_tentaquant_variant!(
    "TentaQuantRunKeyframesRequest",
    "tentaflow_ws_handler_tq_run_keyframes"
);
register_tentaquant_variant!(
    "TentaQuantRunArtifactRequest",
    "tentaflow_ws_handler_tq_run_artifact"
);
register_tentaquant_variant!(
    "TentaQuantRunCompareRequest",
    "tentaflow_ws_handler_tq_run_compare"
);
register_tentaquant_variant!(
    "TentaQuantRunExportRequest",
    "tentaflow_ws_handler_tq_run_export"
);
register_tentaquant_variant!(
    "TentaQuantRunStateQueryRequest",
    "tentaflow_ws_handler_tq_run_state_query"
);
register_tentaquant_variant!(
    "TentaQuantKataListRequest",
    "tentaflow_ws_handler_tq_kata_list"
);
register_tentaquant_variant!(
    "TentaQuantKataGetRequest",
    "tentaflow_ws_handler_tq_kata_get"
);
register_tentaquant_variant!(
    "TentaQuantKataSubmitRequest",
    "tentaflow_ws_handler_tq_kata_submit"
);
register_tentaquant_variant!(
    "TentaQuantKataRankingRequest",
    "tentaflow_ws_handler_tq_kata_ranking"
);
register_tentaquant_variant!(
    "TentaQuantExampleListRequest",
    "tentaflow_ws_handler_tq_example_list"
);
register_tentaquant_variant!(
    "TentaQuantExampleGetRequest",
    "tentaflow_ws_handler_tq_example_get"
);
register_tentaquant_variant!(
    "TentaQuantExampleForkRequest",
    "tentaflow_ws_handler_tq_example_fork"
);
register_tentaquant_variant!(
    "TentaQuantTargetListRequest",
    "tentaflow_ws_handler_tq_target_list"
);
register_tentaquant_variant!(
    "TentaQuantTargetResolveRequest",
    "tentaflow_ws_handler_tq_target_resolve"
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, MutexGuard};

    use tentaflow_protocol::tentaquant::{TentaQuantPayload, PERMISSION_IDS};
    use tentaflow_protocol::SessionAuth;

    use crate::dispatch::app_gate::test_support;
    use crate::dispatch::AppState;
    use crate::services::rbac::OrgContext;

    /// Serialises every test that redirects where instance data lands.
    ///
    /// `set_category_override(AddonData, ..)` is process-global and outranks
    /// the `HOME`/`TENTAFLOW_HOME` isolation `addon::fs_sandbox::with_tmp_home`
    /// uses, so a lock private to this module would not keep an addon-storage
    /// test from resolving paths under a temporary directory this fixture has
    /// already deleted. Both mechanisms therefore share ONE lock, the one
    /// `fs_sandbox` already owns.
    fn disk_lock() -> MutexGuard<'static, ()> {
        crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    struct Fixture {
        _data: tempfile::TempDir,
        /// The lock `paths` itself names as the one guard over
        /// `set_category_override`: the other three `AddonData` fixtures
        /// (`tentavm`, `tentanas`, `code_studio`) hold it, so a fixture that
        /// held only `disk_lock` was a second writer over one global and read
        /// their tempdir instead of its own.
        _overrides: MutexGuard<'static, ()>,
        _guard: MutexGuard<'static, ()>,
        state: Arc<AppState>,
        /// Instance ids installed by this fixture, closed on drop: the pool
        /// registry in `addon::app_db` is process-global, so a pool left open
        /// over a removed directory would poison the next test.
        labs: Vec<String>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            for lab in &self.labs {
                crate::addon::app_db::close(lab);
            }
            crate::paths::set_category_override(crate::paths::StorageCategory::AddonData, None);
        }
    }

    fn fixture() -> Fixture {
        let overrides = crate::paths::lock_category_overrides();
        let guard = disk_lock();
        let data = tempfile::tempdir().expect("data dir");
        let root = data.path().to_string_lossy().to_string();
        crate::paths::set_category_override(crate::paths::StorageCategory::AddonData, Some(root));
        Fixture {
            _data: data,
            _overrides: overrides,
            _guard: guard,
            state: AppState::for_test(),
            labs: Vec::new(),
        }
    }

    /// Installs one ENABLED lab the way a real install does: the REAL manifest
    /// (so `app_db::open` finds `[native] db_file`) AND the permission defaults
    /// `lifecycle::install_native_instance` seeds from it, then the extra
    /// `permissions` for `user_id`. Seeding the defaults matters: `quant.read`
    /// and `quant.run` are `default = "allow"`, so a fixture without them would
    /// test an access configuration production never has.
    fn install_lab(fx: &mut Fixture, name: &str, user_id: &str, permissions: &[&str]) -> String {
        let manifest = crate::addon::native_apps::hooks_for(PACKAGE_ID)
            .expect("compiled app")
            .manifest;
        let defaults: Vec<&str> = crate::addon::lifecycle::parse_manifest_toml(manifest)
            .expect("manifest parses")
            .declared_permissions
            .iter()
            .filter(|p| p.default_grant == "allow")
            .map(|p| {
                PERMISSION_IDS
                    .iter()
                    .find(|id| **id == p.id)
                    .copied()
                    .expect("declared permission is in the catalog")
            })
            .collect();
        let addon_id = test_support::install_app_instance(&fx.state, PACKAGE_ID, name, &defaults);
        for perm in permissions {
            test_support::grant(&fx.state, &addon_id, user_id, perm);
        }
        fx.labs.push(addon_id.clone());
        addon_id
    }

    fn ctx(fx: &Fixture, user_id: &str) -> HandlerContext {
        HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: [7u8; 16],
                role: None,
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: fx.state.clone(),
            org_context: Some(OrgContext {
                user_id: user_id.to_string(),
                org_id: "org-test".to_string(),
                role_id: "role-1".to_string(),
                permissions: Default::default(),
            }),
        }
    }

    async fn call(ctx: &HandlerContext, payload: TentaQuantPayload) -> MessageBody {
        tentaquant_dispatch(&MessageBody::TentaQuantBody(payload), ctx)
            .await
            .expect("request succeeded")
    }

    async fn fail(ctx: &HandlerContext, payload: TentaQuantPayload) -> ProtocolError {
        tentaquant_dispatch(&MessageBody::TentaQuantBody(payload), ctx)
            .await
            .expect_err("request refused")
    }

    async fn create_project(ctx: &HandlerContext, lab: &str, name: &str) -> ProjectInfo {
        match call(
            ctx,
            P::ProjectCreateRequest {
                instance_id: lab.to_string(),
                name: name.to_string(),
                description: String::new(),
                visibility: "private".to_string(),
                linked_project_id: None,
            },
        )
        .await
        {
            MessageBody::TentaQuantBody(P::ProjectResponse { project, .. }) => project,
            other => panic!("expected ProjectResponse, got {other:?}"),
        }
    }

    async fn projects(ctx: &HandlerContext, lab: &str) -> Vec<ProjectInfo> {
        match call(
            ctx,
            P::ProjectListRequest {
                instance_id: lab.to_string(),
                include_archived: false,
            },
        )
        .await
        {
            MessageBody::TentaQuantBody(P::ProjectListResponse { projects, .. }) => projects,
            other => panic!("expected ProjectListResponse, got {other:?}"),
        }
    }

    /// The whole reason the package is multi-instance: two labs are two
    /// databases and two directories. A project created in one is invisible in
    /// the other, and both files exist side by side.
    #[tokio::test]
    async fn two_labs_keep_separate_databases_and_directories() {
        let mut fx = fixture();
        let lab_a = install_lab(&mut fx, "aaaaaaaa", "anna", &[PERM_READ, PERM_RUN]);
        let lab_b = install_lab(&mut fx, "bbbbbbbb", "anna", &[PERM_READ, PERM_RUN]);
        let c = ctx(&fx, "anna");

        create_project(&c, &lab_a, "Grover 4q").await;
        assert_eq!(projects(&c, &lab_a).await.len(), 1);
        assert!(projects(&c, &lab_b).await.is_empty());

        let dir_a = crate::tentaquant::data_dir("org-test", &lab_a).expect("dir a");
        let dir_b = crate::tentaquant::data_dir("org-test", &lab_b).expect("dir b");
        assert_ne!(dir_a, dir_b);
        assert!(dir_a.join("tentaquant.db").exists());
        assert!(dir_b.join("tentaquant.db").exists());
    }

    /// A `viewer` reads and may run in the browser; every write is refused
    /// (§10.3), including through a notebook the owner shared.
    #[tokio::test]
    async fn a_viewer_may_read_but_never_write() {
        let mut fx = fixture();
        let lab = install_lab(&mut fx, "eeeeeeee", "anna", &[PERM_READ, PERM_RUN]);
        test_support::grant(&fx.state, &lab, "marek", PERM_READ);
        test_support::grant(&fx.state, &lab, "marek", PERM_RUN);
        let anna = ctx(&fx, "anna");
        let marek = ctx(&fx, "marek");

        let project = create_project(&anna, &lab, "Wspolny").await;
        call(
            &anna,
            P::ProjectShareSetRequest {
                instance_id: lab.clone(),
                project_id: project.project_id.clone(),
                user_id: "marek".to_string(),
                role: "viewer".to_string(),
            },
        )
        .await;

        let notebook = match call(
            &anna,
            P::NotebookCreateRequest {
                instance_id: lab.clone(),
                project_id: project.project_id.clone(),
                name: "Bell".to_string(),
                cells_json: String::new(),
            },
        )
        .await
        {
            MessageBody::TentaQuantBody(P::NotebookResponse { notebook, .. }) => notebook,
            other => panic!("expected NotebookResponse, got {other:?}"),
        };

        // Reading is fine.
        assert_eq!(projects(&marek, &lab).await.len(), 1);
        call(
            &marek,
            P::NotebookGetRequest {
                instance_id: lab.clone(),
                project_id: project.project_id.clone(),
                notebook_id: notebook.notebook_id.clone(),
                version: None,
            },
        )
        .await;

        // Writing is not.
        let denied = fail(
            &marek,
            P::NotebookSaveRequest {
                instance_id: lab.clone(),
                project_id: project.project_id.clone(),
                notebook_id: notebook.notebook_id.clone(),
                cells_json: "[]".to_string(),
                expected_version: notebook.current_version,
            },
        )
        .await;
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);

        let denied = fail(
            &marek,
            P::ProjectUpdateRequest {
                instance_id: lab.clone(),
                project_id: project.project_id.clone(),
                name: "Przejete".to_string(),
                description: String::new(),
                visibility: "private".to_string(),
                linked_project_id: None,
            },
        )
        .await;
        assert_eq!(denied.code, ProtocolErrorCode::PolicyDenied);
    }

    // =========================================================================
    // Circuits, runs and targets (tier T1)
    // =========================================================================

    const BELL: &str = "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q;\nbit[2] c;\n\
                        h q[0];\ncx q[0], q[1];\nc = measure q;\n";

    fn run_of(body: MessageBody) -> RunInfo {
        match body {
            MessageBody::TentaQuantBody(P::RunResponse { run, .. }) => run,
            other => panic!("expected RunResponse, got {other:?}"),
        }
    }

    async fn run_get(c: &HandlerContext, lab: &str, run_id: &str) -> RunInfo {
        run_of(
            call(
                c,
                P::RunGetRequest {
                    instance_id: lab.to_string(),
                    run_id: run_id.to_string(),
                },
            )
            .await,
        )
    }

    /// Polls the row until it reaches a terminal state. The supervising task
    /// is a real task on this runtime, so this is the same wait the dashboard
    /// does - with a bound, so a stuck run fails the test instead of hanging.
    async fn await_run(c: &HandlerContext, lab: &str, run_id: &str) -> RunInfo {
        for _ in 0..400 {
            let info = run_get(c, lab, run_id).await;
            if matches!(info.status.as_str(), "succeeded" | "failed" | "cancelled") {
                return info;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("run did not reach a terminal state");
    }

    /// `cell_outputs` is an upsert on `(run_id, cell_id, seq)` and an export
    /// writes one of those rows, so a run filed under the export's own key
    /// would have its counts overwritten by its own package. The key is
    /// outside the alphabet a cell id may use, and the wire is checked against
    /// that alphabet before the run row exists.
    #[tokio::test]
    async fn a_cell_id_cannot_claim_the_key_an_export_writes_under() {
        let mut fx = fixture();
        let lab = install_lab(&mut fx, "aaaaaaaa", "anna", &[PERM_READ, PERM_RUN]);
        let anna = ctx(&fx, "anna");

        let claim = |cell_id: &str| P::CircuitSimulateRequest {
            instance_id: lab.clone(),
            qasm3: BELL.to_string(),
            options: SimulateOptions {
                shots: 64,
                seed: 7,
                method: "statevector".to_string(),
                ..SimulateOptions::default()
            },
            project_id: None,
            notebook_id: None,
            cell_id: Some(cell_id.to_string()),
        };
        let refused = fail(&anna, claim(EXPORT_CELL_ID)).await;
        assert_eq!(refused.code, ProtocolErrorCode::BadRequest);
        // The bound is a bound, not only a blocklist of one string.
        assert_eq!(
            fail(&anna, claim(&"c".repeat(MAX_CELL_ID_LEN + 1)))
                .await
                .code,
            ProtocolErrorCode::BadRequest
        );
        assert_eq!(
            fail(&anna, claim("")).await.code,
            ProtocolErrorCode::BadRequest
        );

        // A cell id the dashboard actually mints still runs, and its output
        // survives an export of the same run.
        let started = run_of(call(&anna, claim("c1abcdef")).await);
        let finished = await_run(&anna, &lab, &started.run_id).await;
        assert_eq!(finished.status, "succeeded");
        let before = finished.artifacts.len();
        match call(
            &anna,
            P::RunExportRequest {
                instance_id: lab.clone(),
                run_id: started.run_id.clone(),
                parts: Vec::new(),
            },
        )
        .await
        {
            MessageBody::TentaQuantBody(P::RunExportResponse { entries, .. }) => {
                assert!(entries.contains(&"counts.json".to_string()));
            }
            other => panic!("expected RunExportResponse, got {other:?}"),
        }
        let after = run_get(&anna, &lab, &started.run_id).await;
        assert_eq!(after.artifacts.len(), before + 1, "the export ADDS a row");
        assert!(after
            .artifacts
            .iter()
            .any(|a| a.mime == crate::tentaquant::runs::MIME_COUNTS));
    }

    // =========================================================================
    // Course
    // =========================================================================

    // =========================================================================
    // Examples
    // =========================================================================
}
