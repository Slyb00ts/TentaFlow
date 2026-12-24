// ===== File: dispatch/ml_studio.rs - binary protocol handlers for ML Studio =====
//
// Projects slice: list/create/detail plus the fixed project-type catalogue.
// Identity (owner/org) comes from the request `HandlerContext` (UserSession +
// org context); ML Studio data lives in its own `ml_studio.db`.
//
// Wire policy split: a project role mapped into ML Studio by a Project Studio
// link is worthless if the wire gate still demands Power User - a tester
// mirrored as an ML viewer would hold a membership they could never use. READ
// handlers therefore run at `UserSession` and carry their own membership check
// (`require_project_member`, or a repository call that joins `project_members`);
// every handler that changes a project, computes on it or takes a model out of
// it asks for `mlstudio.write` and for the editor role
// (`require_project_editor`). Each read handler documents the check it relies on.

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    MessageBody, MlStudioPayload, MlStudioProjectDetail, MlStudioProjectInviteResponse,
    MlStudioProjectMember, MlStudioProjectMemberRemoveResponse,
    MlStudioProjectMemberRoleSetResponse, MlStudioProjectMembersListResponse,
    MlStudioProjectSummary, MlStudioProjectTypeInfo, MlStudioProjectTypesListResponse,
    MlStudioProjectsListResponse, ProtocolError, ProtocolErrorCode,
};

use super::HandlerContext;
use crate::ml_studio::build_recog_dataset;
use crate::ml_studio::import_recordings;
use crate::ml_studio::models::{
    Dataset, ModelSummary, ProjectMember, ProjectRole, ProjectSummary, ProjectType, ResourceGrant,
    TrainingRunSummary,
};
use crate::ml_studio::profile::{self, TableProfile};
use crate::ml_studio::project_archive;
use crate::ml_studio::repository;
use crate::ml_studio::train_autogluon::Receiver;
use crate::ml_studio::train_llm;
use crate::ml_studio::train_tabular::{self, Task};
use crate::ml_studio::trainer::{self, Failure};
use crate::compliance::governance::training::{still_cleared,Training,checked_bytes};
use crate::model_history::{places, trained, By};
use crate::services::rbac::OrgContext;
use crate::services_repo;

fn require_org(ctx: &HandlerContext) -> Result<&OrgContext, ProtocolError> {
    ctx.org_context
        .as_ref()
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

const PACKAGE_ID: &str = "ml-studio";
const PERM_READ: &str = "mlstudio.read";
const PERM_WRITE: &str = "mlstudio.write";

/// Reason codes of a refusal, which the console says in the language of the
/// user (`ml_studio.problem.*`).
const VIEWER_ONLY_LOOKS: &str = "viewer_only_looks";
const OWNER_ONLY: &str = "owner_only";
const ADMIN_ONLY: &str = "admin_only";
const NO_WORK_PERMISSION: &str = "no_work_permission";
const INVITE_POWER_USER: &str = "invite_power_user";
const NO_PARAMS: [(&str, &str); 0] = [];

// App-platform gate (P2.2): availability (installed + enabled instance) and
// access come from the addon permission matrix. The former PowerUser tier maps
// to `mlstudio.write` (default deny; admin bypasses via the checker
// hierarchy); per-project roles (owner/editor/member) stay app-internal.
pub(crate) fn require_read(ctx: &HandlerContext) -> Result<&OrgContext, ProtocolError> {
    let org = require_org(ctx)?;
    super::app_gate::require_app_permission(ctx, PACKAGE_ID, PERM_READ)?;
    Ok(org)
}

pub(crate) fn require_write(ctx: &HandlerContext) -> Result<&OrgContext, ProtocolError> {
    let org = require_org(ctx)?;
    super::app_gate::require_app_permission(ctx, PACKAGE_ID, PERM_WRITE).map_err(|e| {
        match e.code {
            ProtocolErrorCode::PolicyDenied => e.because(NO_WORK_PERMISSION, NO_PARAMS),
            _ => e,
        }
    })?;
    Ok(org)
}

fn db_err(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("ml_studio database error: {}", e))
}

/// Whom the history of a model names for what this request does.
fn by(ctx: &HandlerContext, org: &OrgContext) -> By {
    By::person(&ctx.state.local_node_id, Some(&org.user_id))
}

fn to_detail(summary: ProjectSummary) -> MlStudioProjectDetail {
    let dataset_count = summary.dataset_count;
    let model_count = summary.model_count;
    let training_count = summary.training_count;
    let role = summary.role;
    let is_owner = summary.is_owner;
    let p = summary.project;
    MlStudioProjectDetail {
        project_id: p.project_id,
        name: p.name,
        description: p.description,
        project_type: p.project_type,
        status: p.status,
        owner_user_id: p.owner_user_id,
        org_id: p.org_id,
        dataset_count,
        model_count,
        training_count,
        role,
        is_owner,
        created_at: p.created_at,
        updated_at: p.updated_at,
    }
}

fn to_summary(
    summary: ProjectSummary,
    names: &std::collections::HashMap<String, String>,
) -> MlStudioProjectSummary {
    let model_count = summary.model_count;
    let dataset_count = summary.dataset_count;
    let training_count = summary.training_count;
    let role = summary.role;
    let is_owner = summary.is_owner;
    let p = summary.project;
    MlStudioProjectSummary {
        project_id: p.project_id,
        name: p.name,
        description: p.description,
        project_type: p.project_type,
        status: p.status,
        dataset_count,
        model_count,
        training_count,
        role,
        is_owner,
        owner_name: names.get(&p.owner_user_id).cloned(),
        owner_user_id: p.owner_user_id,
        created_at: p.created_at,
        updated_at: p.updated_at,
    }
}

/// Mapuje rekord członka na typ protokołu, rozwiązując `display_name` z mapy
/// nazw z katalogu CORE. Gdy nazwa nie jest znana (CORE niedostępne lub brak
/// wiersza), pole zostaje puste, a UI pokazuje neutralny opis zamiast identyfikatora.
fn to_member(
    member: ProjectMember,
    names: &std::collections::HashMap<String, String>,
) -> MlStudioProjectMember {
    MlStudioProjectMember {
        display_name: names.get(&member.user_id).cloned().unwrap_or_default(),
        invited_by_name: names.get(&member.invited_by).cloned(),
        user_id: member.user_id,
        role: member.role,
        status: member.status,
        invited_by: member.invited_by,
        created_at: member.created_at,
    }
}

/// Maps repository authorization/validation failures to a protocol error. Owner-only
/// rejections surface as `PolicyDenied`; everything else (bad role, missing target,
/// owner-immutability) is a `BadRequest`.
fn action_err(e: anyhow::Error) -> ProtocolError {
    let msg = e.to_string();
    if msg.contains("only the project owner") {
        ProtocolError::new(ProtocolErrorCode::PolicyDenied, msg).because(OWNER_ONLY, NO_PARAMS)
    } else {
        ProtocolError::bad_request(msg)
    }
}

#[handler(variant = "MlStudioProjectsListRequest", since = (1, 0))]
/// Read-only and scoped to the caller's own memberships (`list_projects`
/// joins `project_members`).
#[policy(UserSession)]
#[observed]
pub fn ml_studio_projects_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectsListRequest(_)) => {}
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectsListRequest",
            ))
        }
    }
    let org = require_read(ctx)?;
    let rows = repository::list_projects(&org.user_id).map_err(db_err)?;
    let owners: Vec<String> = rows
        .iter()
        .map(|row| row.project.owner_user_id.clone())
        .collect();
    let names = repository::resolve_display_names(&owners);
    let projects = rows
        .into_iter()
        .map(|row| to_summary(row, &names))
        .collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectsListResponse(MlStudioProjectsListResponse { projects }),
    ))
}

#[handler(variant = "MlStudioProjectCreateRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_create(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectCreateRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectCreateRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let summary = repository::create_project(
        &org.user_id,
        &org.org_id,
        &payload.name,
        &payload.description,
        &payload.project_type,
    )
    .map_err(|e| ProtocolError::bad_request(format!("create project failed: {}", e)))?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectCreateResponse(tentaflow_protocol::MlStudioProjectCreateResponse {
            project: to_detail(summary),
        }),
    ))
}

#[handler(variant = "MlStudioProjectDetailRequest", since = (1, 0))]
/// Read-only; `get_project` joins `project_members`, so a non-member gets
/// NotFound.
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_detail(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectDetailRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectDetailRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let summary = repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectDetailResponse(tentaflow_protocol::MlStudioProjectDetailResponse {
            project: to_detail(summary),
        }),
    ))
}

#[handler(variant = "MlStudioProjectTypesListRequest", since = (1, 0))]
/// Read-only static catalog with no project data. It has to be reachable
/// below Power User because the Project Studio "create ML project" window is a
/// project-manager action and needs the type list to render at all.
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_types_list(
    req: &MessageBody,
    _ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_read(_ctx)?;
    match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectTypesListRequest(_)) => {}
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectTypesListRequest",
            ))
        }
    }
    let types = ProjectType::ALL
        .into_iter()
        .map(|t| MlStudioProjectTypeInfo {
            slug: t.slug().to_string(),
            label: t.label_pl().to_string(),
            description: t.description_pl().to_string(),
        })
        .collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectTypesListResponse(MlStudioProjectTypesListResponse { types }),
    ))
}

/// Asserts the caller is the owner of `project_id`, returning `PolicyDenied`
/// otherwise. The repository re-checks this on every mutation; the handler-side
/// gate gives a clean rejection before any write is attempted.
fn require_project_owner(user_id: &str, project_id: &str) -> Result<(), ProtocolError> {
    match repository::member_role(project_id, user_id).map_err(db_err)? {
        Some(role) if role == ProjectRole::Owner.slug() => Ok(()),
        Some(_) => Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only the project owner may do this",
        )
        .because(OWNER_ONLY, NO_PARAMS)),
        None => Err(project_not_found()),
    }
}

/// Asserts the caller may WORK in `project_id`, i.e. is its owner or an
/// editor. A viewer only looks: whatever changes the project, starts a
/// computation or takes a model out of it (export, deployment, publication)
/// goes through this gate. Read paths stay open to every member.
pub(crate) fn require_project_editor(user_id: &str, project_id: &str) -> Result<(), ProtocolError> {
    match repository::member_role(project_id, user_id).map_err(db_err)? {
        Some(role) if role == ProjectRole::Owner.slug() || role == ProjectRole::Editor.slug() => {
            Ok(())
        }
        Some(_) => Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "you can only view this project; its owner can let you work in it",
        )
        .because(VIEWER_ONLY_LOOKS, NO_PARAMS)),
        None => Err(project_not_found()),
    }
}

/// What a non-member is told: a project's existence is not leaked.
fn project_not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "project not found")
}

fn require_project_org(org: &OrgContext, project_id: &str) -> Result<(),ProtocolError> {
    let project = repository::get_project(&org.user_id, project_id).map_err(db_err)?;
    if !project.is_some_and(|p| p.project.org_id == org.org_id) {
        return Err(project_not_found());
    }
    Ok(())
}

/// Asserts the caller is an active member of `project_id` (any role). Read-only
/// overview endpoints use this: membership is the access boundary, non-members
/// get `NotFound` so a project's existence is not leaked.
fn require_project_member(user_id: &str, project_id: &str) -> Result<(), ProtocolError> {
    if repository::member_role(project_id, user_id)
        .map_err(db_err)?
        .is_none()
    {
        return Err(project_not_found());
    }
    Ok(())
}

#[handler(variant = "MlStudioProjectMembersListRequest", since = (1, 0))]
/// Read-only; the `get_project` lookup above enforces membership.
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_members_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectMembersListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectMembersListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    let rows = repository::list_members(&payload.project_id).map_err(db_err)?;
    let user_ids: Vec<String> = rows
        .iter()
        .flat_map(|m| [m.user_id.clone(), m.invited_by.clone()])
        .collect();
    let names = repository::resolve_display_names(&user_ids);
    let members = rows.into_iter().map(|m| to_member(m, &names)).collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectMembersListResponse(MlStudioProjectMembersListResponse { members }),
    ))
}

/// Asserts the invitee is a Power User or Admin in the CORE user directory
/// (`tentaflow.db.user_accounts`), the single source of truth for user roles.
/// ML Studio access is restricted to Power Users, so only Power Users / Admins
/// may be invited into a project. A missing user surfaces as a `BadRequest`.
fn require_invitee_power_user(invitee_user_id: &str) -> Result<(), ProtocolError> {
    let pool = crate::db::global_pool()
        .ok_or_else(|| ProtocolError::internal("core user directory unavailable"))?;
    match crate::db::repository::get_user_role(&pool, invitee_user_id).map_err(db_err)? {
        Some((role, is_admin)) if is_admin || role == "power_user" => Ok(()),
        Some(_) => Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "only a Power User or an administrator can be invited",
        )
        .because(INVITE_POWER_USER, NO_PARAMS)),
        None => Err(ProtocolError::bad_request("nie ma takiego użytkownika")),
    }
}

#[handler(variant = "MlStudioInviteCandidatesRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_invite_candidates(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::MlStudioBody(MlStudioPayload::InviteCandidatesRequest { project_id }) = req
    else {
        return Err(ProtocolError::bad_request(
            "expected MlStudioInviteCandidatesRequest",
        ));
    };
    let org = require_write(ctx)?;
    require_project_owner(&org.user_id, project_id)?;
    require_project_org(org, project_id)?;
    let users = repository::invite_candidates(&org.org_id, project_id).map_err(db_err)?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::InviteCandidatesResponse { users },
    ))
}

#[handler(variant = "MlStudioProjectInviteRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_invite(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectInviteRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectInviteRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_owner(&org.user_id, &payload.project_id)?;
    require_invitee_power_user(&payload.invitee_user_id)?;
    let member = repository::invite_member(
        &payload.project_id,
        &org.user_id,
        &payload.invitee_user_id,
        &payload.role,
    )
    .map_err(action_err)?;
    crate::project_studio::ml_link::relinquish_membership(&payload.project_id, &payload.invitee_user_id)
        .map_err(db_err)?;
    let subject = ("user", payload.invitee_user_id.as_str());
    log_project_right(ctx, &payload.project_id, subject, None, Some(&payload.role))?;
    let names =
        repository::resolve_display_names(&[member.user_id.clone(), member.invited_by.clone()]);
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectInviteResponse(MlStudioProjectInviteResponse {
            member: to_member(member, &names),
        }),
    ))
}

fn role_slug(project_id: &str, user_id: &str) -> Result<Option<String>, ProtocolError> {
    let members = repository::list_members(project_id).map_err(db_err)?;
    Ok(members
        .into_iter()
        .find(|member| member.user_id == user_id)
        .map(|member| member.role))
}

/// Writes in the audit log that somebody's right to a project changed.
fn log_project_right(
    ctx: &HandlerContext,
    project_id: &str,
    subject: (&str, &str),
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(), ProtocolError> {
    log_right(
        ctx,
        "ml_studio.member",
        &format!("ml_project:{project_id}"),
        subject,
        from,
        to,
    )
}

fn log_right(
    ctx: &HandlerContext,
    action: &str,
    about: &str,
    subject: (&str, &str),
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(), ProtocolError> {
    use crate::db::repository::access_changes::{log_right, By, Right};
    let by = By {
        user_id: Some(&require_org(ctx)?.user_id),
        node_id: Some(&ctx.state.local_node_id),
        module: Some(PACKAGE_ID),
    };
    log_right(&ctx.state.db, by, action, about, &Right { subject, from, to }).map_err(db_err)
}

#[handler(variant = "MlStudioProjectMemberRemoveRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_member_remove(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectMemberRemoveRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectMemberRemoveRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_owner(&org.user_id, &payload.project_id)?;
    let role = role_slug(&payload.project_id, &payload.user_id)?;
    repository::remove_member(&payload.project_id, &org.user_id, &payload.user_id)
        .map_err(action_err)?;
    crate::project_studio::ml_link::relinquish_membership(&payload.project_id, &payload.user_id)
        .map_err(db_err)?;
    let subject = ("user", payload.user_id.as_str());
    log_project_right(ctx, &payload.project_id, subject, role.as_deref(), None)?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectMemberRemoveResponse(MlStudioProjectMemberRemoveResponse {
            project_id: payload.project_id.clone(),
            user_id: payload.user_id.clone(),
        }),
    ))
}

#[handler(variant = "MlStudioProjectMemberRoleSetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_member_role_set(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectMemberRoleSetRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectMemberRoleSetRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_owner(&org.user_id, &payload.project_id)?;
    let was = role_slug(&payload.project_id, &payload.user_id)?;
    let member = repository::set_member_role(
        &payload.project_id,
        &org.user_id,
        &payload.user_id,
        &payload.role,
    )
    .map_err(action_err)?;
    crate::project_studio::ml_link::relinquish_membership(&payload.project_id, &payload.user_id)
        .map_err(db_err)?;
    let subject = ("user", payload.user_id.as_str());
    let role = Some(payload.role.as_str());
    log_project_right(ctx, &payload.project_id, subject, was.as_deref(), role)?;
    let names =
        repository::resolve_display_names(&[member.user_id.clone(), member.invited_by.clone()]);
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectMemberRoleSetResponse(MlStudioProjectMemberRoleSetResponse {
            member: to_member(member, &names),
        }),
    ))
}

fn to_dataset_summary(d: &Dataset) -> tentaflow_protocol::DatasetSummary {
    tentaflow_protocol::DatasetSummary {
        dataset_id: d.dataset_id.clone(),
        project_id: d.project_id.clone(),
        name: d.name.clone(),
        kind: d.kind.clone(),
        row_count: d.row_count,
        column_count: d.column_count,
        created_at: d.created_at.clone(),
        profile_json: d.profile_json.clone(),
        content_digest: String::new(),
    }
}

/// Maps the internal `profile::TableProfile` to its protocol mirror. The wire
/// type carries `column_type` as the slug string the UI localises.
fn to_protocol_profile(p: TableProfile) -> tentaflow_protocol::TableProfile {
    tentaflow_protocol::TableProfile {
        format: p.format,
        row_count: p.row_count,
        scanned_rows: p.scanned_rows,
        column_count: p.column_count,
        truncated: p.truncated,
        columns: p
            .columns
            .into_iter()
            .map(|c| tentaflow_protocol::ColumnProfile {
                name: c.name,
                column_type: c.column_type.slug().to_string(),
                unique_count: c.unique_count,
                missing_ratio: c.missing_ratio,
                examples: c.examples,
                classes: c
                    .classes
                    .into_iter()
                    .map(|cc| tentaflow_protocol::ClassCount {
                        value: cc.value,
                        count: cc.count,
                    })
                    .collect(),
                unique_capped: c.unique_capped,
            })
            .collect(),
    }
}

/// The columns of a dataset, as they were read when it was added. Only a CSV or
/// an Excel file is described by column; JSONL, pictures and generated data keep
/// a note of another shape, and all there is to say here is how much they hold.
fn column_profile(dataset: &Dataset) -> serde_json::Result<TableProfile> {
    let stored: serde_json::Value = serde_json::from_str(&dataset.profile_json)?;
    if stored.get("columns").is_some() {
        return serde_json::from_value(stored);
    }
    Ok(TableProfile {
        format: dataset.kind.clone(),
        row_count: dataset.row_count,
        scanned_rows: 0,
        column_count: dataset.column_count,
        columns: Vec::new(),
        truncated: false,
    })
}

/// Profiluje dataset COCO (zip): klasy z `categories` (po id rosnąco, pomijając
/// tło id==0), łączna liczba obrazów i wykryte splity (train/valid/test).
/// Waliduje obecność przynajmniej jednego `_annotations.coco.json`.
fn profile_coco_zip(zip_bytes: &[u8]) -> anyhow::Result<serde_json::Value> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes))
        .map_err(|e| anyhow::anyhow!("nie jest poprawnym zip: {}", e))?;

    let mut classes: Vec<String> = Vec::new();
    let mut image_count: u64 = 0;
    let mut splits: Vec<String> = Vec::new();

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let is_annot = rel
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.ends_with("_annotations.coco.json"))
            .unwrap_or(false);
        if !is_annot {
            continue;
        }
        if let Some(split) = rel
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        {
            splits.push(split.to_string());
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        let value: serde_json::Value = serde_json::from_slice(&buf)
            .map_err(|e| anyhow::anyhow!("_annotations.coco.json niepoprawny JSON: {}", e))?;
        if let Some(imgs) = value.get("images").and_then(|v| v.as_array()) {
            image_count += imgs.len() as u64;
        }
        if classes.is_empty() {
            if let Some(cats) = value.get("categories").and_then(|c| c.as_array()) {
                let mut cats: Vec<(i64, String)> = cats
                    .iter()
                    .filter_map(|c| {
                        Some((c.get("id")?.as_i64()?, c.get("name")?.as_str()?.to_string()))
                    })
                    .collect();
                cats.sort_by_key(|(id, _)| *id);
                let has_zero = cats.iter().any(|(id, _)| *id == 0);
                classes = cats
                    .into_iter()
                    .filter(|(id, _)| !(has_zero && *id == 0))
                    .map(|(_, name)| name)
                    .collect();
            }
        }
    }

    if splits.is_empty() {
        anyhow::bail!("zip nie zawiera żadnego _annotations.coco.json (format COCO)");
    }
    splits.sort();
    splits.dedup();
    Ok(serde_json::json!({
        "format": "coco",
        "classes": classes,
        "image_count": image_count,
        "splits": splits,
    }))
}

/// Profiluje dataset COCO leżący jako KATALOG na dysku (splity z
/// `_annotations.coco.json`). Zwraca ten sam kształt co `profile_coco_zip`.
pub(crate) fn profile_coco_dir(path: &std::path::Path) -> anyhow::Result<serde_json::Value> {
    if !path.is_dir() {
        anyhow::bail!("ścieżka nie jest katalogiem: {}", path.display());
    }
    let mut classes: Vec<String> = Vec::new();
    let mut image_count: u64 = 0;
    let mut splits: Vec<String> = Vec::new();

    for split_entry in std::fs::read_dir(path)? {
        let split_dir = split_entry?.path();
        if !split_dir.is_dir() {
            continue;
        }
        let annot = split_dir.join("_annotations.coco.json");
        if !annot.is_file() {
            continue;
        }
        if let Some(name) = split_dir.file_name().and_then(|n| n.to_str()) {
            splits.push(name.to_string());
        }
        let buf = std::fs::read(&annot)?;
        let value: serde_json::Value = serde_json::from_slice(&buf)
            .map_err(|e| anyhow::anyhow!("{}: niepoprawny JSON: {}", annot.display(), e))?;
        if let Some(imgs) = value.get("images").and_then(|v| v.as_array()) {
            image_count += imgs.len() as u64;
        }
        if classes.is_empty() {
            if let Some(cats) = value.get("categories").and_then(|c| c.as_array()) {
                let mut cats: Vec<(i64, String)> = cats
                    .iter()
                    .filter_map(|c| {
                        Some((c.get("id")?.as_i64()?, c.get("name")?.as_str()?.to_string()))
                    })
                    .collect();
                cats.sort_by_key(|(id, _)| *id);
                let has_zero = cats.iter().any(|(id, _)| *id == 0);
                classes = cats
                    .into_iter()
                    .filter(|(id, _)| !(has_zero && *id == 0))
                    .map(|(_, name)| name)
                    .collect();
            }
        }
    }
    if splits.is_empty() {
        anyhow::bail!("katalog nie zawiera splitu z _annotations.coco.json (format COCO)");
    }
    splits.sort();
    Ok(serde_json::json!({
        "format": "coco",
        "classes": classes,
        "image_count": image_count,
        "splits": splits,
    }))
}

#[handler(variant = "MlStudioRecogDatasetRegisterRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_dataset_register(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogDatasetRegisterRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogDatasetRegisterRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    let path = std::path::Path::new(payload.path.trim());
    let prof = profile_coco_dir(path)
        .map_err(|e| ProtocolError::bad_request(format!("COCO path nieprawidłowy: {}", e)))?;
    let profile_json =
        serde_json::to_string(&prof).map_err(|e| ProtocolError::internal(e.to_string()))?;
    let classes = prof
        .get("classes")
        .and_then(|c| c.as_array())
        .map(|a| a.len() as u32)
        .unwrap_or(0);
    let images = prof
        .get("image_count")
        .and_then(|c| c.as_u64())
        .unwrap_or(0);

    let name = if payload.name.trim().is_empty() {
        path.file_name().and_then(|n| n.to_str()).unwrap_or("COCO")
    } else {
        payload.name.as_str()
    };
    // Dataset path-based: kind="coco_path", raw_data = sama ŚCIEŻKA (nie obrazy).
    let dataset = repository::create_dataset(
        &org.user_id,
        &payload.project_id,
        name,
        "coco_path",
        images,
        classes,
        &profile_json,
        payload.path.trim().as_bytes(),
    )
    .map_err(|e| ProtocolError::bad_request(format!("create dataset failed: {}", e)))?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogDatasetRegisterResponse(
            tentaflow_protocol::MlStudioRecogDatasetRegisterResponse {
                dataset: to_dataset_summary(&dataset),
            },
        ),
    ))
}

#[handler(variant = "MlStudioSchemaGetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_schema_get(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::SchemaGetRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioSchemaGetRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let schema_json = repository::schema_get(&payload.project_id).map_err(db_err)?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::SchemaGetResponse(tentaflow_protocol::MlStudioSchemaGetResponse {
            schema_json,
        }),
    ))
}

#[handler(variant = "MlStudioSchemaSaveRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_schema_save(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::SchemaSaveRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioSchemaSaveRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_editor(&org.user_id, &payload.project_id)?;
    repository::schema_upsert(&payload.project_id, &payload.schema_json).map_err(db_err)?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::SchemaSaveResponse(tentaflow_protocol::MlStudioSchemaSaveResponse {
            ok: true,
        }),
    ))
}

#[handler(variant = "MlStudioLookupDictsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_lookup_dicts_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::LookupDictsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioLookupDictsListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let dicts = repository::lookup_dicts_list(&payload.project_id).map_err(db_err)?;
    let arr: Vec<serde_json::Value> = dicts
        .into_iter()
        .map(|(dict_id, name, rows_json)| {
            serde_json::json!({
                "dictId": dict_id,
                "name": name,
                "rowsJson": rows_json,
            })
        })
        .collect();
    let dicts_json =
        serde_json::to_string(&arr).map_err(|e| ProtocolError::internal(e.to_string()))?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::LookupDictsListResponse(
            tentaflow_protocol::MlStudioLookupDictsListResponse { dicts_json },
        ),
    ))
}

#[handler(variant = "MlStudioLookupDictSaveRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_lookup_dict_save(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::LookupDictSaveRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioLookupDictSaveRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_editor(&org.user_id, &payload.project_id)?;
    let dict_id = repository::lookup_dict_upsert(
        &payload.project_id,
        &payload.dict_id,
        &payload.name,
        &payload.rows_json,
    )
    .map_err(|e| ProtocolError::bad_request(format!("save lookup dict failed: {}", e)))?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::LookupDictSaveResponse(
            tentaflow_protocol::MlStudioLookupDictSaveResponse { dict_id },
        ),
    ))
}

#[handler(variant = "MlStudioLookupDictDeleteRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_lookup_dict_delete(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::LookupDictDeleteRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioLookupDictDeleteRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let project_id = repository::lookup_dict_project(&payload.dict_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "lookup dict not found"))?;
    require_project_editor(&org.user_id, &project_id)?;
    repository::lookup_dict_delete(&payload.dict_id).map_err(db_err)?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::LookupDictDeleteResponse(
            tentaflow_protocol::MlStudioLookupDictDeleteResponse { ok: true },
        ),
    ))
}

/// Built-in CV models that ship in-core (not registered in `service_models`).
/// Verified present: `vision/detector_rfdetr.rs`, `vision/ocr_plate.rs`,
/// `vision/classifier_stan.rs`. A schema field may bind to these without any
/// service deployment.
const IN_CORE_MODELS: &[(&str, &str, &str)] = &[
    ("rfdetr-incore", "RF-DETR (wbudowany)", "detector"),
    ("ocr-plate-incore", "OCR tablic (wbudowany)", "ocr"),
    (
        "classifier-stan-incore",
        "Klasyfikator stanu (wbudowany)",
        "classifier",
    ),
];

#[handler(variant = "MlStudioServiceModelsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_service_models_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ServiceModelsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioServiceModelsListRequest",
            ))
        }
    };
    // Not project-scoped: any authenticated user (PowerUser policy) may list the
    // models a schema field can bind to.
    let _ = require_write(ctx)?;
    let filter = payload.capability.trim();

    let mut arr: Vec<serde_json::Value> = Vec::new();
    for m in repository::service_models_list().map_err(db_err)? {
        if !filter.is_empty() && m.capability != filter {
            continue;
        }
        arr.push(serde_json::json!({
            "id": m.id,
            "name": m.name,
            "capability": m.capability,
            "source": m.source,
        }));
    }
    for (id, name, capability) in IN_CORE_MODELS {
        if !filter.is_empty() && *capability != filter {
            continue;
        }
        arr.push(serde_json::json!({
            "id": id,
            "name": name,
            "capability": capability,
            "source": "in-core",
        }));
    }
    let models_json =
        serde_json::to_string(&arr).map_err(|e| ProtocolError::internal(e.to_string()))?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ServiceModelsListResponse(
            tentaflow_protocol::MlStudioServiceModelsListResponse { models_json },
        ),
    ))
}

#[handler(variant = "MlStudioDatasetUploadRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_dataset_upload(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DatasetUploadRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDatasetUploadRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    let dataset = finalize_dataset_upload(
        &org.user_id,
        &payload.project_id,
        &payload.name,
        &payload.filename,
        &payload.bytes,
    )?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DatasetUploadResponse(tentaflow_protocol::MlStudioDatasetUploadResponse {
            dataset: to_dataset_summary(&dataset),
        }),
    ))
}

/// Profiluje surowe bajty pliku (ZIP COCO albo tabela CSV/XLSX) i tworzy rekord
/// datasetu. Wspólne dla uploadu jednoramkowego i fragmentowanego (chunked).
fn finalize_dataset_upload(
    user_id: &str,
    project_id: &str,
    name: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<Dataset, ProtocolError> {
    // Dataset detekcji to ZIP COCO (obrazy + _annotations.coco.json), nie tabela.
    // Rozpoznajemy go po rozszerzeniu .zip i profilujemy osobno (klasy z COCO).
    let lower = filename.to_ascii_lowercase();
    let is_coco = lower.ends_with(".zip");
    let is_jsonl = lower.ends_with(".jsonl") || lower.ends_with(".json");
    let (kind, row_count, column_count, profile_json) = if is_coco {
        let prof = profile_coco_zip(bytes)
            .map_err(|e| ProtocolError::bad_request(format!("COCO profiling failed: {}", e)))?;
        let pj =
            serde_json::to_string(&prof).map_err(|e| ProtocolError::internal(e.to_string()))?;
        let classes = prof
            .get("classes")
            .and_then(|c| c.as_array())
            .map(|a| a.len() as u32)
            .unwrap_or(0);
        let images = prof
            .get("image_count")
            .and_then(|c| c.as_u64())
            .unwrap_or(0);
        ("coco".to_string(), images, classes, pj)
    } else if is_jsonl {
        // Dataset SFT/DPO/KD: JSON Lines. Nie profilujemy kolumn jak tabeli -
        // liczymy rekordy (niepuste linie) i zapamiętujemy klucze pierwszego
        // rekordu, żeby UI mogło pokazać schemat (np. prompt/completion).
        let text = std::str::from_utf8(bytes)
            .map_err(|_| ProtocolError::bad_request("JSONL must be valid UTF-8"))?;
        let mut records = 0u64;
        let mut keys: Vec<String> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let value: serde_json::Value = serde_json::from_str(line).map_err(|e| {
                ProtocolError::bad_request(format!(
                    "invalid JSONL at record {}: {}",
                    records + 1,
                    e
                ))
            })?;
            let obj = value.as_object().ok_or_else(|| {
                ProtocolError::bad_request(format!("JSONL record {} is not an object", records + 1))
            })?;
            if records == 0 {
                keys = obj.keys().cloned().collect();
            }
            records += 1;
        }
        if records == 0 {
            return Err(ProtocolError::bad_request("JSONL file has no records"));
        }
        let pj = serde_json::to_string(&serde_json::json!({
            "format": "jsonl",
            "record_count": records,
            "fields": keys,
        }))
        .map_err(|e| ProtocolError::internal(e.to_string()))?;
        ("jsonl".to_string(), records, keys.len() as u32, pj)
    } else {
        let table = profile::profile_table(bytes, filename)
            .map_err(|e| ProtocolError::bad_request(format!("profiling failed: {}", e)))?;
        let pj =
            serde_json::to_string(&table).map_err(|e| ProtocolError::internal(e.to_string()))?;
        (
            table.format.clone(),
            table.row_count,
            table.column_count,
            pj,
        )
    };

    let dataset_name = if name.trim().is_empty() {
        filename
    } else {
        name
    };
    repository::create_dataset(
        user_id,
        project_id,
        dataset_name,
        &kind,
        row_count,
        column_count,
        &profile_json,
        bytes,
    )
    .map_err(|e| ProtocolError::bad_request(format!("create dataset failed: {}", e)))
}

// Akumulator fragmentów uploadu: upload_id → metadane + fragmenty wg seq. Wpis
// żyje tylko między pierwszym a ostatnim fragmentem; po finalizacji jest usuwany.
// Limity chronią przed zalaniem pamięci (DoS): rozmiar pojedynczego uploadu,
// łączny rozmiar wszystkich uploadów w toku, maksymalna liczba fragmentów oraz
// TTL kasujący porzucone (niedokończone) uploady.
const MAX_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_TOTAL_UPLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_UPLOAD_CHUNKS: u32 = 100_000;
const UPLOAD_TTL: std::time::Duration = std::time::Duration::from_secs(300);

struct UploadAccum {
    project_id: String,
    name: String,
    filename: String,
    total_chunks: u32,
    chunks: Vec<Option<Vec<u8>>>,
    received_bytes: u64,
    last_touch: std::time::Instant,
}

static UPLOAD_ACCUM: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, UploadAccum>>,
> = std::sync::OnceLock::new();

fn upload_accum() -> &'static std::sync::Mutex<std::collections::HashMap<String, UploadAccum>> {
    UPLOAD_ACCUM.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[handler(variant = "MlStudioDatasetUploadChunkRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_dataset_upload_chunk(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DatasetUploadChunkRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDatasetUploadChunkRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    if payload.total_chunks == 0 || payload.seq >= payload.total_chunks {
        return Err(ProtocolError::bad_request("invalid chunk seq/total"));
    }
    if payload.total_chunks > MAX_UPLOAD_CHUNKS {
        return Err(ProtocolError::bad_request("too many chunks"));
    }
    if payload.upload_id.trim().is_empty() || payload.upload_id.len() > 128 {
        return Err(ProtocolError::bad_request("invalid upload_id"));
    }

    let (received_chunks, received_bytes, complete_bytes) = {
        let mut map = upload_accum().lock().unwrap();

        // Usuń porzucone uploady (TTL) - zwalnia pamięć po przerwanych transferach.
        let now = std::time::Instant::now();
        map.retain(|_, e| now.duration_since(e.last_touch) < UPLOAD_TTL);

        // Globalny limit pamięci na wszystkie uploady w toku (poza tym właśnie
        // przyjmowanym, którego rozmiar dodajemy poniżej).
        let other_bytes: u64 = map
            .iter()
            .filter(|(k, _)| *k != &payload.upload_id)
            .map(|(_, e)| e.received_bytes)
            .sum();
        if other_bytes + payload.bytes.len() as u64 > MAX_TOTAL_UPLOAD_BYTES {
            return Err(ProtocolError::bad_request(
                "server upload buffer full, retry later",
            ));
        }

        let entry = map
            .entry(payload.upload_id.clone())
            .or_insert_with(|| UploadAccum {
                project_id: payload.project_id.clone(),
                name: payload.name.clone(),
                filename: payload.filename.clone(),
                total_chunks: payload.total_chunks,
                chunks: (0..payload.total_chunks).map(|_| None).collect(),
                received_bytes: 0,
                last_touch: now,
            });

        // Wszystkie fragmenty muszą zgadzać się co do całej niezmiennej metadanej
        // (projekt, nazwa, plik, liczba części) - inaczej dwa różne uploady o tym
        // samym upload_id mogłyby się przepleść i zapisać uszkodzony dataset.
        if entry.project_id != payload.project_id
            || entry.name != payload.name
            || entry.filename != payload.filename
            || entry.total_chunks != payload.total_chunks
        {
            map.remove(&payload.upload_id);
            return Err(ProtocolError::bad_request(
                "chunk metadata mismatch for upload_id",
            ));
        }
        entry.last_touch = now;

        let idx = payload.seq as usize;
        match &entry.chunks[idx] {
            // Powtórzony fragment z inną treścią = niespójny upload → odrzucamy.
            Some(existing) if existing.as_slice() != payload.bytes.as_slice() => {
                map.remove(&payload.upload_id);
                return Err(ProtocolError::bad_request(
                    "conflicting bytes for chunk seq",
                ));
            }
            Some(_) => {}
            None => {
                entry.received_bytes += payload.bytes.len() as u64;
                if entry.received_bytes > MAX_UPLOAD_BYTES {
                    map.remove(&payload.upload_id);
                    return Err(ProtocolError::bad_request("upload exceeds size limit"));
                }
                entry.chunks[idx] = Some(payload.bytes.clone());
            }
        }

        let received_chunks = entry.chunks.iter().filter(|c| c.is_some()).count() as u32;
        let received_bytes = entry.received_bytes;

        // Komplet - sklejamy fragmenty po kolei i usuwamy wpis z akumulatora.
        let complete_bytes = if received_chunks == entry.total_chunks {
            let mut joined = Vec::with_capacity(entry.received_bytes as usize);
            for c in &entry.chunks {
                joined.extend_from_slice(c.as_ref().unwrap());
            }
            let meta = map.remove(&payload.upload_id).unwrap();
            Some((meta.name, meta.filename, joined))
        } else {
            None
        };
        (received_chunks, received_bytes, complete_bytes)
    };

    let dataset = if let Some((name, filename, bytes)) = complete_bytes {
        let ds =
            finalize_dataset_upload(&org.user_id, &payload.project_id, &name, &filename, &bytes)?;
        Some(to_dataset_summary(&ds))
    } else {
        None
    };

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DatasetUploadChunkResponse(
            tentaflow_protocol::MlStudioDatasetUploadChunkResponse {
                upload_id: payload.upload_id.clone(),
                received_chunks,
                received_bytes,
                dataset,
            },
        ),
    ))
}

// Staging accumulator for raw media uploads of recognition projects. Distinct
// from UPLOAD_ACCUM: on completion the reassembled file is WRITTEN TO DISK in the
// project staging dir (not turned into a dataset). The same DoS limits apply.
struct StageAccum {
    project_id: String,
    filename: String,
    total_chunks: u32,
    chunks: Vec<Option<Vec<u8>>>,
    received_bytes: u64,
    last_touch: std::time::Instant,
}

static STAGE_ACCUM: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, StageAccum>>,
> = std::sync::OnceLock::new();

fn stage_accum() -> &'static std::sync::Mutex<std::collections::HashMap<String, StageAccum>> {
    STAGE_ACCUM.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[handler(variant = "MlStudioRecogStageMediaRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_stage_media(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogStageMediaRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogStageMediaRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    if payload.total_chunks == 0 || payload.seq >= payload.total_chunks {
        return Err(ProtocolError::bad_request("invalid chunk seq/total"));
    }
    if payload.total_chunks > MAX_UPLOAD_CHUNKS {
        return Err(ProtocolError::bad_request("too many chunks"));
    }
    if payload.upload_id.trim().is_empty() || payload.upload_id.len() > 128 {
        return Err(ProtocolError::bad_request("invalid upload_id"));
    }

    let (received_chunks, received_bytes, complete) = {
        let mut map = stage_accum().lock().unwrap();

        let now = std::time::Instant::now();
        map.retain(|_, e| now.duration_since(e.last_touch) < UPLOAD_TTL);

        let other_bytes: u64 = map
            .iter()
            .filter(|(k, _)| *k != &payload.upload_id)
            .map(|(_, e)| e.received_bytes)
            .sum();
        if other_bytes + payload.bytes.len() as u64 > MAX_TOTAL_UPLOAD_BYTES {
            return Err(ProtocolError::bad_request(
                "server upload buffer full, retry later",
            ));
        }

        let entry = map
            .entry(payload.upload_id.clone())
            .or_insert_with(|| StageAccum {
                project_id: payload.project_id.clone(),
                filename: payload.filename.clone(),
                total_chunks: payload.total_chunks,
                chunks: (0..payload.total_chunks).map(|_| None).collect(),
                received_bytes: 0,
                last_touch: now,
            });

        if entry.project_id != payload.project_id
            || entry.filename != payload.filename
            || entry.total_chunks != payload.total_chunks
        {
            map.remove(&payload.upload_id);
            return Err(ProtocolError::bad_request(
                "chunk metadata mismatch for upload_id",
            ));
        }
        entry.last_touch = now;

        let idx = payload.seq as usize;
        match &entry.chunks[idx] {
            Some(existing) if existing.as_slice() != payload.bytes.as_slice() => {
                map.remove(&payload.upload_id);
                return Err(ProtocolError::bad_request(
                    "conflicting bytes for chunk seq",
                ));
            }
            Some(_) => {}
            None => {
                entry.received_bytes += payload.bytes.len() as u64;
                if entry.received_bytes > MAX_UPLOAD_BYTES {
                    map.remove(&payload.upload_id);
                    return Err(ProtocolError::bad_request("upload exceeds size limit"));
                }
                entry.chunks[idx] = Some(payload.bytes.clone());
            }
        }

        let received_chunks = entry.chunks.iter().filter(|c| c.is_some()).count() as u32;
        let received_bytes = entry.received_bytes;

        let complete = if received_chunks == entry.total_chunks {
            let mut joined = Vec::with_capacity(entry.received_bytes as usize);
            for c in &entry.chunks {
                joined.extend_from_slice(c.as_ref().unwrap());
            }
            let meta = map.remove(&payload.upload_id).unwrap();
            Some((meta.filename, joined))
        } else {
            None
        };
        (received_chunks, received_bytes, complete)
    };

    let staged = if let Some((filename, bytes)) = complete {
        build_recog_dataset::stage_file(&payload.project_id, &filename, &bytes)
            .map_err(|e| ProtocolError::internal(format!("stage file failed: {}", e)))?;
        true
    } else {
        false
    };

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogStageMediaResponse(
            tentaflow_protocol::MlStudioRecogStageMediaResponse {
                upload_id: payload.upload_id.clone(),
                received_chunks,
                received_bytes,
                staged,
            },
        ),
    ))
}

#[handler(variant = "MlStudioRecogBuildDatasetRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_build_dataset(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogBuildDatasetRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogBuildDatasetRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    let dataset_name = if payload.dataset_name.trim().is_empty() {
        "dataset".to_string()
    } else {
        payload.dataset_name.trim().to_string()
    };

    // Building decodes HEIC and runs ffmpeg per video - minutes of work for many
    // files - so it runs as an async background job. Return a build id immediately;
    // the UI polls progress via RecogBuildStatus. Server-side caps + a per-project
    // single-build guard live in `spawn_build`.
    match build_recog_dataset::spawn_build(
        payload.project_id.clone(),
        org.user_id.clone(),
        dataset_name,
        payload.fps,
        payload.source_dir.clone(),
    ) {
        Ok(build_id) => Ok(MessageBody::MlStudioBody(
            MlStudioPayload::RecogBuildDatasetResponse(
                tentaflow_protocol::MlStudioRecogBuildDatasetResponse {
                    build_id,
                    status: "running".to_string(),
                    error: None,
                },
            ),
        )),
        Err(e) => Ok(MessageBody::MlStudioBody(
            MlStudioPayload::RecogBuildDatasetResponse(
                tentaflow_protocol::MlStudioRecogBuildDatasetResponse {
                    build_id: String::new(),
                    status: "failed".to_string(),
                    error: Some(e.to_string()),
                },
            ),
        )),
    }
}

#[handler(variant = "MlStudioRecogBuildStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_build_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogBuildStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogBuildStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;

    let prog = build_recog_dataset::build_progress(&payload.build_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "build not found"))?;

    require_project_member(&org.user_id, &prog.project_id)?;

    // Resolve the registered dataset summary once the build succeeded.
    let dataset = match prog.dataset_id.as_deref() {
        Some(id) => repository::get_dataset(&org.user_id, id)
            .map_err(db_err)?
            .as_ref()
            .map(to_dataset_summary),
        None => None,
    };

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogBuildStatusResponse(
            tentaflow_protocol::MlStudioRecogBuildStatusResponse {
                build_id: payload.build_id.clone(),
                status: prog.status,
                files_total: prog.files_total,
                files_done: prog.files_done,
                frames_extracted: prog.frames_extracted,
                dataset,
                image_count: prog.image_count,
                category_count: prog.category_count,
                error: prog.error,
            },
        ),
    ))
}

#[handler(variant = "MlStudioDatasetsListRequest", since = (1, 0))]
/// Read-only; `list_datasets` enforces membership in the repository.
#[policy(UserSession)]
#[observed]
pub fn ml_studio_datasets_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DatasetsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDatasetsListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let datasets = repository::list_datasets(&org.user_id, &payload.project_id)
        .map_err(|e| {
            if e.to_string().contains("not a member") {
                ProtocolError::new(ProtocolErrorCode::NotFound, "project not found")
            } else {
                db_err(e)
            }
        })?
        .iter()
        .map(|(dataset, digest)| tentaflow_protocol::DatasetSummary {
            content_digest: digest.clone().unwrap_or_default(),
            ..to_dataset_summary(dataset)
        })
        .collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DatasetsListResponse(tentaflow_protocol::MlStudioDatasetsListResponse {
            datasets,
        }),
    ))
}

#[handler(variant = "MlStudioDatasetProfileRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_dataset_profile(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DatasetProfileRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDatasetProfileRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;

    let table = column_profile(&dataset)
        .map_err(|e| ProtocolError::internal(format!("stored profile is corrupt: {}", e)))?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DatasetProfileResponse(
            tentaflow_protocol::MlStudioDatasetProfileResponse {
                dataset: to_dataset_summary(&dataset),
                profile: to_protocol_profile(table),
            },
        ),
    ))
}

/// Zwraca WIERSZE datasetu (surowe linie JSONL) do podglądu/edycji w GUI. Generyczne
/// - działa dla {question,answer}, {prompt,chosen,rejected} i innych kształtów.
#[handler(variant = "MlStudioDatasetRowsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_dataset_rows(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DatasetRowsRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDatasetRowsRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;
    // Dataset w trakcie generacji / nowo utworzony (row_count==0) nie ma jeszcze
    // raw_data - to NIE błąd, zwracamy 0 wierszy + pochodzenie (meta). Ale realny
    // błąd DB dla NIEPUSTEGO datasetu MUSI się wypropagować - inaczej GUI dostałoby
    // fałszywie pusty wynik i późniejszy zapis nadpisałby prawdziwe dane pustką.
    let raw = match repository::get_dataset_raw(&org.user_id, &payload.dataset_id) {
        Ok(r) => r,
        Err(_) if dataset.row_count == 0 => Vec::new(),
        Err(e) => return Err(db_err(e)),
    };
    let text = String::from_utf8_lossy(&raw);
    let all: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let total = all.len() as u32;
    let rows = match payload.limit {
        Some(n) if n > 0 => all.into_iter().take(n as usize).collect(),
        _ => all,
    };
    // Pochodzenie (distill_meta) + status generacji (pending) z profile_json - do GUI.
    let profile = serde_json::from_str::<serde_json::Value>(&dataset.profile_json).ok();
    let meta = profile
        .as_ref()
        .and_then(|p| p.get("distill_meta").cloned())
        .filter(|m| !m.is_null())
        .map(|m| m.to_string());
    let pending = profile
        .as_ref()
        .and_then(|p| p.get("distill_status").and_then(|v| v.as_str()))
        .map_or(false, |s| s == "pending");
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DatasetRowsResponse(tentaflow_protocol::MlStudioDatasetRowsResponse {
            dataset_id: payload.dataset_id.clone(),
            kind: dataset.kind,
            total,
            rows,
            meta,
            pending,
        }),
    ))
}

/// Nadpisuje zawartość datasetu ręcznie edytowanymi wierszami (JSONL). Waliduje, że
/// każdy wiersz to poprawny obiekt JSON. Wymaga roli edytora projektu.
#[handler(variant = "MlStudioDatasetRowsSaveRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_dataset_rows_save(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DatasetRowsSaveRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDatasetRowsSaveRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;
    require_project_editor(&org.user_id, &dataset.project_id)?;

    // GUARD: dataset w trakcie generacji (distill_status=pending) NIE może być
    // edytowany - zapis oznaczyłby pending jako completed i kolidował z tłem
    // dopisującym wygenerowane pary. Edycja dopiero po zakończeniu generacji.
    let is_pending = serde_json::from_str::<serde_json::Value>(&dataset.profile_json)
        .ok()
        .and_then(|p| {
            p.get("distill_status")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .map_or(false, |s| s == "pending");
    if is_pending {
        return Err(ProtocolError::bad_request(
            "dataset jest w trakcie generacji - edycja możliwa po zakończeniu",
        ));
    }

    // Każdy wiersz musi być poprawnym obiektem JSON - raw_data trzymamy jako JSONL.
    let mut clean: Vec<String> = Vec::with_capacity(payload.rows.len());
    for (i, r) in payload.rows.iter().enumerate() {
        let t = r.trim();
        if t.is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(t).map_err(|e| {
            ProtocolError::bad_request(format!("wiersz {} nie jest poprawnym JSON: {}", i + 1, e))
        })?;
        if !v.is_object() {
            return Err(ProtocolError::bad_request(format!(
                "wiersz {} nie jest obiektem JSON",
                i + 1
            )));
        }
        clean.push(t.to_string());
    }
    let row_count = clean.len() as u64;
    let mut jsonl = clean.join("\n");
    if !jsonl.is_empty() {
        jsonl.push('\n');
    }
    repository::update_dataset_data(
        &org.user_id,
        &payload.dataset_id,
        row_count,
        jsonl.as_bytes(),
    )
    .map_err(db_err)?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DatasetRowsSaveResponse(
            tentaflow_protocol::MlStudioDatasetRowsSaveResponse {
                dataset_id: payload.dataset_id.clone(),
                row_count: row_count as u32,
            },
        ),
    ))
}

fn autogluon_service(
    ctx: &HandlerContext,
) -> Result<services_repo::services::ServiceRow, ProtocolError> {
    let conn = ctx
        .state
        .db
        .read()
        .map_err(|_| ProtocolError::internal("db read"))?;
    services_repo::services::list_by_category(&conn, "training", Some("autogluon-training"))
        .map_err(db_err)?
        .into_iter()
        .next()
        .ok_or_else(|| {
            ProtocolError::bad_request(
                "Silnik AutoGluon niedostępny - uruchom serwis „AutoGluon (Tabular AutoML)” w Serwisach",
            )
        })
}

#[handler(variant = "MlStudioTabularTrainRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_tabular_train(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::TabularTrainRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioTabularTrainRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    let task = Task::from_slug(&payload.task).ok_or_else(|| {
        ProtocolError::bad_request("task must be 'classification' or 'regression'")
    })?;

    let raw = repository::get_dataset_raw(&org.user_id, &payload.dataset_id)
        .map_err(|e| ProtocolError::bad_request(format!("dataset unavailable: {}", e)))?;
    // parse_table selects its parser by file extension; the dataset's stored
    // `kind` ("csv"/"xlsx") is the original format, so reuse it as the suffix.
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;
    let ext = if dataset.kind == "xlsx" {
        "xlsx"
    } else {
        "csv"
    };
    let filename = format!("{}.{}", payload.dataset_id, ext);

    // Wybór silnika per request. None/""/"rust" → wbudowany silnik Rust
    // (domyślny, kompatybilny wstecz); "autogluon" → zewnętrzny serwis HTTP.
    // Każda ścieżka produkuje wspólny `TrainOutcome`, więc zapis i odpowiedź są
    // współdzielone poniżej.
    let engine = payload.engine.as_deref().unwrap_or("").to_lowercase();
    let family=match engine.as_str(){
        ""|"rust"=>"rust",
        "autogluon"=>"autogluon",
        _=>return Err(ProtocolError::bad_request("nieznany silnik"))
    };
    // The service names its version before the task is recorded under it. It gets no data yet.
    let receiver = (family == "autogluon")
        .then(|| autogluon_service(ctx))
        .transpose()?
        .map(|service| Receiver::connect(&service));
    let reported = match &receiver {
        Some(Ok(receiver)) => Some(receiver.version()),
        _ => None,
    };
    let training=Training::begin(ctx,&payload.project_id,&dataset,&raw,family,task.slug(),None,None,reported)?;
    let (outcome, engine_used) = match receiver {
        None => {
            let (headers, rows) = profile::parse_table(&raw, &filename)
                .map_err(|e| ProtocolError::bad_request(format!("parsing failed: {}", e)))?;
            let outcome = train_tabular::train_tabular(
                &training,
                &headers,
                &rows,
                &payload.target_column,
                task,
            )
            .map_err(|e| ProtocolError::bad_request(format!("training failed: {}", e)))?;
            (outcome, "rust")
        }
        Some(receiver) => {
            let problem =
                |e: anyhow::Error| ProtocolError::bad_request(format!("training failed: {}", e));
            let outcome = receiver.and_then(|receiver| {
                receiver.train(&training, &raw, &filename, &payload.target_column, task)
            });
            match outcome {
                Ok(outcome) => (outcome, "autogluon"),
                Err(Failure::Refused(rule)) => return Err(training.refuse(rule).into()),
                Err(Failure::Failed(e)) => return Err(problem(e)),
                Err(Failure::Lost(e)) => {
                    training.lose()?;
                    return Err(problem(e));
                }
            }
        }
    };

    let best = outcome
        .leaderboard
        .first()
        .ok_or_else(|| ProtocolError::internal("training produced no models"))?;

    let config_json = serde_json::json!({
        "target": outcome.target_column,
        "task": outcome.task.slug(),
        "engine": engine_used,
        "feature_count": outcome.feature_names.len(),
        "train_rows": outcome.train_rows,
        "holdout_rows": outcome.holdout_rows,
        "class_labels": outcome.class_labels,
    })
    .to_string();
    let metrics_json = serde_json::json!({
        "model_name": best.model_name,
        // The run id is the task of the training; this names the winner's operation in it.
        "operation_id": best.operation_id,
        "accuracy": best.accuracy,
        "f1_macro": best.f1_macro,
        "rmse": best.rmse,
        "r2": best.r2,
        "train_secs": best.train_secs,
    })
    .to_string();

    let history: Vec<(i64, String, f64)> = outcome
        .best_loss_curve
        .iter()
        .enumerate()
        .map(|(step, loss)| (step as i64, "train_loss".to_string(), *loss))
        .collect();

    // The last model learned after the last consent.
    still_cleared(&ctx.state.db, &training.id)?;
    let (run_id, best_model_id) = repository::record_training_result(
        training.id.clone(),
        &payload.project_id,
        &best.model_name,
        &best.framework,
        &config_json,
        &metrics_json,
        &history,
        &payload.dataset_id,
    )
    .map_err(db_err)?;

    training.complete()?;
    trained::finished(&ctx.state.db, &run_id);
    let leaderboard = outcome
        .leaderboard
        .iter()
        .map(|e| tentaflow_protocol::MlStudioTabularLeaderboardEntry {
            model_name: e.model_name.clone(),
            framework: e.framework.clone(),
            accuracy: e.accuracy,
            f1_macro: e.f1_macro,
            rmse: e.rmse,
            r2: e.r2,
            train_secs: e.train_secs,
        })
        .collect();

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::TabularTrainResponse(tentaflow_protocol::MlStudioTabularTrainResponse {
            run_id,
            best_model_id,
            best_model_name: outcome.best_model_name,
            task: outcome.task.slug().to_string(),
            target_column: outcome.target_column,
            train_rows: outcome.train_rows as u64,
            holdout_rows: outcome.holdout_rows as u64,
            leaderboard,
        }),
    ))
}

fn to_grants(
    ctx: &HandlerContext,
    grants: Vec<ResourceGrant>,
) -> Vec<tentaflow_protocol::MlStudioResourceGrant> {
    let mut people: Vec<String> = grants
        .iter()
        .flat_map(|g| {
            let subject = (g.subject_kind == "user").then(|| g.subject_id.clone());
            subject.into_iter().chain([g.granted_by.clone()])
        })
        .collect();
    people.sort();
    people.dedup();
    let people = repository::resolve_display_names(&people);
    grants
        .into_iter()
        .map(|g| {
            let subject_name = match g.subject_kind.as_str() {
                "user" => people.get(&g.subject_id).cloned(),
                "group" => {
                    crate::db::repository::get_group_name_by_id(&ctx.state.db, &g.subject_id)
                        .ok()
                        .flatten()
                }
                _ => g.project_name.clone(),
            };
            let granted_by_name = people.get(&g.granted_by).cloned();
            to_grant(g, subject_name, granted_by_name)
        })
        .collect()
}

fn to_grant(
    g: ResourceGrant,
    subject_name: Option<String>,
    granted_by_name: Option<String>,
) -> tentaflow_protocol::MlStudioResourceGrant {
    tentaflow_protocol::MlStudioResourceGrant {
        subject_name,
        granted_by_name,
        grant_id: g.grant_id,
        subject_kind: g.subject_kind,
        subject_id: g.subject_id,
        node_id: g.node_id,
        resource_kind: g.resource_kind,
        resource_ref: g.resource_ref,
        quota: g.quota,
        granted_by: g.granted_by,
        created_at: g.created_at,
    }
}

/// Writes in the audit log that a grant on a node's resource was given or, for
/// `revoked`, taken away.
fn log_grant(
    ctx: &HandlerContext,
    grant: &crate::ml_studio::models::ResourceGrant,
    revoked: bool,
) -> Result<(), ProtocolError> {
    let what = format!(
        "{} {} {}",
        grant.resource_kind, grant.resource_ref, grant.quota
    );
    let what = what.trim();
    let (from, to) = if revoked {
        (Some(what), None)
    } else {
        (None, Some(what))
    };
    let subject = (grant.subject_kind.as_str(), grant.subject_id.as_str());
    let about = format!("node:{}", grant.node_id);
    log_right(ctx, "ml_studio.grant", &about, subject, from, to)
}

#[handler(variant = "MlStudioResourceGrantCreateRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn ml_studio_resource_grant_create(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ResourceGrantCreateRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioResourceGrantCreateRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let grant = repository::create_grant(
        &payload.subject_kind,
        &payload.subject_id,
        &payload.node_id,
        &payload.resource_kind,
        &payload.resource_ref,
        &payload.quota,
        &org.user_id,
    )
    .map_err(|e| ProtocolError::bad_request(format!("create grant failed: {}", e)))?;
    log_grant(ctx, &grant, false)?;
    let grant = to_grants(ctx, vec![grant]).remove(0);
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ResourceGrantCreateResponse(
            tentaflow_protocol::MlStudioResourceGrantCreateResponse { grant },
        ),
    ))
}

#[handler(variant = "MlStudioResourceGrantsListRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn ml_studio_resource_grants_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_write(ctx)?;
    match req {
        MessageBody::MlStudioBody(MlStudioPayload::ResourceGrantsListRequest(_)) => {}
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioResourceGrantsListRequest",
            ))
        }
    }
    let grants = to_grants(ctx, repository::list_grants().map_err(db_err)?);
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ResourceGrantsListResponse(
            tentaflow_protocol::MlStudioResourceGrantsListResponse { grants },
        ),
    ))
}

#[handler(variant = "MlStudioResourceGrantRevokeRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn ml_studio_resource_grant_revoke(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    require_write(ctx)?;
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ResourceGrantRevokeRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioResourceGrantRevokeRequest",
            ))
        }
    };
    let grant = repository::list_grants()
        .map_err(db_err)?
        .into_iter()
        .find(|grant| grant.grant_id == payload.grant_id);
    let revoked = repository::revoke_grant(&payload.grant_id).map_err(db_err)?;
    if let Some(grant) = grant.filter(|_| revoked) {
        log_grant(ctx, &grant, true)?;
    }
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ResourceGrantRevokeResponse(
            tentaflow_protocol::MlStudioResourceGrantRevokeResponse {
                grant_id: payload.grant_id.clone(),
                revoked,
            },
        ),
    ))
}

#[handler(variant = "MlStudioProjectResourcesRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_resources(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectResourcesRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectResourcesRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    // A project member (any role) may see the resources allocated to the
    // project. Non-members are rejected - membership is the access boundary.
    if repository::member_role(&payload.project_id, &org.user_id)
        .map_err(db_err)?
        .is_none()
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::NotFound,
            "project not found",
        ));
    }
    let grants = to_grants(
        ctx,
        repository::list_grants_for_project(&payload.project_id).map_err(db_err)?,
    );
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectResourcesResponse(
            tentaflow_protocol::MlStudioProjectResourcesResponse { grants },
        ),
    ))
}

fn to_training_run(r: TrainingRunSummary) -> tentaflow_protocol::MlStudioTrainingRunSummary {
    tentaflow_protocol::MlStudioTrainingRunSummary {
        run_id: r.run_id,
        model_id: r.model_id,
        status: r.status,
        config_json: r.config_json,
        started_at: r.started_at,
        finished_at: r.finished_at,
        model_name: r.model_name,
        dataset_name: r.dataset_name,
    }
}

fn to_model(m: ModelSummary) -> tentaflow_protocol::MlStudioModelSummary {
    tentaflow_protocol::MlStudioModelSummary {
        model_id: m.model_id,
        name: m.name,
        framework: m.framework,
        base_model: m.base_model,
        status: m.status,
        metrics_json: m.metrics_json,
        created_at: m.created_at,
    }
}

#[handler(variant = "MlStudioTrainingRunsListRequest", since = (1, 0))]
/// Read-only; guarded by `require_project_member`.
#[policy(UserSession)]
#[observed]
pub fn ml_studio_training_runs_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::TrainingRunsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioTrainingRunsListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let runs = repository::list_training_runs(&payload.project_id)
        .map_err(db_err)?
        .into_iter()
        .map(to_training_run)
        .collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::TrainingRunsListResponse(
            tentaflow_protocol::MlStudioTrainingRunsListResponse { runs },
        ),
    ))
}

#[handler(variant = "MlStudioJobsOverviewRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_jobs_overview(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    match req {
        MessageBody::MlStudioBody(MlStudioPayload::JobsOverviewRequest(_)) => {}
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioJobsOverviewRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let rows = repository::list_active_runs_for_user(&org.user_id).map_err(db_err)?;

    let mut jobs = Vec::with_capacity(rows.len());
    for r in rows {
        // kind/variant z config_json runu (tolerancyjnie - brak = "").
        let cfg = serde_json::from_str::<serde_json::Value>(&r.config_json).ok();
        let kind = cfg
            .as_ref()
            .and_then(|c| c.get("kind")?.as_str().map(String::from))
            .unwrap_or_default();
        let variant = cfg
            .as_ref()
            .and_then(|c| c.get("variant")?.as_str().map(String::from))
            .unwrap_or_default();

        // Live-view z serwisu treningowego (tylko lokalne joby mają wpis; brak =
        // defaulty). total_epochs bierzemy z serwisu, a gdy 0 - z config_json.
        let lv = crate::ml_studio::live_view::fetch_local_live_view(&r.run_id).await;
        let total_epochs = if lv.total_epochs > 0 {
            lv.total_epochs
        } else {
            generic_total_epochs(&r.config_json)
        };

        jobs.push(tentaflow_protocol::TrainingJobInfo {
            run_id: r.run_id,
            project_id: r.project_id,
            project_name: r.project_name,
            kind,
            variant,
            status: r.status,
            epoch: lv.epoch,
            total_epochs,
            eta_s: lv.eta_s,
            elapsed_s: lv.elapsed_s,
            gpu_mem_mb: lv.gpu_mem_mb,
            stage: lv.stage,
            started_at: r.started_at.unwrap_or_default(),
        });
    }

    let gpu = tokio::task::spawn_blocking(crate::ml_studio::live_view::gpu_stats)
        .await
        .unwrap_or_else(|_| tentaflow_protocol::GpuStats {
            name: String::new(),
            mem_used_mb: 0,
            mem_total_mb: 0,
            util_pct: 0,
        });

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::JobsOverviewResponse(tentaflow_protocol::MlStudioJobsOverviewResponse {
            jobs,
            gpu,
        }),
    ))
}

/// Rekoncyliacja statusu inferencji przy ODCZYCIE. `inference_status` w metrykach
/// to snapshot z chwili deployu, a serwis żyje asynchronicznie (późny fail przy
/// wolnym loadzie, restart, usunięcie). Dla deployu LOKALNEGO nadpisujemy status
/// ŻYWYM stanem serwisu (match po sparsowanym `gguf_path`), żeby UI nie kierował
/// chatu do modelu, który nigdy nie wstał albo padł po deployu. Deploy ZDALNY
/// (inny węzeł) zostawiamy ze snapshotem - jego serwis nie żyje w naszym rejestrze.
fn reconcile_local_inference_status(
    ctx: &HandlerContext,
    models: Vec<ModelSummary>,
) -> Vec<ModelSummary> {
    use crate::services_repo::services::ServiceStatus;
    let local_node = ctx.state.local_node_id.to_string();
    let live: std::collections::HashMap<String, &'static str> = ctx
        .state
        .db
        .read()
        .ok()
        .and_then(|conn| crate::services_repo::services::list_all(&conn).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.engine_id == "llama-cpp" || r.engine_id == "mlx")
        .filter_map(|r| {
            let mf = serde_json::from_str::<serde_json::Value>(&r.config_json)
                .ok()?
                .get("model_file")?
                .as_str()?
                .to_string();
            let s = match r.status {
                ServiceStatus::Running => "deployed",
                ServiceStatus::Deploying | ServiceStatus::Starting => "deploying",
                _ => "failed",
            };
            Some((mf, s))
        })
        .collect();

    models
        .into_iter()
        .map(|mut m| {
            let Ok(mut metrics) = serde_json::from_str::<serde_json::Value>(&m.metrics_json) else {
                return m;
            };
            let Some(obj) = metrics.as_object_mut() else {
                return m;
            };
            // Tylko modele KIEDYŚ deployowane (mają linkage) i LOKALNIE.
            if !obj.contains_key("inference_model_name") {
                return m;
            }
            let node = obj
                .get("inference_node")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !node.is_empty() && node != local_node {
                return m;
            }
            // Match po RZECZYWISTEJ ścieżce serwowanej (`inference_model_file` z
            // deployu; fallback `gguf_path` dla starszych metryk). Bez tego deploy
            // lokalny artefaktu przeniesionego ze zdalnego węzła (gguf_path=zdalna
            // ścieżka) byłby błędnie oznaczany jako failed. Brak żywego serwisu =
            // serwis padł/usunięty → failed.
            let real = obj
                .get("inference_model_file")
                .and_then(|v| v.as_str())
                .or_else(|| obj.get("gguf_path").and_then(|v| v.as_str()))
                .and_then(|g| live.get(g).copied())
                .unwrap_or("failed");
            obj.insert("inference_status".to_string(), serde_json::json!(real));
            m.metrics_json = metrics.to_string();
            m
        })
        .collect()
}

#[handler(variant = "MlStudioModelsListRequest", since = (1, 0))]
/// Read-only; guarded by `require_project_member`.
#[policy(UserSession)]
#[observed]
pub fn ml_studio_models_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ModelsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioModelsListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let models = repository::list_models(&payload.project_id).map_err(db_err)?;
    let models = reconcile_local_inference_status(ctx, models)
        .into_iter()
        .map(to_model)
        .collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ModelsListResponse(tentaflow_protocol::MlStudioModelsListResponse {
            models,
        }),
    ))
}

#[handler(variant = "MlStudioProjectGrantsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_grants_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectGrantsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectGrantsListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    let grants = to_grants(
        ctx,
        repository::list_grants_for_project(&payload.project_id).map_err(db_err)?,
    );
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectGrantsListResponse(
            tentaflow_protocol::MlStudioProjectGrantsListResponse { grants },
        ),
    ))
}

#[handler(variant = "MlStudioFtTrainStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_ft_train_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::FtTrainStartRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioFtTrainStartRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    // Cele FT: SFT/DPO/KD. KD wymaga modelu-nauczyciela.
    if !matches!(payload.objective.as_str(), "sft" | "dpo" | "kd") {
        return Err(ProtocolError::bad_request(
            "objective must be 'sft', 'dpo' or 'kd'",
        ));
    }
    if payload.objective == "kd"
        && payload
            .teacher_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        return Err(ProtocolError::bad_request(
            "objective 'kd' wymaga teacher_model",
        ));
    }

    // Węzeł docelowy (mesh): pusty/local → trening lokalny; inny → zlecenie na B.
    let local_node = ctx.state.local_node_id.to_string();
    let target_node = payload
        .target_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != local_node)
        .map(str::to_string);

    // Multi-rig (dist.nnodes>1): ten węzeł współliczy jako rank 1, a prowadzi `target_node`.
    let multi_rig =
        target_node.is_some() && payload.dist.as_ref().is_some_and(|dist| dist.nnodes > 1);

    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;

    // This node's own service says who it is before anything is recorded or handed over.
    let connected = if target_node.is_none() || multi_rig {
        let row = trainer::find(&ctx.state.db, train_llm::ENGINE)
            .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
        Some(train_llm::connect(row).await)
    } else {
        None
    };

    // Konfiguracja runu zapisana w `training_runs.config_json` - niesie pełny
    // opis treningu (do wglądu w UI).
    let hp = &payload.hyperparams;
    let config_json = serde_json::json!({
        "base_model": payload.base_model,
        "method": payload.method,
        "objective": payload.objective,
        "teacher_model": payload.teacher_model,
        "dataset_id": payload.dataset_id,
        "merge_adapter": payload.merge_adapter,
        "node_id": target_node.clone().unwrap_or_else(|| local_node.clone()),
        "num_gpus": payload.num_gpus,
        "multi_rig": multi_rig,
        "hyperparams": {
            "learning_rate": hp.learning_rate,
            "batch_size": hp.batch_size,
            "grad_accum_steps": hp.grad_accum_steps,
            "epochs": hp.epochs,
            "lora_r": hp.lora_r,
            "lora_alpha": hp.lora_alpha,
            "lora_dropout": hp.lora_dropout,
            "max_seq_len": hp.max_seq_len,
        },
    })
    .to_string();

    let training=Training::launch(ctx,&payload.project_id,&payload.dataset_id,&config_json,"llm",
        &payload.base_model,if payload.objective=="kd"{payload.teacher_model.as_deref()}else{None},target_node.as_deref()).await?;
    let training = if multi_rig { training.join()? } else { training };
    let run_id=training.id.clone();
    let service = match connected.transpose() {
        Ok(service) => service,
        Err(Failure::Refused(rule)) => return Err(training.refuse(rule).into()),
        Err(failure) => {
            let reason = format!("{:#}", failure.into_error());
            repository::set_training_run_error(&run_id, &reason).map_err(db_err)?;
            return Err(ProtocolError::bad_request(reason));
        }
    };
    let mut spec = train_llm::Spec {
        origin: training
            .origin
            .clone()
            .ok_or_else(|| ProtocolError::internal("training origin missing"))?,
        dataset_kind: dataset.kind,
        method: payload.method.clone(),
        objective: payload.objective.clone(),
        hyperparams: train_llm::hyperparams(hp),
        merge_adapter: payload.merge_adapter,
        num_gpus: payload.num_gpus,
        dist: None,
        output_dir: format!("ml_studio/{}/{}", payload.project_id, run_id),
    };
    match target_node {
        None => {
            // Trening LOKALNY - task w tle, z multi-GPU wg num_gpus.
            train_llm::spawn_ft_training(
                ctx.state.db.clone(),
                run_id.clone(),
                payload.project_id.clone(),
                org.user_id.clone(),
                payload.dataset_id.clone(),
                service.ok_or_else(|| ProtocolError::internal("training service missing"))?,
                spec,
            );
            training.scheduled();
            Ok(MessageBody::MlStudioBody(
                MlStudioPayload::FtTrainStartResponse(
                    tentaflow_protocol::MlStudioFtTrainStartResponse {
                        run_id,
                        status: "running".to_string(),
                    },
                ),
            ))
        }
        Some(target) => {
            // Trening ZDALNY (mesh): dataset → blob hash → spec → transfer → MlTrainStart.
            let raw =
                checked_bytes(&org.user_id,&payload.dataset_id,&run_id)?;
            if raw.is_empty() {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request("dataset pusty"));
            }
            // Multi-rig (dist.nnodes>1): A = orkiestrator + worker rank-1, B = master
            // rank-0. master_addr = LAN-IP B z rejestru mesh (mDNS) - „mamy IP, bo po
            // nich się łączymy". Pojedynczy węzeł (dist None/nnodes<=1) → B trenuje sam.
            let nnodes = payload.dist.as_ref().map(|d| d.nnodes).unwrap_or(1);
            let master_port = payload
                .dist
                .as_ref()
                .map(|d| d.master_port)
                .filter(|p| *p >= 1024)
                .unwrap_or(29500);
            let (dist_json, a_dist_opt) = if multi_rig {
                let b_ip = ctx
                    .state
                    .mesh_peer_store
                    .get(&target)
                    .and_then(|p| pick_lan_ipv4(&p.addresses))
                    .ok_or_else(|| {
                        let _ = repository::update_training_run_status(&run_id, "failed");
                        ProtocolError::bad_request(format!(
                            "multi-rig: brak adresu LAN noda {} w rejestrze mesh",
                            target
                        ))
                    })?;
                // rdzv_id WSPÓLNY dla wszystkich węzłów (run_id) - inaczej każdy
                // węzeł utworzyłby osobną grupę rendezvous i nigdy by się nie spiął.
                let b = serde_json::json!({
                    "nnodes": nnodes, "node_rank": 0, "master_addr": b_ip,
                    "master_port": master_port, "rdzv_id": run_id,
                });
                let a = serde_json::json!({
                    "nnodes": nnodes, "node_rank": 1, "master_addr": b_ip,
                    "master_port": master_port, "rdzv_id": run_id,
                });
                (Some(b), Some(a))
            } else {
                (None, None)
            };
            spec.dist = dist_json;

            let iroh = ctx.state.quic_mesh.clone().ok_or_else(|| {
                ProtocolError::internal("mesh transport not available on this node")
            })?;
            // Fail-closed: brak mesh_security = nie potrafimy zweryfikować zaufania,
            // więc NIE wolno wysłać datasetu ani zlecić treningu nieznanemu peerowi.
            let security = ctx.state.mesh_security.as_ref().ok_or_else(|| {
                let _ = repository::update_training_run_status(&run_id, "failed");
                ProtocolError::internal(
                    "mesh security niedostępny - nie można zweryfikować zaufania peera",
                )
            })?;
            if !security.is_trusted(&target) {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(format!(
                    "peer {} is not trusted",
                    target
                )));
            }
            let zip_bytes =
                crate::ml_studio::train_recognition::zip_single_file("dataset.bin", &raw).map_err(
                    |e| {
                        let _ = repository::update_training_run_status(&run_id, "failed");
                        ProtocolError::internal(format!("zip datasetu: {}", e))
                    },
                )?;
            let _ = repository::update_training_run_status(&run_id, "syncing");
            // Multi-rig: A dołącza jako worker rank-1 (lokalne GPU) do rendezvous
            // hostowanego przez B (rank-0). Model zapisuje rank-0 (na B); tu tylko
            // współliczymy gradienty. Dataset A czyta lokalnie (B dostał przez mesh).
            // Its share comes first: whoever follows the run counts on finding it.
            if let (Some(dist), Some(service)) = (a_dist_opt, service) {
                train_llm::spawn_ft_local_worker(
                    ctx.state.db.clone(),
                    run_id.clone(),
                    org.user_id.clone(),
                    payload.dataset_id.clone(),
                    service,
                    train_llm::Spec {
                        merge_adapter: false,
                        num_gpus: None,
                        dist: Some(dist),
                        output_dir: format!("ml_studio/worker/{run_id}"),
                        ..spec.clone()
                    },
                );
            }
            train_llm::spawn_ft_remote(
                ctx.state.db.clone(),
                (iroh, target),
                run_id.clone(),
                payload.project_id.clone(),
                zip_bytes,
                spec,
                multi_rig,
            );
            training.scheduled();
            Ok(MessageBody::MlStudioBody(
                MlStudioPayload::FtTrainStartResponse(
                    tentaflow_protocol::MlStudioFtTrainStartResponse {
                        run_id,
                        status: "syncing".to_string(),
                    },
                ),
            ))
        }
    }
}

#[handler(variant = "MlStudioDistillGenerateRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_distill_generate(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DistillGenerateRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDistillGenerateRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id).map_err(db_err)?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    if payload.teacher_model.trim().is_empty() {
        return Err(ProtocolError::bad_request("teacher_model jest wymagany"));
    }
    let named = [&payload.question_model, &payload.rejected_model];
    let named = named.into_iter().flatten().filter(|model| !model.trim().is_empty());
    for model in std::iter::once(&payload.teacher_model).chain(named) {
        super::model_rights::require_model(ctx, model.trim())?;
    }

    require_project_org(org, &payload.project_id)?;
    if payload.question_source == "import" {
        let source = repository::get_dataset(&org.user_id, payload.source_dataset_id.as_deref().unwrap_or(""))
            .map_err(db_err)?.ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound,"dataset not found"))?;
        require_project_org(org, &source.project_id)?;
        require_project_member(&org.user_id, &source.project_id)?;
    }
    let dataset_id = crate::ml_studio::distill::spawn_distill_generation(
        ctx.state.router.clone(),
        ctx.state.local_node_id.to_string(),
        crate::auth::acl::UserContext::new(&org.user_id, "user").with_org(&org.org_id),
        payload.clone(),
    )
    .map_err(|e| ProtocolError::internal(e.to_string()))?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DistillGenerateResponse(
            tentaflow_protocol::MlStudioDistillGenerateResponse {
                dataset_id,
                status: "generating".to_string(),
            },
        ),
    ))
}

#[handler(variant = "MlStudioDistillGenerateStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_distill_generate_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::DistillGenerateStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioDistillGenerateStatusRequest",
            ))
        }
    };
    // Autoryzacja: postep widoczny TYLKO dla usera z dostepem do datasetu.
    // get_dataset jest auth-scoped (None gdy user nie jest czlonkiem projektu) -
    // bez tego dowolny user moglby pollowac status cudzego datasetu po id.
    let org = require_read(ctx)?;
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::not_found("dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;
    let resp = match crate::ml_studio::distill::distill_status(&payload.dataset_id) {
        Some(p) => tentaflow_protocol::MlStudioDistillGenerateStatusResponse {
            status: p.status,
            total: p.total,
            done: p.done,
            error: p.error,
            samples: p.samples,
        },
        None => tentaflow_protocol::MlStudioDistillGenerateStatusResponse {
            status: "unknown".to_string(),
            total: 0,
            done: 0,
            error: None,
            samples: Vec::new(),
        },
    };
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::DistillGenerateStatusResponse(resp),
    ))
}

#[handler(variant = "MlStudioFtTrainStatusRequest", since = (1, 0))]
/// Guarded by `require_project_member` on the run's project. It asks no trainer:
/// a run is followed by a task of its own, however many viewers it has. The poll
/// only writes what this node already knows (the phase of a dataset transfer, a
/// run of this node orphaned by a restart), never anything from the request.
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_ft_train_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::FtTrainStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioFtTrainStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let mut run = repository::get_training_run(&payload.run_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "run not found"))?;
    require_project_member(&org.user_id, &run.project_id)?;

    // Faza transferu datasetu przez mesh (trening zdalny) - pasek B/s.
    if let Some(sp) = crate::ml_studio::train_recognition::recog_sync_progress(&payload.run_id) {
        match sp.phase.as_str() {
            "error" => {
                let _ = repository::update_training_run_status(&payload.run_id, "failed");
                crate::ml_studio::train_recognition::clear_recog_sync(&payload.run_id);
                return Ok(MessageBody::MlStudioBody(
                    MlStudioPayload::FtTrainStatusResponse(
                        tentaflow_protocol::MlStudioFtTrainStatusResponse {
                            run_id: payload.run_id.clone(),
                            status: "failed".to_string(),
                            step: 0,
                            total_steps: 0,
                            train_loss: None,
                            eval_loss: None,
                            error: sp.error.clone(),
                            loss_curve: Vec::new(),
                            sync_phase: Some("error".to_string()),
                            sync_bytes_sent: sp.bytes_sent,
                            sync_bytes_total: sp.bytes_total,
                            sync_rate_bps: 0,
                        },
                    ),
                ));
            }
            "training" => {
                if run.status != "running" {
                    let _ = repository::update_training_run_status(&payload.run_id, "running");
                    run.status = "running".to_string();
                }
                crate::ml_studio::train_recognition::clear_recog_sync(&payload.run_id);
            }
            _ => {
                return Ok(MessageBody::MlStudioBody(
                    MlStudioPayload::FtTrainStatusResponse(
                        tentaflow_protocol::MlStudioFtTrainStatusResponse {
                            run_id: payload.run_id.clone(),
                            status: "syncing".to_string(),
                            step: 0,
                            total_steps: 0,
                            train_loss: None,
                            eval_loss: None,
                            error: None,
                            loss_curve: Vec::new(),
                            sync_phase: Some(sp.phase.clone()),
                            sync_bytes_sent: sp.bytes_sent,
                            sync_bytes_total: sp.bytes_total,
                            sync_rate_bps: sp.rate_bps,
                        },
                    ),
                ));
            }
        }
    }

    // The task that follows a run writes its progress and its end, also for a run on another node
    // (`train_llm::conclude`). Only a run of this node that lost that task with a restart is closed here.
    let local_node = ctx.state.local_node_id.to_string();
    let run_node = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("node_id")?.as_str().map(String::from));
    reconcile_orphan_local_run(&mut run, run_node.as_deref(), &local_node);

    let progress = repository::training_progress(&payload.run_id).map_err(db_err)?;
    let loss_curve: Vec<tentaflow_protocol::MlStudioLossPoint> = progress
        .curve
        .iter()
        .map(
            |(step, train, eval)| tentaflow_protocol::MlStudioLossPoint {
                step: (*step).max(0) as u64,
                train_loss: *train,
                eval_loss: *eval,
            },
        )
        .collect();

    let last = loss_curve.last();
    let train_loss = last.and_then(|p| p.train_loss);
    let eval_loss = last.and_then(|p| p.eval_loss);
    // Błąd treningu (np. z węzła B) zapisany w config_json.$.error.
    let run_error = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("error")?.as_str().map(String::from))
        .filter(|_| run.status == "failed");

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::FtTrainStatusResponse(tentaflow_protocol::MlStudioFtTrainStatusResponse {
            run_id: payload.run_id.clone(),
            status: run.status,
            step: progress.step.max(0) as u64,
            // Zero says that the trainer has not told it yet.
            total_steps: progress.total_steps.unwrap_or(0).max(0) as u64,
            train_loss,
            eval_loss,
            error: run_error,
            loss_curve,
            sync_phase: None,
            sync_bytes_sent: 0,
            sync_bytes_total: 0,
            sync_rate_bps: 0,
        }),
    ))
}

/// Wybiera najlepszy adres LAN IPv4 peera dla rendezvous treningu (master_addr).
/// Preferuje sieci prywatne LAN (192.168/16, 10/8) ponad mostki kontenerowe
/// (172.16/12 - typowo docker), odrzuca loopback i link-local (169.254). NCCL/
/// rendezvous to bezpośrednie TCP poza meshem, więc adres musi być realnie LAN.
fn pick_lan_ipv4(addresses: &[std::net::IpAddr]) -> Option<String> {
    let v4: Vec<std::net::Ipv4Addr> = addresses
        .iter()
        .filter_map(|a| match a {
            std::net::IpAddr::V4(v) => Some(*v),
            _ => None,
        })
        .filter(|v| !v.is_loopback() && !v.is_link_local() && !v.is_unspecified())
        .collect();
    let score = |v: &std::net::Ipv4Addr| -> u8 {
        let o = v.octets();
        if o[0] == 192 && o[1] == 168 {
            0
        } else if o[0] == 10 {
            1
        } else if v.is_private() {
            2
        } else {
            3
        }
    };
    v4.into_iter()
        .min_by_key(|v| score(v))
        .map(|v| v.to_string())
}

#[handler(variant = "MlStudioRecogTrainStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_recog_train_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogTrainStartRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogTrainStartRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    if !matches!(
        payload.variant.as_str(),
        "nano" | "small" | "medium" | "base" | "large"
    ) {
        return Err(ProtocolError::bad_request(
            "variant must be nano|small|medium|base|large",
        ));
    }

    // Mesh-distributed: węzeł docelowy. Pusty/local → trening lokalny.
    let local_node = ctx.state.local_node_id.to_string();
    let target_node = payload
        .target_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != local_node)
        .map(str::to_string);

    let hp = &payload.hyperparams;
    let config_json = serde_json::json!({
        "kind": "recognition",
        "variant": payload.variant,
        "dataset_id": payload.dataset_id,
        "node_id": target_node.clone().unwrap_or_else(|| local_node.clone()),
        "hyperparams": {
            "epochs": hp.epochs,
            "batch_size": hp.batch_size,
            "grad_accum": hp.grad_accum,
            "learning_rate": hp.learning_rate,
            "resolution": hp.resolution,
            "early_stopping": hp.early_stopping,
        },
    })
    .to_string();

    let training=Training::launch(ctx,&payload.project_id,&payload.dataset_id,&config_json,"recognition",
        &payload.variant,None,target_node.as_deref()).await?;
    let run_id=training.id.clone();
    let target_was_remote = target_node.is_some();
    match target_node {
        None => {
            // Trening LOKALNY - task w tle (jak dotąd).
            crate::ml_studio::train_recognition::spawn_recog_training(
                run_id.clone(),
                payload.project_id.clone(),
                org.user_id.clone(),
                payload.dataset_id.clone(),
                payload.variant.clone(),
                payload.hyperparams.clone(),
            );
        }
        Some(target) => {
            // Trening ZDALNY (Node B): budujemy spec, wysyłamy komendę mesh.
            // Dataset musi być dostępny na B pod tą samą ścieżką (coco_path / NAS).
            let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
                .map_err(db_err)?
                .ok_or_else(|| {
                    ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found")
                })?;
    require_project_member(&org.user_id, &dataset.project_id)?;
            if dataset.kind != "coco_path" {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(
                    "trening zdalny wymaga datasetu COCO przez ścieżkę (coco_path) widoczną na nodzie B",
                ));
            }
            let raw =
                checked_bytes(&org.user_id,&payload.dataset_id,&run_id)?;
            let dataset_dir = String::from_utf8_lossy(&raw).trim().to_string();
            // Content-hash datasetu (detekcja wspólnego zasobu na B). Liczony z
            // adnotacji COCO u A; B porówna ze swoim - zgodność = ten sam zasób.
            let dataset_hash = crate::ml_studio::train_recognition::coco_content_hash(
                std::path::Path::new(&dataset_dir),
            )
            .map_err(|e| ProtocolError::bad_request(format!("hash datasetu: {}", e)))?;
            let classes: Vec<String> =
                serde_json::from_str::<serde_json::Value>(&dataset.profile_json)
                    .ok()
                    .and_then(|p| p.get("classes")?.as_array().cloned())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
            // Dataset dostarczany do B PRZEZ MESH (content-addr po hashu). B robi
            // dedup: gdy ma już ten hash (wspólny zasób), przerywa transfer.
            let spec_json = serde_json::json!({
                "kind": "recognition",
                "dataset_dir": format!("mesh:{}", dataset_hash),
                "dataset_hash": dataset_hash,
                "class_names": classes,
                "variant": payload.variant,
                "output_dir": format!("recog/{}/{}", payload.project_id, run_id),
                "hyperparams": {
                    "epochs": hp.epochs,
                    "batch_size": hp.batch_size,
                    "grad_accum": hp.grad_accum,
                    "lr": hp.learning_rate,
                    "resolution": hp.resolution,
                    "early_stopping": hp.early_stopping,
                },
            })
            .to_string();

            let iroh = ctx.state.quic_mesh.clone().ok_or_else(|| {
                ProtocolError::internal("mesh transport not available on this node")
            })?;
            // Fail-closed: brak mesh_security = nie potrafimy zweryfikować zaufania,
            // więc NIE wolno wysłać datasetu ani zlecić treningu nieznanemu peerowi.
            let security = ctx.state.mesh_security.as_ref().ok_or_else(|| {
                let _ = repository::update_training_run_status(&run_id, "failed");
                ProtocolError::internal(
                    "mesh security niedostępny - nie można zweryfikować zaufania peera",
                )
            })?;
            if !security.is_trusted(&target) {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(format!(
                    "peer {} is not trusted",
                    target
                )));
            }

            // Transfer datasetu + start treningu biegną ASYNCHRONICZNIE w tle -
            // zip dużego datasetu i przesył chunków przez mesh trwa, więc NIE
            // blokujemy RPC. Postęp (bytes/total/rate) odpytuje UI przez
            // RecogTrainStatus (faza "syncing" → pasek B/s). Błąd transferu =
            // STALL (rate→0 przez 30s), nie sztywny deadline. Run startuje w
            // statusie "syncing"; status handler przełączy go na "running" gdy
            // transfer się zmaterializuje i trening ruszy na B.
            let _ = repository::update_training_run_status(&run_id, "syncing");
            crate::ml_studio::train_recognition::spawn_mesh_dataset_push_and_train(
                iroh,
                target,
                run_id.clone(),
                dataset_dir,
                dataset_hash,
                spec_json,
            );
        }
    }

    training.scheduled();
    let start_status = if target_was_remote {
        "syncing"
    } else {
        "running"
    };
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogTrainStartResponse(
            tentaflow_protocol::MlStudioRecogTrainStartResponse {
                run_id,
                status: start_status.to_string(),
            },
        ),
    ))
}

#[handler(variant = "MlStudioRecogTrainStatusRequest", since = (1, 0))]
/// Guarded by `require_project_member` on the run's project. Not read-only: the
/// poll is also the reconcile point of the training run, so it mirrors the
/// TRAINER's state into the row (mesh sync phase, a remote node that stopped
/// answering, metrics of a remote run). Every written value is derived from the
/// trainer, never from the request - the payload only names a run - so a viewer
/// polling it cannot steer the outcome, and running the reconcile only on the
/// run owner's poll would freeze the status of every other member's view.
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_recog_train_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogTrainStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogTrainStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let mut run = repository::get_training_run(&payload.run_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "run not found"))?;
    require_project_member(&org.user_id, &run.project_id)?;

    // Faza transferu datasetu przez mesh (trening zdalny, przed startem na B):
    // zwróć postęp B/s zamiast odpytywać B. "error" → run failed; "training" →
    // transfer skończony, przełącz run na "running" i poniżej odpytaj B.
    if let Some(sp) = crate::ml_studio::train_recognition::recog_sync_progress(&payload.run_id) {
        match sp.phase.as_str() {
            "error" => {
                let _ = repository::update_training_run_status(&payload.run_id, "failed");
                crate::ml_studio::train_recognition::clear_recog_sync(&payload.run_id);
                return Ok(MessageBody::MlStudioBody(
                    MlStudioPayload::RecogTrainStatusResponse(
                        tentaflow_protocol::MlStudioRecogTrainStatusResponse {
                            run_id: payload.run_id.clone(),
                            status: "failed".to_string(),
                            epoch: 0,
                            total_epochs: recog_total_epochs(&run.config_json),
                            train_loss: None,
                            map50: None,
                            map50_95: None,
                            error: sp.error.clone(),
                            curve: Vec::new(),
                            sync_phase: Some("error".to_string()),
                            sync_bytes_sent: sp.bytes_sent,
                            sync_bytes_total: sp.bytes_total,
                            sync_rate_bps: 0,
                            eta_s: 0.0,
                            elapsed_s: 0.0,
                            gpu_mem_mb: 0.0,
                            stage: String::new(),
                        },
                    ),
                ));
            }
            "training" => {
                if run.status != "running" {
                    let _ = repository::update_training_run_status(&payload.run_id, "running");
                    run.status = "running".to_string();
                }
                crate::ml_studio::train_recognition::clear_recog_sync(&payload.run_id);
                // przejście do bloku odpytania B poniżej
            }
            _ => {
                // "zipping" | "syncing" | "starting" - zwróć pasek postępu transferu.
                return Ok(MessageBody::MlStudioBody(
                    MlStudioPayload::RecogTrainStatusResponse(
                        tentaflow_protocol::MlStudioRecogTrainStatusResponse {
                            run_id: payload.run_id.clone(),
                            status: "syncing".to_string(),
                            epoch: 0,
                            total_epochs: recog_total_epochs(&run.config_json),
                            train_loss: None,
                            map50: None,
                            map50_95: None,
                            error: None,
                            curve: Vec::new(),
                            sync_phase: Some(sp.phase.clone()),
                            sync_bytes_sent: sp.bytes_sent,
                            sync_bytes_total: sp.bytes_total,
                            sync_rate_bps: sp.rate_bps,
                            eta_s: 0.0,
                            elapsed_s: 0.0,
                            gpu_mem_mb: 0.0,
                            stage: String::new(),
                        },
                    ),
                ));
            }
        }
    }

    // Run ZDALNY (node_id != local i wciąż running): odpytaj Node B przez mesh,
    // zapisz metryki w bazie A, domknij run po stronie A po sukcesie/błędzie.
    let local_node = ctx.state.local_node_id.to_string();
    let run_node = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("node_id")?.as_str().map(String::from));
    reconcile_orphan_local_run(&mut run, run_node.as_deref(), &local_node);
    if let Some(node) = run_node.filter(|n| *n != local_node) {
        if run.status == "running" {
            if let Some(iroh) = ctx.state.quic_mesh.clone() {
                let cmd = tentaflow_protocol::mesh::MeshCommandType::MlTrainStatus {
                    run_id: payload.run_id.clone(),
                };
                let mut ok = false;
                if let Ok(resp) = iroh.send_command_and_wait(&node, cmd, 30).await {
                    if resp.ok {
                        if let tentaflow_protocol::mesh::MeshCommandResponsePayload::MlTrainStatusResult {
                            status_json,
                        } = resp.payload
                        {
                            sync_remote_recog_status(&org.user_id, &payload.run_id, &run, &status_json);
                            if let Ok(Some(updated)) = repository::get_training_run(&payload.run_id) {
                                run = updated;
                            }
                            ok = true;
                        }
                    }
                }
                if !ok
                    && crate::ml_studio::train_recognition::note_remote_poll(&payload.run_id, false)
                {
                    let _ = repository::set_training_run_error(
                        &payload.run_id,
                        "node treningowy nieosiągalny - trening przerwany",
                    );
                    let _ = repository::update_training_run_status(&payload.run_id, "failed");
                    if let Ok(Some(updated)) = repository::get_training_run(&payload.run_id) {
                        run = updated;
                    }
                } else if ok {
                    crate::ml_studio::train_recognition::note_remote_poll(&payload.run_id, true);
                }
            }
        }
    }

    let curve_raw = repository::recog_curve_for_run(&payload.run_id).map_err(db_err)?;
    let curve: Vec<tentaflow_protocol::MlStudioRecogMetricPoint> = curve_raw
        .iter()
        .map(
            |(epoch, loss, map50)| tentaflow_protocol::MlStudioRecogMetricPoint {
                epoch: (*epoch).max(0) as u64,
                train_loss: *loss,
                map50: *map50,
            },
        )
        .collect();

    let epoch = curve_raw
        .iter()
        .map(|(e, _, _)| *e)
        .max()
        .unwrap_or(0)
        .max(0) as u64;
    let total_epochs = recog_total_epochs(&run.config_json);
    // Błąd treningu (np. z węzła B) zapisany w config_json.$.error - zwróć go do UI.
    let run_error = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("error")?.as_str().map(String::from))
        .filter(|_| run.status == "failed");
    let last = curve.last();
    let train_loss = last.and_then(|p| p.train_loss);
    let map50 = last.and_then(|p| p.map50);

    // Live-view z serwisu (tylko lokalny job ma wpis; zdalny/sprzątnięty = default).
    let lv = crate::ml_studio::live_view::fetch_local_live_view(&payload.run_id).await;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogTrainStatusResponse(
            tentaflow_protocol::MlStudioRecogTrainStatusResponse {
                run_id: payload.run_id.clone(),
                status: run.status,
                epoch,
                total_epochs,
                train_loss,
                map50,
                // mAP@50:95 nie jest w krzywej (tylko map50/loss); finalne metryki są
                // w `models.metrics_json` po sukcesie. Tu zwracamy None.
                map50_95: None,
                error: run_error,
                curve,
                sync_phase: None,
                sync_bytes_sent: 0,
                sync_bytes_total: 0,
                sync_rate_bps: 0,
                eta_s: lv.eta_s,
                elapsed_s: lv.elapsed_s,
                gpu_mem_mb: lv.gpu_mem_mb,
                stage: lv.stage,
            },
        ),
    ))
}

#[handler(variant = "MlStudioClassifierTrainStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_classifier_train_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ClassifierTrainStartRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioClassifierTrainStartRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    if !matches!(
        payload.variant.as_str(),
        "mobilenetv4" | "efficientnet_b0" | "resnet50"
    ) {
        return Err(ProtocolError::bad_request(
            "variant must be mobilenetv4|efficientnet_b0|resnet50",
        ));
    }
    if payload.attribute.trim().is_empty() {
        return Err(ProtocolError::bad_request("attribute nie może być puste"));
    }
    if payload.values.len() < 2 {
        return Err(ProtocolError::bad_request(
            "klasyfikator wymaga co najmniej 2 wartości atrybutu",
        ));
    }
    // Treść atrybutu i wartości trafia po stronie serwisu do metadanych/ścieżek -
    // whitelist znaków, bez pustych i `.`/`..`/separatorów ścieżek (path traversal).
    if !is_valid_ml_name(&payload.attribute) {
        return Err(ProtocolError::bad_request(
            "attribute zawiera niedozwolone znaki (dozwolone: litery, cyfry, spacja oraz _ . -, 1-64 znaki)",
        ));
    }
    for value in &payload.values {
        if !is_valid_ml_name(value) {
            return Err(ProtocolError::bad_request(
                "wartość atrybutu zawiera niedozwolone znaki (dozwolone: litery, cyfry, spacja oraz _ . -, 1-64 znaki)",
            ));
        }
    }

    // Mesh-distributed: węzeł docelowy. Pusty/local → trening lokalny.
    let local_node = ctx.state.local_node_id.to_string();
    let target_node = {
        let t = payload.target_node_id.trim();
        if t.is_empty() || t == local_node {
            None
        } else {
            Some(t.to_string())
        }
    };

    let hp = &payload.hyperparams;
    let config_json = serde_json::json!({
        "kind": "classifier",
        "attribute": payload.attribute,
        "source_class": payload.source_class,
        "variant": payload.variant,
        "values": payload.values,
        "dataset_id": payload.dataset_id,
        "node_id": target_node.clone().unwrap_or_else(|| local_node.clone()),
        "hyperparams": {
            "epochs": hp.epochs,
            "batch_size": hp.batch_size,
            "learning_rate": hp.learning_rate,
            "image_size": hp.image_size,
            "freeze_backbone": hp.freeze_backbone,
        },
    })
    .to_string();

    let training=Training::launch(ctx,&payload.project_id,&payload.dataset_id,&config_json,"classifier",
        &payload.variant,None,target_node.as_deref()).await?;
    let run_id=training.id.clone();
    let target_was_remote = target_node.is_some();
    match target_node {
        None => {
            // Trening LOKALNY - task w tle.
            crate::ml_studio::train_classifier::spawn_classifier_training(
                run_id.clone(),
                payload.project_id.clone(),
                org.user_id.clone(),
                payload.dataset_id.clone(),
                payload.attribute.clone(),
                payload.source_class.clone(),
                payload.variant.clone(),
                payload.values.clone(),
                payload.hyperparams.clone(),
            );
        }
        Some(target) => {
            // Trening ZDALNY (Node B): dataset COCO → mesh (content-addr po hashu),
            // po zmaterializowaniu start treningu klasyfikatora na B (kind="classifier").
            let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
                .map_err(db_err)?
                .ok_or_else(|| {
                    ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found")
                })?;
    require_project_member(&org.user_id, &dataset.project_id)?;
            if dataset.kind != "coco_path" {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(
                    "trening zdalny wymaga datasetu COCO przez ścieżkę (coco_path) widoczną na nodzie B",
                ));
            }
            let raw =
                checked_bytes(&org.user_id,&payload.dataset_id,&run_id)?;
            let dataset_dir = String::from_utf8_lossy(&raw).trim().to_string();
            let dataset_hash = crate::ml_studio::train_recognition::coco_content_hash(
                std::path::Path::new(&dataset_dir),
            )
            .map_err(|e| ProtocolError::bad_request(format!("hash datasetu: {}", e)))?;
            let spec_json = serde_json::json!({
                "kind": "classifier",
                "dataset_dir": format!("mesh:{}", dataset_hash),
                "dataset_hash": dataset_hash,
                "attribute": payload.attribute,
                "source_class": payload.source_class,
                "values": payload.values,
                "variant": payload.variant,
                "output_dir": format!("classifier/{}/{}", payload.project_id, run_id),
                "hyperparams": {
                    "epochs": hp.epochs,
                    "batch_size": hp.batch_size,
                    "learning_rate": hp.learning_rate,
                    "image_size": hp.image_size,
                    "freeze_backbone": hp.freeze_backbone,
                },
            })
            .to_string();

            let iroh = ctx.state.quic_mesh.clone().ok_or_else(|| {
                ProtocolError::internal("mesh transport not available on this node")
            })?;
            let security = ctx.state.mesh_security.as_ref().ok_or_else(|| {
                let _ = repository::update_training_run_status(&run_id, "failed");
                ProtocolError::internal(
                    "mesh security niedostępny - nie można zweryfikować zaufania peera",
                )
            })?;
            if !security.is_trusted(&target) {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(format!(
                    "peer {} is not trusted",
                    target
                )));
            }

            let _ = repository::update_training_run_status(&run_id, "syncing");
            crate::ml_studio::train_recognition::spawn_mesh_dataset_push_and_train(
                iroh,
                target,
                run_id.clone(),
                dataset_dir,
                dataset_hash,
                spec_json,
            );
        }
    }

    training.scheduled();
    let start_status = if target_was_remote {
        "syncing"
    } else {
        "running"
    };
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ClassifierTrainStartResponse(
            tentaflow_protocol::MlStudioClassifierTrainStartResponse {
                run_id,
                status: start_status.to_string(),
            },
        ),
    ))
}

/// Domyka run OSIEROCONY przez restart Core. Pętla nadzoru treningu żyje w
/// procesie, który ją wystartował - po restarcie nikt nie domknie wiersza, a UI
/// pokazywałoby wieczne „trening trwa" i nie dałoby się nawet anulować (job
/// serwisu jest nieznany). Warunek jest jednoznaczny, bez heurystyk czasowych:
/// run lokalny, w stanie `running`, bez markera nadzoru w TYM procesie i bez
/// transferu datasetu przez mesh w toku.
fn reconcile_orphan_local_run(
    run: &mut repository::TrainingRunRow,
    run_node: Option<&str>,
    local_node: &str,
) {
    if run.status != "running" {
        return;
    }
    if run_node.is_some_and(|n| n != local_node) {
        return;
    }
    if crate::ml_studio::live_view::is_local_run_live(&run.run_id) {
        return;
    }
    if crate::ml_studio::train_recognition::recog_sync_progress(&run.run_id).is_some() {
        return;
    }
    // Whoever follows a run writes its end before dropping the marker. A run that ended since `run`
    // was read says so now, and must not be turned from finished into failed.
    let Ok(Some(now)) = repository::get_training_run(&run.run_id) else {
        return;
    };
    *run = now;
    if run.status != "running" {
        return;
    }
    let _ = repository::set_training_run_error(
        &run.run_id,
        "trening przerwany przez restart TentaFlow - uruchom go ponownie",
    );
    let _ = repository::update_training_run_status(&run.run_id, "failed");
    if let Ok(Some(closed)) = repository::get_training_run(&run.run_id) {
        *run = closed;
    }
}

/// Nazwa atrybutu / klasy / wartości bezpieczna do przekazania serwisowi
/// treningowemu: trafia u niego do metadanych i ŚCIEŻEK, więc whitelist znaków,
/// bez pustych i bez `.`/`..`/separatorów ścieżek (path traversal).
fn is_valid_ml_name(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t == "." || t == ".." {
        return false;
    }
    let n = s.chars().count();
    n >= 1
        && n <= 64
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | ' '))
}

#[handler(variant = "MlStudioOcrTrainStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_ocr_train_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::OcrTrainStartRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioOcrTrainStartRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_member(&org.user_id, &payload.project_id)?;
    repository::get_project(&org.user_id, &payload.project_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "project not found"))?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    // Atrybut i klasa źródłowa trafiają po stronie serwisu do metadanych/ścieżek -
    // whitelist znaków, bez pustych i `.`/`..`/separatorów ścieżek.
    if !is_valid_ml_name(&payload.attribute) {
        return Err(ProtocolError::bad_request(
            "attribute zawiera niedozwolone znaki (dozwolone: litery, cyfry, spacja oraz _ . -, 1-64 znaki)",
        ));
    }
    if !payload.source_class.is_empty() && !is_valid_ml_name(&payload.source_class) {
        return Err(ProtocolError::bad_request(
            "source_class zawiera niedozwolone znaki (dozwolone: litery, cyfry, spacja oraz _ . -, 1-64 znaki)",
        ));
    }
    let hp = &payload.hyperparams;
    if hp.epochs < 1 || hp.batch_size < 1 || hp.learning_rate <= 0.0 {
        return Err(ProtocolError::bad_request(
            "epochs i batch_size muszą być >= 1, a learning_rate > 0",
        ));
    }
    if hp.synthetic_per_epoch < 0 || hp.real_repeat < 1 {
        return Err(ProtocolError::bad_request(
            "synthetic_per_epoch nie może być ujemne, a real_repeat musi być >= 1",
        ));
    }
    // Syntetyk bez katalogu ADR uczyłby się wyłącznie losowych cyfr - to cicha
    // utrata jakości, więc odmawiamy zamiast startować gorszy trening.
    if hp.synthetic_per_epoch > 0 && crate::ml_studio::train_ocr::adr_pairs_json().is_empty() {
        return Err(ProtocolError::bad_request(
            "brak katalogu ADR (adr-list.json w katalogu modeli wizji) - dodaj go albo ustaw liczbę próbek syntetycznych na 0",
        ));
    }

    // Mesh-distributed: węzeł docelowy. Pusty/local → trening lokalny.
    let local_node = ctx.state.local_node_id.to_string();
    let target_node = {
        let t = payload.target_node_id.trim();
        if t.is_empty() || t == local_node {
            None
        } else {
            Some(t.to_string())
        }
    };

    let hyperparams_json = serde_json::json!({
        "epochs": hp.epochs,
        "batch_size": hp.batch_size,
        "learning_rate": hp.learning_rate,
        "synthetic_per_epoch": hp.synthetic_per_epoch,
        "real_repeat": hp.real_repeat,
    });
    let config_json = serde_json::json!({
        "kind": "ocr",
        "attribute": payload.attribute,
        "source_class": payload.source_class,
        "dataset_id": payload.dataset_id,
        "node_id": target_node.clone().unwrap_or_else(|| local_node.clone()),
        "hyperparams": hyperparams_json,
    })
    .to_string();

    let training=Training::launch(ctx,&payload.project_id,&payload.dataset_id,&config_json,"ocr",
        "ocr",None,target_node.as_deref()).await?;
    let run_id=training.id.clone();
    let target_was_remote = target_node.is_some();
    match target_node {
        None => {
            crate::ml_studio::train_ocr::spawn_ocr_training(
                run_id.clone(),
                payload.project_id.clone(),
                org.user_id.clone(),
                payload.dataset_id.clone(),
                payload.attribute.clone(),
                payload.source_class.clone(),
                payload.hyperparams.clone(),
            );
        }
        Some(target) => {
            // Trening ZDALNY (Node B): dataset COCO → mesh (content-addr po hashu),
            // po zmaterializowaniu start treningu OCR na B (kind="ocr").
            let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
                .map_err(db_err)?
                .ok_or_else(|| {
                    ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found")
                })?;
    require_project_member(&org.user_id, &dataset.project_id)?;
            if dataset.kind != "coco_path" {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(
                    "trening zdalny wymaga datasetu COCO przez ścieżkę (coco_path) widoczną na nodzie B",
                ));
            }
            let raw =
                checked_bytes(&org.user_id,&payload.dataset_id,&run_id)?;
            let dataset_dir = String::from_utf8_lossy(&raw).trim().to_string();
            let dataset_hash = crate::ml_studio::train_recognition::coco_content_hash(
                std::path::Path::new(&dataset_dir),
            )
            .map_err(|e| ProtocolError::bad_request(format!("hash datasetu: {}", e)))?;
            let spec_json = serde_json::json!({
                "kind": "ocr",
                "dataset_dir": format!("mesh:{}", dataset_hash),
                "dataset_hash": dataset_hash,
                "attribute": payload.attribute,
                "source_class": payload.source_class,
                "output_dir": format!("ocr/{}/{}", payload.project_id, run_id),
                "hyperparams": hyperparams_json,
            })
            .to_string();

            let iroh = ctx.state.quic_mesh.clone().ok_or_else(|| {
                ProtocolError::internal("mesh transport not available on this node")
            })?;
            let security = ctx.state.mesh_security.as_ref().ok_or_else(|| {
                let _ = repository::update_training_run_status(&run_id, "failed");
                ProtocolError::internal(
                    "mesh security niedostępny - nie można zweryfikować zaufania peera",
                )
            })?;
            if !security.is_trusted(&target) {
                let _ = repository::update_training_run_status(&run_id, "failed");
                return Err(ProtocolError::bad_request(format!(
                    "peer {} is not trusted",
                    target
                )));
            }

            let _ = repository::update_training_run_status(&run_id, "syncing");
            crate::ml_studio::train_recognition::spawn_mesh_dataset_push_and_train(
                iroh,
                target,
                run_id.clone(),
                dataset_dir,
                dataset_hash,
                spec_json,
            );
        }
    }

    training.scheduled();
    let start_status = if target_was_remote {
        "syncing"
    } else {
        "running"
    };
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::OcrTrainStartResponse(tentaflow_protocol::MlStudioOcrTrainStartResponse {
            run_id,
            status: start_status.to_string(),
        }),
    ))
}

#[handler(variant = "MlStudioTrainCancelRequest", since = (1, 0))]
/// Anuluje TRWAJĄCY run treningowy - wspólne wejście dla wszystkich torów.
/// Kolejność jest istotna: najpierw flaga w Core (widzą ją pętle nadzoru i pętla
/// transferu datasetu przez mesh), potem `/cancel` na serwisie treningowym. Gdy
/// trening biegnie na węźle B, żądanie idzie tam komendą mesh - flaga na A i tak
/// domknie run po stronie inicjatora, więc nieosiągalny węzeł B nie zostawia
/// runu na wieki w stanie `running`.
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_train_cancel(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::TrainCancelRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioTrainCancelRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let run = repository::get_training_run(&payload.run_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "run not found"))?;
    require_project_editor(&org.user_id, &run.project_id)?;

    // Both before the answer: the flag stops the loops of this process, and the row keeps the model
    // of a fine-tuning from being registered, also after a restart.
    crate::ml_studio::live_view::request_cancel(&payload.run_id);
    if !repository::request_cancel(&payload.run_id).map_err(db_err)? {
        // Run już domknięty - nie ma czego anulować (i nie jest to błąd wołającego).
        crate::ml_studio::live_view::clear_cancel(&payload.run_id);
        let ended = repository::get_training_run(&payload.run_id).map_err(db_err)?;
        return Ok(MessageBody::MlStudioBody(
            MlStudioPayload::TrainCancelResponse(tentaflow_protocol::MlStudioTrainCancelResponse {
                run_id: payload.run_id.clone(),
                status: ended.map_or(run.status, |ended| ended.status),
                cancelled: false,
            }),
        ));
    }

    let local_node = ctx.state.local_node_id.to_string();
    let run_node = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("node_id")?.as_str().map(String::from));
    match run_node.filter(|n| *n != local_node) {
        Some(node) => {
            if let Some(iroh) = ctx.state.quic_mesh.clone() {
                let cmd = tentaflow_protocol::mesh::MeshCommandType::MlTrainCancel {
                    run_id: payload.run_id.clone(),
                };
                if let Err(e) = iroh.send_command_and_wait(&node, cmd, 30).await {
                    // Węzeł B nieosiągalny: flaga na A domknie run przy najbliższym
                    // obiegu, więc logujemy i idziemy dalej zamiast zwracać błąd.
                    tracing::warn!(run_id = %payload.run_id, node = %node, error = %e,
                        "mesh train cancel nie dotarł do noda treningowego");
                }
            }
        }
        None => {
            crate::ml_studio::live_view::cancel_local_job(&payload.run_id).await;
        }
    }

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::TrainCancelResponse(tentaflow_protocol::MlStudioTrainCancelResponse {
            run_id: payload.run_id.clone(),
            status: "cancelling".to_string(),
            cancelled: true,
        }),
    ))
}

#[handler(variant = "MlStudioGenericTrainStatusRequest", since = (1, 0))]
/// Guarded by `require_project_member` on the run's project. Not read-only: the
/// poll is also the reconcile point of the training run, so it mirrors the
/// TRAINER's state into the row (mesh sync phase, a remote node that stopped
/// answering, metrics of a remote run). Every written value is derived from the
/// trainer, never from the request - the payload only names a run - so a viewer
/// polling it cannot steer the outcome, and running the reconcile only on the
/// run owner's poll would freeze the status of every other member's view.
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_generic_train_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::GenericTrainStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioGenericTrainStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let mut run = repository::get_training_run(&payload.run_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "run not found"))?;
    require_project_member(&org.user_id, &run.project_id)?;

    // Faza transferu datasetu przez mesh (trening zdalny, przed startem na B):
    // zwróć postęp B/s zamiast odpytywać B. Współdzielony rejestr postępu z recog.
    if let Some(sp) = crate::ml_studio::train_recognition::recog_sync_progress(&payload.run_id) {
        match sp.phase.as_str() {
            "error" => {
                let _ = repository::update_training_run_status(&payload.run_id, "failed");
                crate::ml_studio::train_recognition::clear_recog_sync(&payload.run_id);
                return Ok(MessageBody::MlStudioBody(
                    MlStudioPayload::GenericTrainStatusResponse(
                        tentaflow_protocol::MlStudioGenericTrainStatusResponse {
                            run_id: payload.run_id.clone(),
                            status: "failed".to_string(),
                            epoch: 0,
                            total_epochs: generic_total_epochs(&run.config_json),
                            curve: Vec::new(),
                            error: sp.error.clone().unwrap_or_default(),
                            sync_phase: Some("error".to_string()),
                            sync_bytes_sent: sp.bytes_sent,
                            sync_bytes_total: sp.bytes_total,
                            sync_rate_bps: 0,
                            eta_s: 0.0,
                            elapsed_s: 0.0,
                            gpu_mem_mb: 0.0,
                            stage: String::new(),
                        },
                    ),
                ));
            }
            "training" => {
                if run.status != "running" {
                    let _ = repository::update_training_run_status(&payload.run_id, "running");
                    run.status = "running".to_string();
                }
                crate::ml_studio::train_recognition::clear_recog_sync(&payload.run_id);
            }
            _ => {
                return Ok(MessageBody::MlStudioBody(
                    MlStudioPayload::GenericTrainStatusResponse(
                        tentaflow_protocol::MlStudioGenericTrainStatusResponse {
                            run_id: payload.run_id.clone(),
                            status: "syncing".to_string(),
                            epoch: 0,
                            total_epochs: generic_total_epochs(&run.config_json),
                            curve: Vec::new(),
                            error: String::new(),
                            sync_phase: Some(sp.phase.clone()),
                            sync_bytes_sent: sp.bytes_sent,
                            sync_bytes_total: sp.bytes_total,
                            sync_rate_bps: sp.rate_bps,
                            eta_s: 0.0,
                            elapsed_s: 0.0,
                            gpu_mem_mb: 0.0,
                            stage: String::new(),
                        },
                    ),
                ));
            }
        }
    }

    // Run ZDALNY (node_id != local i wciąż running): odpytaj Node B przez mesh,
    // zapisz metryki w bazie A, domknij run po stronie A po sukcesie/błędzie.
    let local_node = ctx.state.local_node_id.to_string();
    let run_node = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("node_id")?.as_str().map(String::from));
    reconcile_orphan_local_run(&mut run, run_node.as_deref(), &local_node);
    if let Some(node) = run_node.filter(|n| *n != local_node) {
        if run.status == "running" {
            if let Some(iroh) = ctx.state.quic_mesh.clone() {
                let cmd = tentaflow_protocol::mesh::MeshCommandType::MlTrainStatus {
                    run_id: payload.run_id.clone(),
                };
                let mut ok = false;
                if let Ok(resp) = iroh.send_command_and_wait(&node, cmd, 30).await {
                    if resp.ok {
                        if let tentaflow_protocol::mesh::MeshCommandResponsePayload::MlTrainStatusResult {
                            status_json,
                        } = resp.payload
                        {
                            sync_remote_classifier_status(&payload.run_id, &run, &status_json);
                            if let Ok(Some(updated)) = repository::get_training_run(&payload.run_id) {
                                run = updated;
                            }
                            ok = true;
                        }
                    }
                }
                if !ok
                    && crate::ml_studio::train_recognition::note_remote_poll(&payload.run_id, false)
                {
                    let _ = repository::set_training_run_error(
                        &payload.run_id,
                        "node treningowy nieosiągalny - trening przerwany",
                    );
                    let _ = repository::update_training_run_status(&payload.run_id, "failed");
                    if let Ok(Some(updated)) = repository::get_training_run(&payload.run_id) {
                        run = updated;
                    }
                } else if ok {
                    crate::ml_studio::train_recognition::note_remote_poll(&payload.run_id, true);
                }
            }
        }
    }

    let curve_raw = repository::generic_curve_for_run(&payload.run_id).map_err(db_err)?;
    let curve: Vec<tentaflow_protocol::GenericMetricPoint> = curve_raw
        .iter()
        .map(
            |(epoch, name, value)| tentaflow_protocol::GenericMetricPoint {
                epoch: (*epoch).max(0) as i32,
                metric_name: name.clone(),
                value: *value as f32,
            },
        )
        .collect();

    let epoch = curve_raw
        .iter()
        .map(|(e, _, _)| *e)
        .max()
        .unwrap_or(0)
        .max(0) as i32;
    let total_epochs = generic_total_epochs(&run.config_json);
    // Błąd treningu (np. z węzła B) zapisany w config_json.$.error - zwróć go do UI.
    let run_error = serde_json::from_str::<serde_json::Value>(&run.config_json)
        .ok()
        .and_then(|c| c.get("error")?.as_str().map(String::from))
        .filter(|_| run.status == "failed")
        .unwrap_or_default();

    // Live-view z serwisu (tylko lokalny job ma wpis; zdalny/sprzątnięty = default).
    let lv = crate::ml_studio::live_view::fetch_local_live_view(&payload.run_id).await;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::GenericTrainStatusResponse(
            tentaflow_protocol::MlStudioGenericTrainStatusResponse {
                run_id: payload.run_id.clone(),
                status: run.status,
                epoch,
                total_epochs,
                curve,
                error: run_error,
                sync_phase: None,
                sync_bytes_sent: 0,
                sync_bytes_total: 0,
                sync_rate_bps: 0,
                eta_s: lv.eta_s,
                elapsed_s: lv.elapsed_s,
                gpu_mem_mb: lv.gpu_mem_mb,
                stage: lv.stage,
            },
        ),
    ))
}

/// Synchronizuje status zdalnego runu klasyfikatora (z Node B) do bazy A: zapisuje
/// metryki per epoka i po sukcesie rejestruje model (framework="classifier-timm").
fn sync_remote_classifier_status(
    run_id: &str,
    run: &repository::TrainingRunRow,
    status_json: &str,
) {
    let st: serde_json::Value = match serde_json::from_str(status_json) {
        Ok(v) => v,
        Err(_) => return,
    };
    let status = st
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("running");
    let epoch = st.get("epoch").and_then(|v| v.as_i64()).unwrap_or(0);
    let train_loss = st.get("train_loss").and_then(|v| v.as_f64());
    let val_acc = st.get("val_acc").and_then(|v| v.as_f64());
    let val_macro_f1 = st.get("val_macro_f1").and_then(|v| v.as_f64());
    if let Some(v) = train_loss {
        let _ = repository::record_training_metric(run_id, epoch, "train_loss", v);
    }
    if let Some(v) = val_acc {
        let _ = repository::record_training_metric(run_id, epoch, "val_acc", v);
    }
    if let Some(v) = val_macro_f1 {
        let _ = repository::record_training_metric(run_id, epoch, "val_macro_f1", v);
    }

    match status {
        "succeeded" => {
            let cfg: serde_json::Value =
                serde_json::from_str(&run.config_json).unwrap_or(serde_json::json!({}));
            let attribute = cfg.get("attribute").and_then(|v| v.as_str()).unwrap_or("");
            let source_class = cfg
                .get("source_class")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let variant = cfg
                .get("variant")
                .and_then(|v| v.as_str())
                .unwrap_or("mobilenetv4");
            let values = cfg.get("values").cloned().unwrap_or(serde_json::json!([]));
            let metrics_json = serde_json::json!({
                "task": "classifier",
                "attribute": attribute,
                "source_class": source_class,
                "values": values,
                "val_acc": val_acc,
                "val_macro_f1": val_macro_f1,
                "onnx_path": st.get("onnx_path").and_then(|v| v.as_str()).unwrap_or(""),
                "checkpoint_path": st.get("checkpoint_path").and_then(|v| v.as_str()).unwrap_or(""),
            })
            .to_string();
            let model_name = format!("classifier-{}-{}", attribute, variant);
            if let Ok(model_id) = repository::insert_model(
                &run.project_id,
                &model_name,
                "classifier-timm",
                variant,
                &metrics_json,
                run.dataset_id.as_deref(),
                Some(run_id),
            ) {
                let _ = repository::set_training_run_model(run_id, &model_id);
            }
            let _ = repository::update_training_run_status(run_id, "succeeded");
        }
        "failed" => {
            if let Some(err) = st
                .get("error")
                .and_then(|v| v.as_str())
                .filter(|e| !e.is_empty())
            {
                let _ = repository::set_training_run_error(run_id, err);
            }
            let _ = repository::update_training_run_status(run_id, "failed");
        }
        _ => {}
    }
}

/// Odczytuje `hyperparams.epochs` z `config_json` runu (total dla paska postępu
/// generycznego statusu). 0 gdy nieznane.
fn generic_total_epochs(config_json: &str) -> i32 {
    serde_json::from_str::<serde_json::Value>(config_json)
        .ok()
        .and_then(|v| v.get("hyperparams")?.get("epochs")?.as_i64())
        .unwrap_or(0) as i32
}

/// Wspólny resolver: dataset recognition (coco_path) → katalog na dysku + check
/// członkostwa w projekcie. Zwraca (dataset_dir, ()).
fn resolve_recog_dataset_dir(
    owner_user_id: &str,
    dataset_id: &str,
) -> Result<std::path::PathBuf, ProtocolError> {
    let dataset = repository::get_dataset(owner_user_id, dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(owner_user_id, &dataset.project_id)?;
    if dataset.kind != "coco_path" {
        return Err(ProtocolError::bad_request(
            "edycja anotacji dostępna dla datasetu COCO przez ścieżkę (coco_path)",
        ));
    }
    let raw = repository::get_dataset_raw(owner_user_id, dataset_id).map_err(db_err)?;
    Ok(std::path::PathBuf::from(
        String::from_utf8_lossy(&raw).trim().to_string(),
    ))
}

#[handler(variant = "MlStudioRecogImagesListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_images_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogImagesListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogImagesListRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let dir = resolve_recog_dataset_dir(&org.user_id, &payload.dataset_id)?;
    let (images_json, categories_json) = crate::ml_studio::coco_annotate::list_images(&dir)
        .map_err(|e| ProtocolError::bad_request(format!("lista obrazów: {}", e)))?;
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogImagesListResponse(
            tentaflow_protocol::MlStudioRecogImagesListResponse {
                images_json,
                categories_json,
            },
        ),
    ))
}

#[handler(variant = "MlStudioRecogImageRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_image(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogImageRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogImageRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let dir = resolve_recog_dataset_dir(&org.user_id, &payload.dataset_id)?;
    match crate::ml_studio::coco_annotate::get_image(&dir, &payload.image_id) {
        Ok((image_b64, mime, orig_width, orig_height, annotations_json)) => Ok(
            MessageBody::MlStudioBody(MlStudioPayload::RecogImageResponse(
                tentaflow_protocol::MlStudioRecogImageResponse {
                    image_b64,
                    mime,
                    orig_width,
                    orig_height,
                    annotations_json,
                    error: None,
                },
            )),
        ),
        Err(e) => Ok(MessageBody::MlStudioBody(
            MlStudioPayload::RecogImageResponse(tentaflow_protocol::MlStudioRecogImageResponse {
                image_b64: String::new(),
                mime: String::new(),
                orig_width: 0,
                orig_height: 0,
                annotations_json: "[]".to_string(),
                error: Some(e.to_string()),
            }),
        )),
    }
}

#[handler(variant = "MlStudioRecogSaveAnnotationsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_save_annotations(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogSaveAnnotationsRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogSaveAnnotationsRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_editor(&org.user_id, &dataset.project_id)?;
    let dir = resolve_recog_dataset_dir(&org.user_id, &payload.dataset_id)?;
    let (ok, error) = match crate::ml_studio::coco_annotate::save_annotations(
        &dir,
        &payload.image_id,
        &payload.annotations_json,
        payload.approve,
    ) {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    };
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogSaveAnnotationsResponse(
            tentaflow_protocol::MlStudioRecogSaveAnnotationsResponse { ok, error },
        ),
    ))
}

#[handler(variant = "MlStudioRecogAutolabelRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_autolabel_dataset(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogAutolabelRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogAutolabelRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    // resolve_recog_dataset_dir already checks coco_path kind + project membership.
    let dir = resolve_recog_dataset_dir(&org.user_id, &payload.dataset_id)?;
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;
    require_project_editor(&org.user_id, &dataset.project_id)?;

    // Decoding + per-image inference is minutes of work for a large dataset, so it
    // runs as an async background job; the UI polls progress via AutolabelStatus.
    // The threshold/mode validation + per-dataset single-job guard live in
    // `spawn_autolabel`, which also returns a clear error when the vision feature
    // is not compiled in.
    require_project_org(org,&dataset.project_id)?;
    match crate::ml_studio::autolabel_recog_dataset::spawn_autolabel(
        crate::ml_studio::infer::images::ImageJob::new(ctx,org,&dataset.project_id),
        payload.dataset_id.clone(),
        dataset.project_id.clone(),
        org.user_id.clone(),
        dir,
        payload.threshold,
        payload.mode.clone(),
    ) {
        Ok(job_id) => Ok(MessageBody::MlStudioBody(
            MlStudioPayload::RecogAutolabelResponse(
                tentaflow_protocol::MlStudioRecogAutolabelResponse {
                    job_id,
                    status: "running".to_string(),
                    error: None,
                },
            ),
        )),
        Err(e) => Ok(MessageBody::MlStudioBody(
            MlStudioPayload::RecogAutolabelResponse(
                tentaflow_protocol::MlStudioRecogAutolabelResponse {
                    job_id: String::new(),
                    status: "failed".to_string(),
                    error: Some(e.to_string()),
                },
            ),
        )),
    }
}

#[handler(variant = "MlStudioRecogAutolabelStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_autolabel_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogAutolabelStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogAutolabelStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;

    let prog = crate::ml_studio::autolabel_recog_dataset::autolabel_progress(&payload.job_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "job not found"))?;

    // A job id alone must not expose progress: verify the caller is a member of the
    // project the job belongs to (mirrors how the start handler authorizes via the
    // dataset's project). Unknown project => NotFound, so job existence is not leaked.
    if prog.project_id.is_empty() {
        return Err(ProtocolError::new(
            ProtocolErrorCode::NotFound,
            "job not found",
        ));
    }
    require_project_member(&org.user_id, &prog.project_id)?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogAutolabelStatusResponse(
            tentaflow_protocol::MlStudioRecogAutolabelStatusResponse {
                status: prog.status,
                images_total: prog.images_total,
                images_done: prog.images_done,
                detections: prog.detections,
                skipped_unknown: prog.skipped_unknown,
                error: prog.error,
            },
        ),
    ))
}

/// Synchronizuje status zdalnego treningu recognition (z Node B) do bazy A:
/// zapisuje metryki per epoka, a po `succeeded` rejestruje model (checkpoint na
/// B, `node_id` w metrykach) i domyka run. Idempotentne przez guard `running`.
fn sync_remote_recog_status(
    owner_user_id: &str,
    run_id: &str,
    run: &repository::TrainingRunRow,
    status_json: &str,
) {
    let st: serde_json::Value = match serde_json::from_str(status_json) {
        Ok(v) => v,
        Err(_) => return,
    };
    let status = st
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("running");
    let epoch = st.get("epoch").and_then(|v| v.as_i64()).unwrap_or(0);
    let train_loss = st.get("train_loss").and_then(|v| v.as_f64());
    let map50 = st.get("map50").and_then(|v| v.as_f64());
    let map50_95 = st.get("map50_95").and_then(|v| v.as_f64());
    if let Some(loss) = train_loss {
        let _ = repository::record_training_metric(run_id, epoch, "train_loss", loss);
    }
    if let Some(m) = map50 {
        let _ = repository::record_training_metric(run_id, epoch, "map50", m);
    }

    match status {
        "succeeded" => {
            let cfg: serde_json::Value =
                serde_json::from_str(&run.config_json).unwrap_or(serde_json::json!({}));
            let variant = cfg
                .get("variant")
                .and_then(|v| v.as_str())
                .unwrap_or("base");
            let node = cfg.get("node_id").and_then(|v| v.as_str()).unwrap_or("");
            let checkpoint = st
                .get("artifact_path")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            // class_names z datasetu projektu (do późniejszej detekcji).
            let class_names: Vec<String> = cfg
                .get("dataset_id")
                .and_then(|v| v.as_str())
                .and_then(|did| repository::get_dataset(owner_user_id, did).ok().flatten())
                .and_then(|d| serde_json::from_str::<serde_json::Value>(&d.profile_json).ok())
                .and_then(|p| p.get("classes")?.as_array().cloned())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let metrics_json = serde_json::json!({
                "train_loss": train_loss,
                "map50": map50,
                "map50_95": map50_95,
                "epoch": epoch,
                "checkpoint_path": checkpoint,
                "variant": variant,
                "class_names": class_names,
                "node_id": node,
            })
            .to_string();
            let model_name = format!("rfdetr-{}", variant);
            if let Ok(model_id) = repository::insert_model(
                &run.project_id,
                &model_name,
                "rfdetr",
                &format!("RF-DETR {}", variant),
                &metrics_json,
                run.dataset_id.as_deref(),
                Some(run_id),
            ) {
                let _ = repository::set_training_run_model(run_id, &model_id);
            }
            let _ = repository::update_training_run_status(run_id, "succeeded");
        }
        "failed" => {
            if let Some(err) = st
                .get("error")
                .and_then(|v| v.as_str())
                .filter(|e| !e.is_empty())
            {
                let _ = repository::set_training_run_error(run_id, err);
            }
            let _ = repository::update_training_run_status(run_id, "failed");
        }
        _ => {}
    }
}

/// Odczytuje `hyperparams.epochs` z `config_json` runu recognition (total dla
/// paska postępu). 0 gdy nieznane.
fn recog_total_epochs(config_json: &str) -> u64 {
    serde_json::from_str::<serde_json::Value>(config_json)
        .ok()
        .and_then(|v| v.get("hyperparams")?.get("epochs")?.as_u64())
        .unwrap_or(0)
}

#[handler(variant = "MlStudioRecogDetectRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_recog_detect(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogDetectRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogDetectRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let model = repository::get_model(&payload.model_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "model not found"))?;
    require_project_editor(&org.user_id, &model.project_id)?;

    require_project_org(org,&model.project_id)?;
    let metrics: serde_json::Value = serde_json::from_str(&model.metrics_json)
        .map_err(|e| ProtocolError::internal(format!("stored metrics corrupt: {}", e)))?;
    let checkpoint = metrics
        .get("checkpoint_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProtocolError::bad_request("model bez checkpoint_path"))?
        .to_string();
    let variant = metrics
        .get("variant")
        .and_then(|v| v.as_str())
        .unwrap_or("base")
        .to_string();
    let class_names: Vec<String> = metrics
        .get("class_names")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if class_names.is_empty() {
        return Err(ProtocolError::bad_request("model bez class_names"));
    }

    if metrics.get("node_id").and_then(|v|v.as_str()).map(str::trim).is_some_and(|node| !node.is_empty() && node != ctx.state.local_node_id.as_ref()) {
        return Err(ProtocolError::bad_request("Sprawdź obraz na węźle z modelem. Ochrona danych wyklucza przekazanie surowego zdjęcia do innego węzła."));
    }
    let job=crate::ml_studio::infer::images::ImageJob::new(ctx,org,&model.project_id);
    let outcome=crate::ml_studio::train_recognition::run_detect(
        job,payload.model_id.clone(),checkpoint,class_names,variant,payload.threshold,payload.image_b64.clone(),
    ).await;
    let (detections_json,width,height,error)=match outcome{
        Ok((dj,w,h))=>(dj,w,h,None),
        Err(e)=>("[]".to_string(),0,0,Some(e.to_string())),
    };

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogDetectResponse(tentaflow_protocol::MlStudioRecogDetectResponse {
            detections_json,
            width,
            height,
            error,
        }),
    ))
}

#[handler(variant = "MlStudioFtExportRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_ft_export_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::FtExportRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioFtExportRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let model = repository::get_model(&payload.model_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "model not found"))?;
    require_project_editor(&org.user_id, &model.project_id)?;

    // Formaty wspierane przez serwis ml-training: f16/q8_0 wprost z konwertera,
    // K-quanty (Q4_K_M itd.) przez llama-quantize (konwersja f16 → docelowy typ).
    const ALLOWED_OUTTYPES: [&str; 8] = [
        "f16", "q8_0", "q2_k", "q3_k_m", "q4_k_s", "q4_k_m", "q5_k_m", "q6_k",
    ];
    if !ALLOWED_OUTTYPES.contains(&payload.outtype.as_str()) {
        return Err(ProtocolError::bad_request(
            "outtype: f16/q8_0/q2_k/q3_k_m/q4_k_s/q4_k_m/q5_k_m/q6_k",
        ));
    }

    // Adapter (artefakt FT) zapisany jest w `metrics_json.artifact_path` przez
    // trening LLM - bez niego nie ma czego eksportować.
    let metrics: serde_json::Value = serde_json::from_str(&model.metrics_json)
        .map_err(|e| ProtocolError::internal(format!("stored metrics are corrupt: {}", e)))?;
    let adapter_path = metrics
        .get("artifact_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProtocolError::bad_request("model nie ma artefaktu do eksportu"))?
        .to_string();
    // The adapter is merged with the exact weights it was trained on, so without the commit
    // there is nothing to merge it with.
    let base_revision = metrics
        .get("base_revision")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            ProtocolError::bad_request("the model has no recorded version of its base model")
        })?
        .to_string();

    // Węzeł, na którym żyje adapter (zapisany przy treningu). Pusty/local →
    // eksport lokalny; inny → eksport przez mesh na właścicielu adaptera.
    let local_node = ctx.state.local_node_id.to_string();
    let model_node = metrics
        .get("node_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != local_node)
        .map(str::to_string);

    // Preflight (mesh/trust) PRZED oznaczeniem `running` - inaczej nieudany
    // preflight zostawiłby model na zawsze w `running` (task piszący `failed`
    // nigdy nie wystartował).
    match model_node {
        Some(node) => {
            let iroh = ctx.state.quic_mesh.clone().ok_or_else(|| {
                ProtocolError::internal("mesh transport not available on this node")
            })?;
            // Fail-closed: brak mesh_security = nie weryfikujemy zaufania → odmowa.
            let security = ctx.state.mesh_security.as_ref().ok_or_else(|| {
                ProtocolError::internal(
                    "mesh security niedostępny - nie można zweryfikować zaufania peera",
                )
            })?;
            if !security.is_trusted(&node) {
                return Err(ProtocolError::bad_request(format!(
                    "peer {} is not trusted",
                    node
                )));
            }
            // Preflight OK → dopiero teraz oznacz `running` i odpal task.
            let running_metrics = set_export_status_running(&metrics);
            repository::update_model_metrics(&payload.model_id, &running_metrics)
                .map_err(db_err)?;
            crate::ml_studio::export_llm::spawn_ft_export_mesh(
                by(ctx, org),
                iroh,
                node,
                payload.model_id.clone(),
                model.base_model.clone(),
                base_revision,
                adapter_path,
                payload.outtype.clone(),
                running_metrics,
            );
        }
        None => {
            let running_metrics = set_export_status_running(&metrics);
            repository::update_model_metrics(&payload.model_id, &running_metrics)
                .map_err(db_err)?;
            crate::ml_studio::export_llm::spawn_ft_export(
                by(ctx, org),
                payload.model_id.clone(),
                model.base_model.clone(),
                base_revision,
                adapter_path,
                payload.outtype.clone(),
                running_metrics,
            );
        }
    }

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::FtExportResponse(tentaflow_protocol::MlStudioFtExportResponse {
            model_id: payload.model_id.clone(),
            status: "running".to_string(),
        }),
    ))
}

#[handler(variant = "MlStudioFtExportStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_ft_export_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::FtExportStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioFtExportStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let model = repository::get_model(&payload.model_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "model not found"))?;
    require_project_member(&org.user_id, &model.project_id)?;

    let metrics: serde_json::Value =
        serde_json::from_str(&model.metrics_json).unwrap_or_else(|_| serde_json::json!({}));
    let status = metrics
        .get("export_status")
        .and_then(|v| v.as_str())
        .unwrap_or("none")
        .to_string();
    let gguf_path = metrics
        .get("gguf_path")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let size_bytes = metrics.get("gguf_size_bytes").and_then(|v| v.as_u64());
    let error = metrics
        .get("export_error")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::FtExportStatusResponse(
            tentaflow_protocol::MlStudioFtExportStatusResponse {
                model_id: payload.model_id.clone(),
                status,
                gguf_path,
                size_bytes,
                error,
            },
        ),
    ))
}

/// Po zaakceptowanym deployu (`service_manifest_deploy` Ok) serwis inferencji
/// ładuje się ASYNCHRONICZNIE, więc Ok nie znaczy „serwuje". Odpytujemy realny
/// status serwisu (match po `engine_id` + `model_file` w config_json) przez krótkie
/// okno, żeby `inference_status` odzwierciedlał prawdę zamiast optymistycznego
/// „deployed". „deploying" gdy w oknie nie osiągnął stanu terminalnego - UI dopyta.
async fn resolve_inference_deploy_status(
    ctx: &HandlerContext,
    engine_id: &str,
    model_file: &str,
) -> (String, Option<String>) {
    use crate::services_repo::services::ServiceStatus;
    for i in 0..8 {
        if i > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        }
        let row = ctx.state.db.read().ok().and_then(|conn| {
            crate::services_repo::services::list_all(&conn)
                .ok()
                .and_then(|rows| {
                    rows.into_iter().find(|r| {
                        // Match po SPARSOWANYM polu `model_file` (nie substring na surowym
                        // JSON): na Windows ścieżki mają `\`, które w JSON są escapowane
                        // (`C:\\...`), więc `contains` na surowcu chybia poprawny serwis.
                        r.engine_id == engine_id
                            && serde_json::from_str::<serde_json::Value>(&r.config_json)
                                .ok()
                                .and_then(|c| {
                                    c.get("model_file")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_string)
                                })
                                .as_deref()
                                == Some(model_file)
                    })
                })
        });
        match row.map(|r| (r.status, r.health_last_err)) {
            Some((ServiceStatus::Running, _)) => return ("deployed".to_string(), None),
            Some((ServiceStatus::Failed, err)) | Some((ServiceStatus::Degraded, err)) => {
                return (
                    "failed".to_string(),
                    Some(err.unwrap_or_else(|| "serwis inferencji nie wystartował".to_string())),
                );
            }
            _ => {}
        }
    }
    // Okno minęło bez stanu terminalnego (wolny load): fallback „deployed" -
    // deploy został przyjęty i najpewniej się zestawia. NIE „deploying", bo nic
    // nie synchronizuje metryk później → UI zostałby w nieskończonym pollingu.
    // Szybkie porażki (brak backendu/OOM/zły GGUF) i tak łapiemy w oknie powyżej.
    ("deployed".to_string(), None)
}

/// DEPLOY wytrenowanego modelu FT (lokalny GGUF po eksporcie) jako embedded
/// serwisu inferencji llama.cpp. Domyka cykl FT: trenuj→eksportuj→DEPLOY→używaj.
/// Reużywa istniejącego `service_manifest_deploy` (engine `llama-cpp`, `native`
/// embedded) - embedded.rs wykrywa absolutną ścieżkę `model_file` i ładuje GGUF
/// z dysku BEZ downloadu HF (model FT nie żyje w repo HF).
#[handler(variant = "MlStudioFtDeployRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_ft_deploy(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::FtDeployRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioFtDeployRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let model = repository::get_model(&payload.model_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "model not found"))?;
    require_project_editor(&org.user_id, &model.project_id)?;

    let metrics: serde_json::Value = serde_json::from_str(&model.metrics_json)
        .map_err(|e| ProtocolError::internal(format!("stored metrics are corrupt: {}", e)))?;

    // Deploy jest możliwy dopiero po udanym eksporcie do GGUF - `gguf_path` to
    // absolutna ścieżka pliku, a `export_status` musi być `succeeded`.
    let export_status = metrics
        .get("export_status")
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    let gguf_path = metrics
        .get("gguf_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let gguf_path = match (export_status, gguf_path) {
        ("succeeded", Some(path)) => path.to_string(),
        _ => {
            return Err(ProtocolError::bad_request(
                "najpierw wyeksportuj model do GGUF",
            ))
        }
    };

    let model_name = trained::service_name(&payload.model_id);

    // Format eksportu decyduje o silniku: katalog safetensors (eksport MLX) →
    // engine `mlx` (Apple); plik `.gguf` → `llama-cpp`. Detekcja po rozszerzeniu
    // ścieżki: brak `.gguf` = katalog modelu MLX.
    let is_mlx = !gguf_path.to_ascii_lowercase().ends_with(".gguf");
    let engine_id = if is_mlx { "mlx" } else { "llama-cpp" };

    // Węzeł, na którym ŻYJE artefakt (zapisany przy treningu/eksporcie). Węzeł
    // DOCELOWY deployu = `target_node_id` z requestu (UI) albo węzeł artefaktu.
    let local_node = ctx.state.local_node_id.to_string();
    let artifact_node = metrics
        .get("node_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| local_node.clone());
    let deploy_node = if payload.target_node_id.trim().is_empty() {
        artifact_node.clone()
    } else {
        payload.target_node_id.trim().to_string()
    };

    // Fail-closed: każdy zdalny węzeł (artefaktu lub docelowy) musi być zaufany.
    // Bez `mesh_security` odmawiamy (service_manifest_deploy pomija check gdy None).
    if artifact_node != local_node || deploy_node != local_node {
        let security = ctx.state.mesh_security.as_ref().ok_or_else(|| {
            ProtocolError::internal(
                "mesh security niedostępny - nie można zweryfikować zaufania peera",
            )
        })?;
        for node in [&artifact_node, &deploy_node] {
            if *node != local_node && !security.is_trusted(node) {
                return Err(ProtocolError::bad_request(format!(
                    "peer {} is not trusted",
                    node
                )));
            }
        }
    }

    // DEPLOY LOKALNY (węzeł docelowy = ten węzeł): synchronicznie. Szybki, bez
    // transferu po sieci do innego węzła, więc nie grozi timeoutem przeglądarki.
    // Ewentualny PULL artefaktu z węzła zdalnego (artefakt na B, deploy tu) też tu.
    if deploy_node == local_node {
        let deploy_path = if artifact_node == local_node {
            gguf_path.clone()
        } else {
            if !is_mlx {
                return Err(ProtocolError::bad_request(
                    "transfer artefaktu między nodami wspierany tylko dla modeli MLX (katalog)",
                ));
            }
            let iroh = ctx.state.quic_mesh.clone().ok_or_else(|| {
                ProtocolError::internal("mesh transport niedostępny na tym nodzie")
            })?;
            let cmd = tentaflow_protocol::mesh::MeshCommandType::MlArtifactPushTo {
                src_path: gguf_path.clone(),
                target_node_id: deploy_node.clone(),
            };
            let resp = iroh
                .send_command_and_wait(&artifact_node, cmd, 600)
                .await
                .map_err(|e| {
                    ProtocolError::internal(format!("zlecenie transferu artefaktu: {}", e))
                })?;
            match resp.payload {
                tentaflow_protocol::mesh::MeshCommandResponsePayload::MlArtifactPushResult {
                    target_path,
                    error,
                } => {
                    if let Some(err) = error {
                        return Err(ProtocolError::internal(format!(
                            "transfer artefaktu: {}",
                            err
                        )));
                    }
                    target_path
                }
                _ if !resp.ok => {
                    return Err(ProtocolError::internal(
                        resp.error
                            .unwrap_or_else(|| "transfer artefaktu nieudany".into()),
                    ))
                }
                _ => {
                    return Err(ProtocolError::internal(
                        "nieoczekiwana odpowiedź transferu artefaktu",
                    ))
                }
            }
        };
        let config_json = serde_json::json!({
            "model_repo": model_name,
            "model_file": deploy_path,
        })
        .to_string();
        let deploy_req = tentaflow_protocol::ServiceManifestDeployRequest {
            engine_id: engine_id.to_string(),
            deploy_method: "native".to_string(),
            node_id: deploy_node.clone(),
            config_json,
        };
        let (status, error) = match super::handlers::service_manifest_deploy(
            &MessageBody::DeploymentBody(tentaflow_protocol::DeploymentPayload::ReqStart(
                deploy_req,
            )),
            ctx,
        )
        .await
        {
            // service_manifest_deploy Ok = deploy PRZYJĘTY; serwis ładuje się
            // asynchronicznie (health), więc Ok != „serwuje". Sprawdzamy realny
            // status serwisu, żeby inference_status nie kłamał „deployed" przy
            // nieudanym starcie (brak backendu, OOM, zły GGUF).
            Ok(_) => resolve_inference_deploy_status(ctx, engine_id, &deploy_path).await,
            Err(e) => ("failed".to_string(), Some(e.to_string())),
        };
        let mut merged = metrics.clone();
        if let Some(obj) = merged.as_object_mut() {
            obj.insert(
                "inference_model_name".to_string(),
                serde_json::json!(model_name),
            );
            // RZECZYWISTA ścieżka serwowana (po ew. transferze z węzła zdalnego) -
            // rekoncyliacja matchuje serwis po niej, bo `gguf_path` może wskazywać
            // oryginalną (zdalną) lokalizację artefaktu, nie plik faktycznie ładowany.
            obj.insert(
                "inference_model_file".to_string(),
                serde_json::json!(deploy_path),
            );
            obj.insert("inference_status".to_string(), serde_json::json!(status));
            if status == "deployed" {
                obj.insert("inference_node".to_string(), serde_json::json!(deploy_node));
            }
        }
        repository::update_model_metrics(&payload.model_id, &merged.to_string()).map_err(db_err)?;
        return Ok(MessageBody::MlStudioBody(
            MlStudioPayload::FtDeployResponse(tentaflow_protocol::MlStudioFtDeployResponse {
                model_id: payload.model_id.clone(),
                model_name,
                status,
                error,
            }),
        ));
    }

    // DEPLOY ZDALNY (węzeł docelowy ≠ ten węzeł): transfer artefaktu może iść
    // dziesiątki sekund, a zdalny embedded przy starcie przebudowuje serwis i ACK
    // bywa opóźniony - synchroniczne czekanie zawsze przebijało timeout przeglądarki.
    // DETACHUJEMY: zapisujemy stan „deploying" od razu, zwracamy natychmiast, a
    // transfer+deploy biegnie w tle. O porażce transferu decyduje WYŁĄCZNIE watchdog
    // STALL (0 B/s przez ARTIFACT_STALL_SECS) - trwający transfer NIGDY nie pada na
    // sztywny deadline. UI odpytuje metryki: pokazuje fazę/postęp, po sukcesie flip
    // na „Zapytaj", po błędzie cofa do „Wdróż".
    if !is_mlx && artifact_node != local_node {
        return Err(ProtocolError::bad_request(
            "transfer artefaktu między nodami wspierany tylko dla modeli MLX (katalog)",
        ));
    }
    let iroh = ctx
        .state
        .quic_mesh
        .clone()
        .ok_or_else(|| ProtocolError::internal("mesh transport niedostępny na tym nodzie"))?;

    // Optymistyczny zapis stanu - model NATYCHMIAST pokazuje się jako wdrażany pod
    // tą nazwą (UI flip na „Zapytaj"); węzeł inferencji = węzeł docelowy. Ten stan
    // jest BAZĄ dla wszystkich późniejszych zapisów w tle (zachowuje alias/węzeł).
    let mut deploy_state = metrics.clone();
    if let Some(obj) = deploy_state.as_object_mut() {
        obj.insert(
            "inference_model_name".to_string(),
            serde_json::json!(model_name),
        );
        obj.insert("inference_node".to_string(), serde_json::json!(deploy_node));
        obj.insert(
            "inference_status".to_string(),
            serde_json::json!("transferring"),
        );
        obj.remove("inference_error");
        obj.insert("inference_transfer_total".to_string(), serde_json::json!(0));
        obj.insert("inference_transfer_sent".to_string(), serde_json::json!(0));
        obj.insert("inference_transfer_rate".to_string(), serde_json::json!(0));
    }
    repository::update_model_metrics(&payload.model_id, &deploy_state.to_string())
        .map_err(db_err)?;

    let model_id = payload.model_id.clone();
    let model_name_bg = model_name.clone();
    let engine_id_bg = engine_id.to_string();
    let requested_by = org.user_id.clone();
    tokio::spawn(async move {
        run_remote_deploy(
            iroh,
            model_id,
            model_name_bg,
            engine_id_bg,
            gguf_path,
            artifact_node,
            local_node,
            deploy_node,
            requested_by,
        )
        .await;
    });

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::FtDeployResponse(tentaflow_protocol::MlStudioFtDeployResponse {
            model_id: payload.model_id.clone(),
            model_name,
            status: "deploying".to_string(),
            error: None,
        }),
    ))
}

/// Read-modify-write metryk modelu: czyta ŚWIEŻY `metrics_json` z DB, aplikuje
/// `f` na obiekt i zapisuje. Dotyka tylko pól, które ruszy `f` - równoległy zapis
/// innych pól (np. eksport) NIE jest nadpisywany stałą migawką (chroni przed
/// wyścigiem, który zgłosił codex). Brak modelu / zły JSON → no-op.
fn update_inference_metrics<F>(model_id: &str, f: F)
where
    F: FnOnce(&mut serde_json::Map<String, serde_json::Value>),
{
    let Ok(Some(model)) = repository::get_model(model_id) else {
        return;
    };
    let mut v: serde_json::Value =
        serde_json::from_str(&model.metrics_json).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = v.as_object_mut() {
        f(obj);
    }
    let _ = repository::update_model_metrics(model_id, &v.to_string());
}

/// Ustawia `inference_status` (+ opcjonalny błąd) na ŚWIEŻO odczytanych metrykach.
/// Przy błędzie cofa alias/węzeł, by UI wróciło do „Wdróż" (a nie martwe „Zapytaj").
fn set_inference_status(model_id: &str, status: &str, error: Option<&str>) {
    update_inference_metrics(model_id, |obj| {
        obj.insert("inference_status".to_string(), serde_json::json!(status));
        match error {
            Some(e) => {
                obj.insert("inference_error".to_string(), serde_json::json!(e));
                obj.remove("inference_model_name");
                obj.remove("inference_node");
            }
            None => {
                obj.remove("inference_error");
            }
        }
    });
}

/// Detachowany transfer artefaktu + deploy zdalny (węzeł docelowy ≠ ten węzeł).
/// Faza „transferring" (z paskiem B/s gdy artefakt jest lokalny) → „deploying"
/// (zdalny serwis wstaje) → „deployed"/„failed". O porażce transferu decyduje
/// watchdog STALL wewnątrz `push_artifact_stream`, nie sztywny timeout.
#[allow(clippy::too_many_arguments)]
async fn run_remote_deploy(
    iroh: std::sync::Arc<crate::mesh::iroh_manager::IrohMeshManager>,
    model_id: String,
    model_name: String,
    engine_id: String,
    gguf_path: String,
    artifact_node: String,
    local_node: String,
    deploy_node: String,
    requested_by: String,
) {
    use crate::ml_studio::mesh_artifact;

    // Backstop na czekanie A→peer: właściwy timeout to watchdog STALL przy bajtach
    // (w `push_artifact_stream` na węźle-źródle) - zwraca błąd w ~30 s od realnego
    // zastoju. Ten deadline jest tylko zabezpieczeniem na „peer w ogóle nie
    // odpowiada"; ustawiony hojnie, by AKTYWNY transfer wielkiego modelu (do 16 GiB)
    // nigdy nie padł na sztywny limit - biegnie w tle, nie blokuje przeglądarki.
    const PEER_WAIT_BACKSTOP_SECS: u64 = 3600;

    // 1) Transfer artefaktu na węzeł docelowy. Gdy artefakt jest lokalny (A→C) -
    //    pchamy wprost i raportujemy B/s do metryk (ticker). Gdy artefakt na innym
    //    węźle (B→C) - zlecamy push węzłowi-źródłu; postęp bajtowy żyje tam, więc
    //    pokazujemy tylko fazę.
    let deploy_path = if artifact_node == local_node {
        // Ticker: co ~1.2 s przepisuje postęp z mapy in-memory do metryk modelu
        // (read-modify-write świeżego JSON), żeby UI rysowało pasek B/s przez polling.
        let prog_id = model_id.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_t = stop.clone();
        let ticker = tokio::spawn(async move {
            while !stop_t.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(p) = mesh_artifact::artifact_progress(&prog_id) {
                    update_inference_metrics(&prog_id, |obj| {
                        obj.insert(
                            "inference_status".to_string(),
                            serde_json::json!("transferring"),
                        );
                        obj.insert(
                            "inference_transfer_total".to_string(),
                            serde_json::json!(p.bytes_total),
                        );
                        obj.insert(
                            "inference_transfer_sent".to_string(),
                            serde_json::json!(p.bytes_sent),
                        );
                        obj.insert(
                            "inference_transfer_rate".to_string(),
                            serde_json::json!(p.rate_bps),
                        );
                    });
                }
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            }
        });
        let res =
            mesh_artifact::push_dir_to(&iroh, &deploy_node, &gguf_path, Some(&model_id)).await;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        ticker.abort();
        mesh_artifact::clear_artifact_progress(&model_id);
        match res {
            Ok(p) => p,
            Err(e) => {
                set_inference_status(
                    &model_id,
                    "failed",
                    Some(&format!("transfer artefaktu: {}", e)),
                );
                return;
            }
        }
    } else {
        set_inference_status(&model_id, "transferring", None);
        let cmd = tentaflow_protocol::mesh::MeshCommandType::MlArtifactPushTo {
            src_path: gguf_path.clone(),
            target_node_id: deploy_node.clone(),
        };
        match iroh
            .send_command_and_wait(&artifact_node, cmd, PEER_WAIT_BACKSTOP_SECS)
            .await
        {
            Ok(resp) => match resp.payload {
                tentaflow_protocol::mesh::MeshCommandResponsePayload::MlArtifactPushResult {
                    target_path,
                    error,
                } => {
                    if let Some(err) = error {
                        set_inference_status(
                            &model_id,
                            "failed",
                            Some(&format!("transfer B→C: {}", err)),
                        );
                        return;
                    }
                    target_path
                }
                _ => {
                    let msg = resp.error.unwrap_or_else(|| "transfer B→C nieudany".into());
                    set_inference_status(&model_id, "failed", Some(&msg));
                    return;
                }
            },
            Err(e) => {
                set_inference_status(
                    &model_id,
                    "failed",
                    Some(&format!("zlecenie transferu B→C: {}", e)),
                );
                return;
            }
        }
    };

    // 2) Zdalny deploy embedded - komenda ServiceDeployRemote do węzła docelowego.
    set_inference_status(&model_id, "deploying", None);
    let config_json = serde_json::json!({
        "model_repo": model_name,
        "model_file": deploy_path,
    })
    .to_string();
    let cmd = tentaflow_protocol::mesh::MeshCommandType::ServiceDeployRemote {
        engine_id,
        deploy_method: "native".to_string(),
        config_json,
        requested_by: Some(requested_by),
    };
    match iroh.send_command_and_wait(&deploy_node, cmd, 180).await {
        Ok(resp) if resp.ok => {
            set_inference_status(&model_id, "deployed", None);
        }
        Ok(resp) => {
            // JAWNY błąd z węzła docelowego (resp.ok=false): deploy realnie padł -
            // NIE udajemy sukcesu, bo UI pokazałoby „Zapytaj" do nieistniejącego
            // serwisu. Cofamy alias i raportujemy błąd.
            let msg = resp
                .error
                .unwrap_or_else(|| "zdalny deploy zgłosił błąd".into());
            tracing::warn!(model_id = %model_id, err = %msg, "remote deploy: node docelowy zgłosił błąd");
            set_inference_status(&model_id, "failed", Some(&msg));
        }
        Err(e) => {
            // ZGUBIONY ACK (błąd transportu/strumienia): embedded przy starcie
            // przebudowuje serwis i rwie strumień odpowiedzi, więc utrata ACK ≠ porażka.
            // Optymistycznie „deployed" - czat jest realną weryfikacją gotowości i
            // ujawni faktyczną porażkę, gdyby serwis jednak nie wstał.
            tracing::warn!(model_id = %model_id, error = %e, "remote deploy: ACK zgubiony - optymistycznie deployed (czat zweryfikuje)");
            set_inference_status(&model_id, "deployed", None);
        }
    }
}

/// The deployed node is a hard constraint on the protected runtime dispatch.
#[handler(variant = "MlStudioFtChatRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_ft_chat(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::FtChatRequest(p)) => p,
        _ => return Err(ProtocolError::bad_request("expected MlStudioFtChatRequest")),
    };
    if payload.message.trim().is_empty() {
        return Err(ProtocolError::bad_request("puste zapytanie"));
    }
    let org = require_write(ctx)?;
    let model = repository::get_model(&payload.model_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "model not found"))?;
    require_project_editor(&org.user_id, &model.project_id)?;

    require_project_org(org, &model.project_id)?;
    let metrics: serde_json::Value = serde_json::from_str(&model.metrics_json)
        .map_err(|e| ProtocolError::internal(format!("stored metrics corrupt: {}", e)))?;

    // Model musi być wdrożony - alias inferencji ustawia `ml_studio_ft_deploy`.
    let model_name = metrics
        .get("inference_model_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProtocolError::bad_request("najpierw wdróż model (Deploy)"))?
        .to_string();

    let max_tokens = payload.max_tokens.clamp(1, 2048);

    // Routujemy do węzła, na którym model JEST WDROŻONY (`inference_node` ustawiane
    // przy deployu, może być inne niż węzeł artefaktu po transferze B→C). Fallback
    // do `node_id` dla modeli wdrożonych przed wprowadzeniem `inference_node`.
    let local_node = ctx.state.local_node_id.to_string();
    let model_node = metrics
        .get("inference_node")
        .or_else(|| metrics.get("node_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != local_node)
        .map(str::to_string);

    let actor = crate::auth::acl::UserContext::new(&org.user_id, "user").with_org(&org.org_id);
    let task = crate::ml_studio::infer::Inference {
        actor: &actor,
        node: Some(model_node.as_deref().unwrap_or(&local_node)),
        operation: "mlstudio.evaluate",
        session: &payload.model_id,
        input: None,
    };
    let (answer,error) = match crate::ml_studio::infer::run_chat(
        &ctx.state.router, &model_name, &payload.message, max_tokens, task,
    ).await {
        Ok(answer) => (answer, None),
        Err(e) => (String::new(),Some(e.to_string())),
    };
    Ok(MessageBody::MlStudioBody(MlStudioPayload::FtChatResponse(
        tentaflow_protocol::MlStudioFtChatResponse { answer, error },
    )))
}

// ----- Vision model registry (publish / list / delete) -----

/// Sidecar `classes.json` written next to the exported ONNX by both training
/// services: `{classes, resolution}` (rfdetr) or `{classes, image_size}`
/// (classifier). The class ORDER here is the export-time index order the ONNX
/// head was built with, so it is authoritative for the registry row.
#[derive(serde::Deserialize)]
struct OnnxSidecar {
    classes: Vec<String>,
    #[serde(default)]
    resolution: Option<u32>,
    #[serde(default)]
    image_size: Option<u32>,
}

/// Canonicalizes `candidate` (resolving every symlink component) and requires
/// containment under the canonicalized ML artifacts root - the only place
/// training checkpoints/exports legitimately live (`ARTIFACTS_ROOT` handed to
/// the training services is exactly `paths::ml_artifacts_dir()`). A symlink
/// that points outside the root fails the containment check after resolution,
/// so `metrics_json`-supplied and training-service-returned paths cannot make
/// publish read arbitrary files.
pub(crate) fn contained_artifact_file(candidate: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let root = crate::paths::ml_artifacts_dir()
        .canonicalize()
        .map_err(|e| format!("katalog artefaktów ML niedostępny: {e}"))?;
    let canon = candidate
        .canonicalize()
        .map_err(|e| format!("ścieżka {} nieosiągalna: {e}", candidate.display()))?;
    if !canon.starts_with(&root) {
        return Err(format!(
            "ścieżka {} wykracza poza katalog artefaktów ML",
            candidate.display()
        ));
    }
    if !canon.is_file() {
        return Err(format!("{} nie jest plikiem", canon.display()));
    }
    Ok(canon)
}

/// Locates (or produces) the exported ONNX for a trained model and returns
/// `(onnx_path, sidecar)`, both canonicalized and contained under the ML
/// artifacts root. RF-DETR models without a persisted `onnx_path` trigger the
/// real export on the rfdetr-training service (async /export + poll);
/// classifiers use the synchronous /export of classifier-training. The
/// resulting path is persisted back into the model metrics so a re-publish
/// skips the export.
async fn locate_or_export_onnx(
    db: &crate::db::DbPool,
    by: &By,
    model: &crate::ml_studio::repository::ModelRow,
    metrics: &serde_json::Value,
) -> Result<(std::path::PathBuf, OnnxSidecar), String> {
    let existing = metrics
        .get("onnx_path")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
        .map(|p| contained_artifact_file(&p))
        .transpose()?;

    let onnx_path = if let Some(path) = existing {
        path
    } else {
        let checkpoint = metrics
            .get("checkpoint_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "model bez checkpoint_path - trening nie zapisał artefaktu".to_string())?
            .to_string();
        let output_dir = format!("exports/vision-publish/{}", model.model_id);
        let exported = match model.framework.as_str() {
            "rfdetr" => {
                let class_names: Vec<String> = metrics
                    .get("class_names")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if class_names.is_empty() {
                    return Err("model bez class_names".to_string());
                }
                let variant = metrics
                    .get("variant")
                    .and_then(|v| v.as_str())
                    .unwrap_or("base")
                    .to_string();
                let resolution = crate::ml_studio::train_recognition::trained_resolution(
                    &model.model_id,
                    metrics,
                    &variant,
                );
                crate::ml_studio::train_recognition::run_export(
                    checkpoint,
                    class_names,
                    variant,
                    resolution,
                    output_dir,
                )
                .await
                .map_err(|e| {
                    cleanup_publish_export_dir(&model.model_id);
                    format!("eksport ONNX: {e:#}")
                })?
            }
            "classifier-timm" => {
                let values: Vec<String> = metrics
                    .get("values")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                if values.len() < 2 {
                    return Err("model klasyfikatora bez listy klas (values)".to_string());
                }
                crate::ml_studio::train_classifier::run_export(
                    checkpoint,
                    model.base_model.clone(),
                    values,
                    output_dir,
                )
                .await
                .map_err(|e| {
                    cleanup_publish_export_dir(&model.model_id);
                    format!("eksport ONNX: {e:#}")
                })?
            }
            other => {
                return Err(format!(
                    "framework '{other}' nie jest publikowalny do rejestru vision"
                ))
            }
        };
        // Containment covers the training-service-returned path exactly like
        // the metrics-supplied one (both roots are ARTIFACTS_ROOT).
        let path = contained_artifact_file(std::path::Path::new(&exported)).inspect_err(|_| {
            // A failed/absent export may have left partial local output -
            // remove the publish export dir so retries start clean.
            cleanup_publish_export_dir(&model.model_id);
        })?;
        // Persist the export result so re-publish reuses it.
        let mut updated = metrics.clone();
        if let Some(obj) = updated.as_object_mut() {
            obj.insert(
                "onnx_path".to_string(),
                serde_json::json!(path.to_string_lossy()),
            );
            let _ = repository::update_model_metrics(&model.model_id, &updated.to_string());
        }
        trained::exported(db, &[model.model_id.clone()], "ONNX", by);
        path
    };

    let sidecar_candidate = onnx_path
        .parent()
        .map(|d| d.join("classes.json"))
        .ok_or_else(|| format!("{} nie ma katalogu nadrzędnego", onnx_path.display()))?;
    let sidecar_path = contained_artifact_file(&sidecar_candidate).map_err(|e| {
        format!(
            "brak classes.json obok {} - wyeksportuj model ponownie ({e})",
            onnx_path.display()
        )
    })?;
    let sidecar: OnnxSidecar = std::fs::read(&sidecar_path)
        .map_err(|e| format!("odczyt {}: {e}", sidecar_path.display()))
        .and_then(|bytes| {
            serde_json::from_slice(&bytes)
                .map_err(|e| format!("parse {}: {e}", sidecar_path.display()))
        })?;
    if sidecar.classes.is_empty() {
        return Err(format!("{} nie zawiera klas", sidecar_path.display()));
    }
    Ok((onnx_path, sidecar))
}

/// Best-effort removal of the local publish-export directory
/// (`ARTIFACTS_ROOT/exports/vision-publish/<model_id>`) after a failed or
/// timed-out export, so partial output does not accumulate. The training
/// services expose NO export-cancel endpoint (rfdetr-training: /train,
/// /status, /export, /export_status, /detect only) - an abandoned export
/// worker finishes on its own and releases its slot; we can only clean the
/// artifacts it may have produced.
fn cleanup_publish_export_dir(model_id: &str) {
    let dir = crate::paths::ml_artifacts_dir()
        .join("exports")
        .join("vision-publish")
        .join(model_id);
    if dir.is_dir() {
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            tracing::warn!("vision publish: cleanup {}: {e}", dir.display());
        }
    }
}

/// Stages the exported ONNX into `vision_models_dir()` as a temp file and
/// returns `(sha256, temp_path)`. The caller promotes the temp to the final
/// registry file name with `rename` ONLY after the DB transaction commits,
/// and removes the temp on every failure path (blocking I/O - call via
/// spawn_blocking).
fn stage_into_vision_dir(
    src: &std::path::Path,
    file_name: &str,
) -> anyhow::Result<(String, std::path::PathBuf)> {
    use sha2::{Digest, Sha256};
    let dir = crate::paths::vision_models_dir();
    std::fs::create_dir_all(&dir)?;
    let bytes = std::fs::read(src)?;
    let digest = Sha256::digest(&bytes);
    let sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let temp = dir.join(format!(".staging-{}-{}", std::process::id(), file_name));
    std::fs::write(&temp, &bytes)?;
    Ok((sha256, temp))
}

/// Wstawia wytrenowany czytnik OCR do katalogu modeli wizji pod nazwami, których
/// szuka runtime (`adr_ocr.onnx` + `adr_ocr_alphabet.txt`). Oba pliki są najpierw
/// stage'owane, a promowane dopiero gdy OBA się skopiowały - inaczej awaria w
/// połowie zostawiłaby model nowy, a alfabet stary (CTC dekodowałby wtedy cyframi
/// z innego zestawu, czyli po cichu bzdury).
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
async fn publish_ocr_reader(metrics: &serde_json::Value) -> Result<(), String> {
    const MODEL_FILE: &str = "adr_ocr.onnx";
    const ALPHABET_FILE: &str = "adr_ocr_alphabet.txt";

    let pick = |key: &str| -> Result<std::path::PathBuf, String> {
        let raw = metrics
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("model bez `{key}` - eksport nie zapisał artefaktu"))?;
        contained_artifact_file(std::path::Path::new(raw))
    };
    let onnx = pick("onnx_path")?;
    let alphabet = pick("alphabet_path")?;

    let staged = tokio::task::spawn_blocking(
        move || -> anyhow::Result<Vec<(std::path::PathBuf, std::path::PathBuf)>> {
            let mut out = Vec::new();
            for (src, name) in [(onnx, MODEL_FILE), (alphabet, ALPHABET_FILE)] {
                let (_sha, temp) = stage_into_vision_dir(&src, name)?;
                out.push((temp, crate::paths::vision_models_dir().join(name)));
            }
            Ok(out)
        },
    )
    .await
    .map_err(|e| format!("kopiowanie artefaktów OCR: {e}"))?
    .map_err(|e| format!("kopiowanie artefaktów OCR: {e:#}"))?;

    for (temp, final_path) in &staged {
        if let Err(e) = std::fs::rename(temp, final_path) {
            // Sprzątamy wszystkie stage'e - częściowa promocja jest gorsza niż brak.
            for (t, _) in &staged {
                let _ = std::fs::remove_file(t);
            }
            return Err(format!(
                "promocja {} nieudana: {e}",
                final_path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }
    Ok(())
}

#[handler(variant = "MlStudioVisionModelPublishRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_vision_model_publish(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::VisionModelPublishRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioVisionModelPublishRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let model = repository::get_model(&payload.model_id)
        .map_err(db_err)?
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "model not found"))?;
    require_project_editor(&org.user_id, &model.project_id)?;

    let respond = |ok: bool, error: Option<String>| {
        Ok(MessageBody::MlStudioBody(
            MlStudioPayload::VisionModelPublishResponse(
                tentaflow_protocol::MlStudioVisionModelPublishResponse { ok, error },
            ),
        ))
    };

    let metrics: serde_json::Value = serde_json::from_str(&model.metrics_json)
        .map_err(|e| ProtocolError::internal(format!("stored metrics corrupt: {}", e)))?;

    // The ONNX artifact lives on the node that trained the model - model files
    // never sync, so publish must run there (the registry ROW then replicates
    // and other nodes reach inference through the mesh camera_cv forward).
    let local_node = ctx.state.local_node_id.to_string();
    if let Some(node) = metrics
        .get("node_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != local_node)
    {
        return respond(
            false,
            Some(format!(
                "artefakty modelu żyją na nodzie '{node}' - uruchom publikację na tym nodzie"
            )),
        );
    }

    // Czytnik OCR NIE idzie przez rejestr vision: runtime (`vision::adr_ocr`)
    // ładuje go po STAŁYCH nazwach plików z katalogu modeli wizji, nie po nazwie
    // w rejestrze ani aliasie. Publikacja to więc podmiana tych dwóch plików -
    // model bez alfabetu jest bezużyteczny, więc lecą razem.
    if model.framework == "ocr-crnn" {
        // Apple nie ma tego czytnika: `vision::adr_ocr` jest tam wycięty
        // (`cfg(not(macos|ios))`), bo OCR pokrywa `apple_ocr`. Podmiana plików nie
        // miałaby czego uruchomić, więc odmawiamy wprost zamiast zapisywać model,
        // którego nic nie wczyta.
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            return respond(
                false,
                Some(
                    "czytnik ADR nie jest dostępny na macOS/iOS (OCR idzie przez apple_ocr) \
                     - opublikuj go na nodzie z tą ścieżką wizji"
                        .to_string(),
                ),
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            return match publish_ocr_reader(&metrics).await {
                Ok(()) => {
                    places::text_reader_changed(&ctx.state.db, &model.model_id, &by(ctx, org));
                    // Proces trzyma silnik w cache; bez zrzucenia go operator
                    // widziałby sukces i stare odczyty aż do restartu.
                    crate::vision::adr_ocr::invalidate();
                    respond(true, None)
                }
                Err(e) => respond(false, Some(e)),
            };
        }
    }

    // Nazwa w rejestrze staje się nazwą pliku na dysku - waliduj regułą repozytorium
    // ZANIM ruszy eksport czy zapis, żeby `../x` nigdy nie doszło do `Path::join`.
    // Sprawdzane dopiero tutaj, bo tor OCR wyżej rejestru w ogóle nie używa (ładuje
    // się po stałych nazwach plików) i nie ma po co wymagać od niego nazwy.
    if let Err(e) = crate::db::repository::validate_vision_model_name(&payload.model_name) {
        return respond(false, Some(e));
    }

    let (expected_op, contract) = match model.framework.as_str() {
        "rfdetr" => ("detect", "rfdetr"),
        "classifier-timm" => ("classify", "softmax"),
        other => {
            return respond(
                false,
                Some(format!(
                    "framework '{other}' nie jest publikowalny do rejestru vision"
                )),
            )
        }
    };
    if payload.op != expected_op {
        return respond(
            false,
            Some(format!(
                "model '{}' publikuje się jako op '{}', nie '{}'",
                model.name, expected_op, payload.op
            )),
        );
    }

    let (onnx_path, sidecar) = match locate_or_export_onnx(&ctx.state.db, &by(ctx, org), &model, &metrics).await {
        Ok(v) => v,
        Err(e) => return respond(false, Some(e)),
    };

    let resolution = match (expected_op, sidecar.resolution, sidecar.image_size) {
        ("detect", Some(r), _) => r,
        ("classify", _, Some(s)) => s,
        _ => {
            return respond(
                false,
                Some("classes.json obok ONNX nie zawiera rozdzielczości wejścia".to_string()),
            )
        }
    };
    // Both training pipelines normalize with the ImageNet transform; encode it
    // explicitly so the runner never has to guess.
    let preprocess_json = serde_json::json!({
        "resolution": resolution,
        "mean": [0.485, 0.456, 0.406],
        "std": [0.229, 0.224, 0.225],
        "layout": "nchw",
    })
    .to_string();

    // Stage the ONNX as a temp file first; the final registry file name only
    // appears after the DB transaction (row + optional alias) commits, so a
    // failed registration never leaves a half-published file behind.
    let file_name = format!("{}.onnx", payload.model_name);
    let (sha256, temp_path) = {
        let src = onnx_path.clone();
        let file_name = file_name.clone();
        match tokio::task::spawn_blocking(move || stage_into_vision_dir(&src, &file_name))
            .await
            .map_err(|e| ProtocolError::internal(format!("copy task: {e}")))?
        {
            Ok(v) => v,
            Err(e) => return respond(false, Some(format!("kopiowanie ONNX: {e:#}"))),
        }
    };

    let alias = payload
        .alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let row = crate::db::repository::VisionModelRow {
        model_name: payload.model_name.clone(),
        op: expected_op.to_string(),
        file_name: file_name.clone(),
        sha256,
        classes_json: serde_json::to_string(&sidecar.classes).unwrap_or_else(|_| "[]".to_string()),
        preprocess_json,
        output_contract: contract.to_string(),
        source: "trained".to_string(),
        default_threshold: payload.threshold,
        org_id: org.org_id.clone(),
        project_id: Some(model.project_id.clone()),
        source_model_id: Some(model.model_id.clone()),
        created_at: 0,
        updated_at: 0,
    };
    // Registry row and alias mutate in ONE transaction (see
    // `register_vision_model`) - a concurrent delete cannot interleave between
    // them and leave the alias pointing at a deleted model.
    if let Err(e) = crate::db::repository::register_vision_model(&ctx.state.db, &row, alias) {
        let _ = std::fs::remove_file(&temp_path);
        return respond(false, Some(e.to_string()));
    }
    let final_path = crate::paths::vision_models_dir().join(&file_name);
    if let Err(e) = std::fs::rename(&temp_path, &final_path) {
        // The row is committed but the file is not in place; the onnx-cv
        // reconciler skips file-less rows, so nothing broken is advertised.
        let _ = std::fs::remove_file(&temp_path);
        return respond(false, Some(format!("promocja pliku ONNX nieudana: {e}")));
    }
    places::vision_changed(&ctx.state.db, &row.model_name, &by(ctx, org));
    if let Some(alias) = alias {
        places::alias_changed(&ctx.state.db, alias, &by(ctx, org));
    }

    if alias.is_some() {
        // Alias committed with the row - refresh the router cache/catalog; the
        // ledger capture written in the same transaction carries it to peers.
        crate::services::models::refresh_router_aliases(&ctx.state.router);
    }

    crate::services::onnx_cv_service::reconcile_and_announce(&ctx.state);
    respond(true, None)
}

#[handler(variant = "MlStudioVisionModelsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_vision_models_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    match req {
        MessageBody::MlStudioBody(MlStudioPayload::VisionModelsListRequest(_)) => {}
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioVisionModelsListRequest",
            ))
        }
    }
    let org = require_read(ctx)?;
    let models = crate::db::repository::list_vision_models(&ctx.state.db, Some(&org.org_id))
        .map_err(|e| ProtocolError::internal(format!("vision models list: {e:#}")))?
        .into_iter()
        .map(|r| tentaflow_protocol::MlStudioVisionModelInfo {
            classes: serde_json::from_str(&r.classes_json).unwrap_or_default(),
            model_name: r.model_name,
            op: r.op,
            file_name: r.file_name,
            sha256: r.sha256,
            source: r.source,
            default_threshold: r.default_threshold,
            created_at: r.created_at,
        })
        .collect();
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::VisionModelsListResponse(
            tentaflow_protocol::MlStudioVisionModelsListResponse { models },
        ),
    ))
}

#[handler(variant = "MlStudioVisionModelDeleteRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_vision_model_delete(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::VisionModelDeleteRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioVisionModelDeleteRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let respond = |ok: bool, error: Option<String>| {
        Ok(MessageBody::MlStudioBody(
            MlStudioPayload::VisionModelDeleteResponse(
                tentaflow_protocol::MlStudioVisionModelDeleteResponse { ok, error },
            ),
        ))
    };
    // Provenance-based authorization (mirror of publish): a row published from
    // an ML Studio project may be deleted by that project's owner and editors; rows
    // without provenance (imported/synced) fall back to admin-only.
    let existing = crate::db::repository::get_vision_model(&ctx.state.db, &payload.model_name)
        .map_err(|e| ProtocolError::internal(format!("vision model read: {e:#}")))?
        .filter(|r| r.org_id == org.org_id);
    let Some(existing) = existing else {
        return respond(
            false,
            Some(format!("vision model not found: {}", payload.model_name)),
        );
    };
    match existing.project_id.as_deref() {
        Some(project_id) => require_project_editor(&org.user_id, project_id)?,
        None => {
            let pool = crate::db::global_pool()
                .ok_or_else(|| ProtocolError::internal("core user directory unavailable"))?;
            let is_admin = crate::db::repository::get_user_role(&pool, &org.user_id)
                .map_err(db_err)?
                .map(|(_, is_admin)| is_admin)
                .unwrap_or(false);
            if !is_admin {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::PolicyDenied,
                    "only an administrator may delete a model that comes from no project",
                )
                .because(ADMIN_ONLY, NO_PARAMS));
            }
        }
    }
    let deleted = match crate::db::repository::delete_vision_model(
        &ctx.state.db,
        &payload.model_name,
        Some(&org.org_id),
    ) {
        Ok(row) => row,
        Err(e) => return respond(false, Some(e.to_string())),
    };
    places::vision_changed(&ctx.state.db, &payload.model_name, &by(ctx, org));
    // Remove the local ONNX only when no other registry row shares the file
    // (e.g. the same export published under two names).
    let still_referenced = crate::db::repository::list_vision_models_all(&ctx.state.db)
        .map(|rows| rows.iter().any(|r| r.file_name == deleted.file_name))
        .unwrap_or(true);
    if !still_referenced {
        let path = crate::paths::vision_models_dir().join(&deleted.file_name);
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("vision model delete: remove {}: {e}", path.display());
            }
        }
        let trt_cache = crate::paths::vision_models_dir()
            .join("trt-cache")
            .join(&deleted.model_name);
        let _ = std::fs::remove_dir_all(trt_cache);
    }
    crate::services::onnx_cv_service::reconcile_and_announce(&ctx.state);
    respond(true, None)
}

/// Wmergowuje `export_status="running"` w istniejące metryki modelu, zerując
/// pola wyniku poprzedniego eksportu (ponowny eksport zaczyna od czysta).
fn set_export_status_running(metrics: &serde_json::Value) -> String {
    let mut root = match metrics {
        serde_json::Value::Object(map) => serde_json::Value::Object(map.clone()),
        _ => serde_json::json!({}),
    };
    let obj = root.as_object_mut().expect("root is an object");
    obj.insert("export_status".to_string(), serde_json::json!("running"));
    obj.insert("gguf_path".to_string(), serde_json::Value::Null);
    obj.insert("gguf_size_bytes".to_string(), serde_json::Value::Null);
    obj.insert("export_error".to_string(), serde_json::Value::Null);
    // Nowy eksport unieważnia poprzedni deployment: stary serwis (jeśli żyje)
    // serwuje NIEAKTUALNY artefakt. Czyścimy linkage inferencji, żeby rekoncyliacja
    // nie raportowała starego deployu jako bieżącego ani nie kierowała tam chatu.
    for key in [
        "inference_status",
        "inference_model_name",
        "inference_model_file",
        "inference_node",
    ] {
        obj.remove(key);
    }
    root.to_string()
}

// =============================================================================
// Project export / import + recordings import - dispatch glue over the core
// modules `project_archive` (export/import as a self-contained ZIP) and
// `import_recordings` (TentaVision frames → recognition dataset).
// =============================================================================

/// Signed-URL lifetime for a finished export archive. Matches the export
/// retention window so a link never outlives the file it points at.
const EXPORT_URL_TTL_SECS: u64 = 7 * 24 * 3600;
/// Export archives are deleted after this age (== the max signed-URL TTL).
const EXPORT_RETENTION: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

// Upload staging caps for a streamed-to-disk project import archive. Distinct
// from `UPLOAD_ACCUM`/`STAGE_ACCUM`: no chunk bytes are ever held in RAM.
const MAX_ARCHIVE_UPLOAD_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const MAX_ARCHIVE_UPLOAD_CHUNKS: u32 = 200_000;
const ARCHIVE_UPLOAD_TTL: std::time::Duration = std::time::Duration::from_secs(6 * 3600);
const ARCHIVE_CONSUMED_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
const MAX_ARCHIVE_UPLOADS_PER_USER: usize = 2;

/// One in-flight (or recently consumed) import upload. Holds NO payload bytes -
/// each chunk is appended straight to `path` on disk. `next_seq` is the strict
/// sequential cursor; `last_chunk_len` guards the idempotent re-send of the
/// previous chunk; `consumed` is set once `apply` handed the file to an import
/// job so the file survives until the consumed TTL and can no longer be reused.
struct ArchiveUpload {
    owner_user_id: String,
    display_filename: String,
    path: std::path::PathBuf,
    total_chunks: u32,
    next_seq: u32,
    received_bytes: u64,
    last_chunk_len: usize,
    consumed: bool,
    last_touch: std::time::Instant,
}

static ARCHIVE_UPLOADS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, ArchiveUpload>>,
> = std::sync::OnceLock::new();

fn archive_uploads() -> &'static std::sync::Mutex<std::collections::HashMap<String, ArchiveUpload>>
{
    ARCHIVE_UPLOADS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

// job_id → export_ref, so the status handler can build the download path and
// mint the signed URL for a finished export (the core progress map carries only
// project/owner identity, not the archive ref).
static EXPORT_REFS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::OnceLock::new();

fn export_refs() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    EXPORT_REFS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Reduces a client-supplied filename to a safe display string: ASCII
/// alphanumerics plus `.-_ `, capped at 200 chars. Never used as an on-disk
/// name - the staged file is always a server-generated `mlsimp_<uuid>`.
fn sanitize_display_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
        .take(200)
        .collect();
    let trimmed = cleaned.trim().to_string();
    if trimmed.is_empty() {
        "archive.zip".to_string()
    } else {
        trimmed
    }
}

/// Appends one chunk to the on-disk staging file. Called under the uploads
/// mutex so the file offset stays consistent with the `next_seq` invariant.
fn append_archive_chunk(path: &std::path::Path, bytes: &[u8]) -> Result<(), ProtocolError> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| ProtocolError::internal(format!("open staging file: {e}")))?;
    f.write_all(bytes)
        .map_err(|e| ProtocolError::internal(format!("append chunk: {e}")))?;
    Ok(())
}

/// Evicts stale uploads (deleting their temp files) and sweeps the staging dir
/// for files orphaned by a restart (the map is in-memory only). Run on every
/// chunk, under the uploads mutex.
fn reap_archive_uploads(map: &mut std::collections::HashMap<String, ArchiveUpload>) {
    let now = std::time::Instant::now();
    let stale: Vec<String> = map
        .iter()
        .filter(|(_, e)| {
            let ttl = if e.consumed {
                ARCHIVE_CONSUMED_TTL
            } else {
                ARCHIVE_UPLOAD_TTL
            };
            now.duration_since(e.last_touch) >= ttl
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        if let Some(e) = map.remove(&id) {
            let _ = std::fs::remove_file(&e.path);
        }
    }

    // A restart loses the map but not the files: delete any `mlsimp_*` in the
    // staging dir that no live entry references.
    let referenced: std::collections::HashSet<std::path::PathBuf> =
        map.values().map(|e| e.path.clone()).collect();
    if let Ok(rd) = std::fs::read_dir(crate::paths::ml_studio_import_staging_dir()) {
        for entry in rd.flatten() {
            let p = entry.path();
            let is_ours = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("mlsimp_"))
                .unwrap_or(false);
            if is_ours && !referenced.contains(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// Deletes export archives older than the retention window. Run on export start
/// so finished-but-abandoned archives never accumulate on the cache disk.
fn reap_export_archives() {
    let now = std::time::SystemTime::now();
    if let Ok(rd) = std::fs::read_dir(crate::paths::ml_studio_exports_dir()) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("zip") {
                continue;
            }
            if let Ok(age) = entry
                .metadata()
                .and_then(|m| m.modified())
                .and_then(|modified| now.duration_since(modified).map_err(std::io::Error::other))
            {
                if age >= EXPORT_RETENTION {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
}

#[handler(variant = "MlStudioProjectExportStartRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_export_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectExportStartRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectExportStartRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_owner(&org.user_id, &payload.project_id)?;
    reap_export_archives();

    let export_ref = format!("mlsexp_{}", uuid::Uuid::new_v4());
    let dest = crate::api::ml_studio_export::export_archive_path(&export_ref);
    let opts = project_archive::ExportOptions {
        include_models: payload.include_models,
        include_history: payload.include_history,
    };
    let export = if payload.speech_only {
        project_archive::ExportKind::Speech
    } else {
        project_archive::ExportKind::Project(opts)
    };
    let job_id = project_archive::spawn_export(
        payload.project_id.clone(),
        org.user_id.clone(),
        &ctx.state.local_node_id,
        export,
        dest,
    )
    .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    export_refs()
        .lock()
        .unwrap()
        .insert(job_id.clone(), export_ref);

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectExportStartResponse(
            tentaflow_protocol::MlStudioProjectExportStartResponse { job_id },
        ),
    ))
}

#[handler(variant = "MlStudioProjectExportStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_export_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectExportStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectExportStatusRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    // Authorize on the job's stored owner - never the bare job id.
    let progress = project_archive::job_progress(&payload.job_id)
        .filter(|p| p.owner_user_id == org.user_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "export job not found"))?;

    let mut export_ref: Option<String> = None;
    let mut signed_url: Option<String> = None;
    let mut archive_bytes: Option<u64> = None;
    if progress.status == "succeeded" {
        if let Some(ref_id) = export_refs().lock().unwrap().get(&payload.job_id).cloned() {
            let path = crate::api::ml_studio_export::export_archive_path(&ref_id);
            if path.is_file() {
                let issuer = crate::services::ml_studio_export_url_issuer();
                match issuer.issue(ref_id.clone(), EXPORT_URL_TTL_SECS) {
                    Ok(signed) => {
                        signed_url = Some(format!(
                            "/ml-studio/exports/{}?{}",
                            ref_id,
                            signed.query_string()
                        ));
                    }
                    Err(e) => {
                        tracing::warn!("ml studio export mint signed url failed: {e}");
                    }
                }
                archive_bytes = Some(progress.bytes_done);
                export_ref = Some(ref_id);
            }
        }
    }

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectExportStatusResponse(
            tentaflow_protocol::MlStudioProjectExportStatusResponse {
                status: progress.status,
                phase: progress.phase,
                files_total: progress.files_total,
                files_done: progress.files_done,
                bytes_total: progress.bytes_total,
                bytes_done: progress.bytes_done,
                error: progress.error,
                export_ref,
                signed_url,
                archive_bytes,
            },
        ),
    ))
}

#[handler(variant = "MlStudioProjectImportUploadChunkRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_import_upload_chunk(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectImportUploadChunkRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectImportUploadChunkRequest",
            ))
        }
    };
    let org = require_write(ctx)?;

    if payload.upload_id.trim().is_empty() || payload.upload_id.len() > 128 {
        return Err(ProtocolError::bad_request("invalid upload_id"));
    }
    if payload.total_chunks == 0 || payload.total_chunks > MAX_ARCHIVE_UPLOAD_CHUNKS {
        return Err(ProtocolError::bad_request("invalid total_chunks"));
    }
    if payload.seq >= payload.total_chunks {
        return Err(ProtocolError::bad_request("chunk seq out of range"));
    }

    let (received_chunks, received_bytes, complete) = {
        let mut map = archive_uploads().lock().unwrap();
        reap_archive_uploads(&mut map);

        let chunk_len = payload.bytes.len();
        match map.get_mut(&payload.upload_id) {
            Some(entry) => {
                // A foreign-owned id must look exactly like an unknown one.
                if entry.owner_user_id != org.user_id {
                    return Err(ProtocolError::new(
                        ProtocolErrorCode::NotFound,
                        "upload not found",
                    ));
                }
                if entry.consumed {
                    return Err(ProtocolError::bad_request("upload already consumed"));
                }
                if entry.total_chunks != payload.total_chunks {
                    return Err(ProtocolError::bad_request(
                        "total_chunks mismatch for upload_id",
                    ));
                }
                if payload.seq == entry.next_seq {
                    if entry.received_bytes + chunk_len as u64 > MAX_ARCHIVE_UPLOAD_BYTES {
                        return Err(ProtocolError::bad_request("upload exceeds size limit"));
                    }
                    append_archive_chunk(&entry.path, &payload.bytes)?;
                    entry.next_seq += 1;
                    entry.received_bytes += chunk_len as u64;
                    entry.last_chunk_len = chunk_len;
                    entry.last_touch = std::time::Instant::now();
                } else if entry.next_seq > 0 && payload.seq == entry.next_seq - 1 {
                    // Idempotent re-send of the previous chunk: length-checked, never
                    // appended a second time.
                    if chunk_len != entry.last_chunk_len {
                        return Err(ProtocolError::bad_request("resend length mismatch"));
                    }
                    entry.last_touch = std::time::Instant::now();
                } else {
                    return Err(ProtocolError::bad_request("out-of-order chunk (hole)"));
                }
                (
                    entry.next_seq,
                    entry.received_bytes,
                    entry.next_seq == entry.total_chunks,
                )
            }
            None => {
                // A new transfer must start at seq 0.
                if payload.seq != 0 {
                    return Err(ProtocolError::new(
                        ProtocolErrorCode::NotFound,
                        "upload not found",
                    ));
                }
                let non_consumed = map
                    .values()
                    .filter(|e| e.owner_user_id == org.user_id && !e.consumed)
                    .count();
                if non_consumed >= MAX_ARCHIVE_UPLOADS_PER_USER {
                    return Err(ProtocolError::bad_request(
                        "too many concurrent import uploads - finish or cancel one first",
                    ));
                }
                if chunk_len as u64 > MAX_ARCHIVE_UPLOAD_BYTES {
                    return Err(ProtocolError::bad_request("upload exceeds size limit"));
                }
                let staging = crate::paths::ml_studio_import_staging_dir();
                std::fs::create_dir_all(&staging)
                    .map_err(|e| ProtocolError::internal(format!("staging dir: {e}")))?;
                let path = staging.join(format!("mlsimp_{}", uuid::Uuid::new_v4()));
                std::fs::File::create(&path)
                    .map_err(|e| ProtocolError::internal(format!("create staging file: {e}")))?;
                append_archive_chunk(&path, &payload.bytes)?;
                let entry = ArchiveUpload {
                    owner_user_id: org.user_id.clone(),
                    display_filename: sanitize_display_filename(&payload.filename),
                    path,
                    total_chunks: payload.total_chunks,
                    next_seq: 1,
                    received_bytes: chunk_len as u64,
                    last_chunk_len: chunk_len,
                    consumed: false,
                    last_touch: std::time::Instant::now(),
                };
                let out = (
                    entry.next_seq,
                    entry.received_bytes,
                    entry.next_seq == entry.total_chunks,
                );
                map.insert(payload.upload_id.clone(), entry);
                out
            }
        }
    };

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectImportUploadChunkResponse(
            tentaflow_protocol::MlStudioProjectImportUploadChunkResponse {
                upload_id: payload.upload_id.clone(),
                received_chunks,
                received_bytes,
                complete,
            },
        ),
    ))
}

#[handler(variant = "MlStudioProjectImportUploadStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_import_upload_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectImportUploadStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectImportUploadStatusRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let map = archive_uploads().lock().unwrap();
    // Unknown OR foreign-owned → the same zeroed `exists: false`, so one user's
    // transfer is never revealed to another.
    let resp = match map.get(&payload.upload_id) {
        Some(e) if e.owner_user_id == org.user_id => {
            tentaflow_protocol::MlStudioProjectImportUploadStatusResponse {
                upload_id: payload.upload_id.clone(),
                received_chunks: e.next_seq,
                received_bytes: e.received_bytes,
                total_chunks: e.total_chunks,
                complete: e.next_seq == e.total_chunks,
                exists: true,
            }
        }
        _ => tentaflow_protocol::MlStudioProjectImportUploadStatusResponse {
            upload_id: payload.upload_id.clone(),
            received_chunks: 0,
            received_bytes: 0,
            total_chunks: 0,
            complete: false,
            exists: false,
        },
    };
    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectImportUploadStatusResponse(resp),
    ))
}

#[handler(variant = "MlStudioProjectImportPreviewRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_import_preview(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectImportPreviewRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectImportPreviewRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let path = {
        let map = archive_uploads().lock().unwrap();
        match map.get(&payload.upload_id) {
            Some(e) if e.owner_user_id == org.user_id => e.path.clone(),
            _ => {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::NotFound,
                    "upload not found",
                ))
            }
        }
    };

    let preview = project_archive::preview(&path)
        .map_err(|e| ProtocolError::bad_request(format!("nie można odczytać archiwum: {e:#}")))?;

    let datasets = preview
        .datasets
        .into_iter()
        .map(|d| tentaflow_protocol::MlStudioImportDatasetInfo {
            dataset_id: d.dataset_id,
            name: d.name,
            image_count: d.image_count,
            annotation_count: d.annotation_count,
        })
        .collect();
    let missing_artifacts = preview
        .missing_artifacts
        .into_iter()
        .map(|m| tentaflow_protocol::MlStudioImportMissingArtifact {
            reason: format!("brak artefaktu ({}/{})", m.kind, m.run_id),
            path: m.expected_path,
        })
        .collect();

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectImportPreviewResponse(
            tentaflow_protocol::MlStudioProjectImportPreviewResponse {
                project_name: preview.project_name,
                project_type: preview.project_type,
                datasets,
                classes: preview.classes,
                has_models: preview.has_models,
                has_history: preview.has_history,
                total_uncompressed_bytes: preview.total_uncompressed_bytes,
                missing_artifacts,
                archive_version: preview.version,
            },
        ),
    ))
}

#[handler(variant = "MlStudioProjectImportApplyRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_import_apply(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectImportApplyRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectImportApplyRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let (path, display_filename) = {
        let map = archive_uploads().lock().unwrap();
        match map.get(&payload.upload_id) {
            Some(e) if e.owner_user_id == org.user_id => {
                if e.consumed {
                    return Err(ProtocolError::bad_request("upload already consumed"));
                }
                (e.path.clone(), e.display_filename.clone())
            }
            _ => {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::NotFound,
                    "upload not found",
                ))
            }
        }
    };

    let mode = match payload.mode.as_str() {
        "new_project" => project_archive::ImportMode::NewProject {
            name_override: payload
                .name_override
                .clone()
                .filter(|s| !s.trim().is_empty()),
        },
        "merge" => {
            let project_id = payload
                .target_project_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    ProtocolError::bad_request("merge mode requires target_project_id")
                })?;
            let dataset_id = payload
                .target_dataset_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    ProtocolError::bad_request("merge mode requires target_dataset_id")
                })?;
            require_project_editor(&org.user_id, &project_id)?;
            project_archive::ImportMode::MergeInto {
                project_id,
                dataset_id,
            }
        }
        other => {
            return Err(ProtocolError::bad_request(format!(
                "unknown import mode: {other} (expected new_project|merge)"
            )))
        }
    };

    // The org is the caller's session org - NEVER the one recorded in the archive.
    let job_id = project_archive::spawn_import(
        path,
        mode,
        org.user_id.clone(),
        org.org_id.clone(),
        &ctx.state.local_node_id,
    )
    .map_err(|e| ProtocolError::bad_request(e.to_string()))?;
    tracing::info!(
        upload_id = %payload.upload_id,
        file = %display_filename,
        job_id = %job_id,
        "ml studio project import started"
    );

    // Mark consumed so the file survives for the running import, can no longer be
    // reused or cancelled, and is reaped after the consumed TTL.
    if let Some(e) = archive_uploads()
        .lock()
        .unwrap()
        .get_mut(&payload.upload_id)
    {
        e.consumed = true;
        e.last_touch = std::time::Instant::now();
    }

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectImportApplyResponse(
            tentaflow_protocol::MlStudioProjectImportApplyResponse { job_id },
        ),
    ))
}

#[handler(variant = "MlStudioProjectImportStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_import_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectImportStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectImportStatusRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let progress = project_archive::job_progress(&payload.job_id)
        .filter(|p| p.owner_user_id == org.user_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "import job not found"))?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::ProjectImportStatusResponse(
            tentaflow_protocol::MlStudioProjectImportStatusResponse {
                status: progress.status,
                phase: progress.phase,
                files_total: progress.files_total,
                files_done: progress.files_done,
                bytes_total: progress.bytes_total,
                bytes_done: progress.bytes_done,
                error: progress.error,
            },
        ),
    ))
}

#[handler(variant = "MlStudioProjectImportCancelRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_project_import_cancel(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::ProjectImportCancelRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioProjectImportCancelRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    let mut map = archive_uploads().lock().unwrap();
    match map.get(&payload.upload_id) {
        Some(e) if e.owner_user_id == org.user_id => {
            if e.consumed {
                return Err(ProtocolError::bad_request(
                    "upload already consumed - cannot cancel",
                ));
            }
            let path = e.path.clone();
            map.remove(&payload.upload_id);
            let _ = std::fs::remove_file(&path);
            Ok(MessageBody::MlStudioBody(
                MlStudioPayload::ProjectImportCancelResponse(
                    tentaflow_protocol::MlStudioProjectImportCancelResponse { cancelled: true },
                ),
            ))
        }
        _ => Err(ProtocolError::new(
            ProtocolErrorCode::NotFound,
            "upload not found",
        )),
    }
}

/// TTL for the signed clip-preview `/frames/` URLs. Long enough that the import
/// modal can stay open and lazy-load thumbnails as the user scrolls.
#[cfg(feature = "camera")]
const RECORDING_THUMB_TTL_SECS: u64 = 3600;

#[handler(variant = "MlStudioRecordingsListRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn ml_studio_recordings_list(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecordingsListRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecordingsListRequest",
            ))
        }
    };
    let org = require_write(ctx)?;

    // Remote source: list a PAIRED node's recordings over the mesh. Both sides
    // carry unix MILLISECONDS, so no conversion is needed, and the remote item maps
    // onto the SAME `MlStudioRecordingItem`. A value equal to the local node id
    // falls through to the local path below.
    if let Some(node) = payload
        .source_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if crate::sync::runtime::local_node_id().as_deref() != Some(node) {
            let filters = crate::mesh::recordings_pull::RemoteRecordingFilters {
                camera_id: payload
                    .camera_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string),
                date_from_ms: payload.date_from_ms,
                date_to_ms: payload.date_to_ms,
                limit: payload.limit.clamp(1, 1000),
            };
            let items = crate::mesh::recordings_pull::list_remote(node, filters)
                .await
                .map_err(|e| {
                    ProtocolError::internal(format!(
                        "nie udało się pobrać listy nagrań z wybranego węzła: {e:#}"
                    ))
                })?
                .into_iter()
                // Clips only, mirroring the local path; a remote node serves its
                // own `/frames/` surface so no cross-node preview URL is minted.
                .filter(|r| r.kind == "segment")
                .map(|r| tentaflow_protocol::MlStudioRecordingItem {
                    recording_ref: r.recording_ref,
                    kind: r.kind,
                    camera_id: r.camera_id,
                    created_at: r.created_at_ms,
                    duration_ms: r.duration_ms,
                    file_size_bytes: r.file_size_bytes,
                    plate_text: r.plate_text,
                    adr_text: r.adr_text,
                    thumb_url: None,
                    camera_name: r.camera_name,
                })
                .collect();
            return Ok(MessageBody::MlStudioBody(
                MlStudioPayload::RecordingsListResponse(
                    tentaflow_protocol::MlStudioRecordingsListResponse { items },
                ),
            ));
        }
    }

    #[cfg(feature = "camera")]
    {
        let pool = crate::db::global_pool()
            .ok_or_else(|| ProtocolError::internal("recordings database unavailable"))?;
        let limit = payload.limit.clamp(1, 1000);
        let camera_id = payload
            .camera_id
            .as_deref()
            .filter(|s| !s.trim().is_empty());
        // Wire timestamps are unix MILLISECONDS; the recordings table is SECONDS.
        let created_from = payload.date_from_ms.map(|ms| ms / 1000);
        let created_to = payload.date_to_ms.map(|ms| ms / 1000);
        // Frame import only makes sense for video clips; snapshots (single OCR
        // frames) are excluded so they don't crowd out clips under the row limit.
        let filters = crate::db::repository::RecordingListFilters {
            owner_addon_id: None,
            kind: Some("segment"),
            camera_id,
            created_from,
            created_to,
            plate: None,
            adr: None,
        };
        // Recordings are node-global (no project scope); the org boundary stays.
        let rows =
            crate::db::repository::list_recordings(&pool, Some(&org.org_id), &filters, limit)
                .map_err(db_err)?;
        let names = crate::db::repository::camera_display_names(&pool).map_err(db_err)?;
        let items = rows
            .into_iter()
            .map(|r| {
                // Representative preview: the full downscaled scene captured at the
                // best plate/ADR read of the event, served through the signed
                // `/frames/<ref>` surface. Falls back to the ADR thumb.
                let thumb_url = r
                    .plate_thumb_ref
                    .as_deref()
                    .or(r.adr_thumb_ref.as_deref())
                    .and_then(|thumb_ref| {
                        crate::services::frame_url_issuer()
                            .issue(thumb_ref.to_string(), RECORDING_THUMB_TTL_SECS)
                            .ok()
                            .map(|url| format!("/frames/{}?{}", thumb_ref, url.query_string()))
                    });
                tentaflow_protocol::MlStudioRecordingItem {
                    camera_name: names.get(&r.camera_id).cloned(),
                    recording_ref: r.recording_ref,
                    kind: r.kind,
                    camera_id: r.camera_id,
                    created_at: r.created_at.saturating_mul(1000),
                    duration_ms: r.duration_ms,
                    file_size_bytes: r.file_size_bytes,
                    plate_text: r.plate_text,
                    adr_text: r.adr_text,
                    thumb_url,
                }
            })
            .collect();
        Ok(MessageBody::MlStudioBody(
            MlStudioPayload::RecordingsListResponse(
                tentaflow_protocol::MlStudioRecordingsListResponse { items },
            ),
        ))
    }
    #[cfg(not(feature = "camera"))]
    {
        let _ = (payload, org);
        Err(ProtocolError::new(
            ProtocolErrorCode::NotImplemented,
            "recordings require the camera module",
        ))
    }
}

#[handler(variant = "MlStudioRecogImportRecordingsRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_import_recordings(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogImportRecordingsRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogImportRecordingsRequest",
            ))
        }
    };
    let org = require_write(ctx)?;
    require_project_editor(&org.user_id, &payload.project_id)?;

    // Resolve `dataset_dir` server-side from the dataset row (never the caller):
    // it must be a recognition dataset whose `raw_data` is its COCO path.
    let dataset = repository::get_dataset(&org.user_id, &payload.dataset_id)
        .map_err(db_err)?
        .filter(|d| d.project_id == payload.project_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "dataset not found"))?;
    require_project_member(&org.user_id, &dataset.project_id)?;
    if dataset.kind != "coco_path" {
        return Err(ProtocolError::bad_request(
            "dataset is not a recognition (coco_path) dataset",
        ));
    }
    let raw = repository::get_dataset_raw(&org.user_id, &payload.dataset_id)
        .map_err(|e| ProtocolError::bad_request(format!("dataset path unavailable: {e:#}")))?;
    let dataset_dir = std::path::PathBuf::from(String::from_utf8_lossy(&raw).trim().to_string());

    // `collision`/`fps` are validated on the wire: a bad policy string fails here,
    // an out-of-range fps fails inside `spawn_import_recordings::validate_spec`.
    let collision = payload
        .collision
        .parse::<import_recordings::CollisionPolicy>()
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;

    let spec = import_recordings::ImportRecordingsSpec {
        dataset_id: payload.dataset_id.clone(),
        project_id: payload.project_id.clone(),
        owner_user_id: org.user_id.clone(),
        dataset_dir,
        recording_refs: payload.recording_refs.clone(),
        fps: payload.fps,
        autolabel: payload.autolabel,
        collision,
        source_node_id: payload
            .source_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    };
    require_project_org(org,&dataset.project_id)?;
    let job = crate::ml_studio::infer::images::ImageJob::new(ctx,org,&dataset.project_id);
    let job_id = import_recordings::spawn_import_recordings(spec,job)
        .map_err(|e| ProtocolError::bad_request(e.to_string()))?;

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogImportRecordingsResponse(
            tentaflow_protocol::MlStudioRecogImportRecordingsResponse { job_id },
        ),
    ))
}

#[handler(variant = "MlStudioRecogImportRecordingsStatusRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_recog_import_recordings_status(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::MlStudioBody(MlStudioPayload::RecogImportRecordingsStatusRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected MlStudioRecogImportRecordingsStatusRequest",
            ))
        }
    };
    let org = require_read(ctx)?;
    let progress = import_recordings::import_progress(&payload.job_id)
        .filter(|p| p.owner_user_id == org.user_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "import job not found"))?;
    require_project_member(&org.user_id, &progress.project_id)?;

    let outcomes = progress
        .outcomes
        .into_iter()
        .map(|o| tentaflow_protocol::MlStudioRecordingOutcome {
            recording_ref: o.recording_ref,
            frames: o.frames,
            detections: o.detections,
            skipped_frames: o.skipped_frames,
            skipped: o.skipped,
        })
        .collect();

    Ok(MessageBody::MlStudioBody(
        MlStudioPayload::RecogImportRecordingsStatusResponse(
            tentaflow_protocol::MlStudioRecogImportRecordingsStatusResponse {
                status: progress.status,
                phase: progress.phase,
                recordings_total: progress.recordings_total as u32,
                recordings_done: progress.recordings_done as u32,
                frames_extracted: progress.frames_extracted,
                frames_labeled: progress.frames_labeled,
                images_added: progress.images_added,
                detections: progress.detections,
                error: progress.error,
                outcomes,
            },
        ),
    ))
}

#[cfg(test)]
mod policy_tests {
    /// Classes are named in the language of the people who label the pictures;
    /// what could step out of a folder is still refused.
    #[test]
    fn a_class_may_be_named_with_letters_of_any_language() {
        for name in ["prawidłowa", "próbka 1", "größe_2", "v1.0-b"] {
            assert!(super::is_valid_ml_name(name), "{name}");
        }
        for name in ["", " ", "..", "a/b", "..\\a", "a\nb", "<b>"] {
            assert!(!super::is_valid_ml_name(name), "{name:?}");
        }
    }

    /// No ML Studio handler may bypass the matrix: every `#[handler]` body in
    /// this file must call `require_read`, `require_write` or (for handlers
    /// with no org-facing surface) at least one of them via a helper. Checked
    /// against the source so a new handler cannot land ungated unnoticed.
    #[test]
    fn every_ml_handler_body_calls_a_matrix_gate() {
        let source = concat!(
            include_str!("ml_studio.rs"),
            include_str!("ml_studio_remote_import.rs")
        );
        let mut ungated = Vec::new();
        let mut rest = source;
        while let Some(pos) = rest.find("#[handler(variant = \"MlStudio") {
            let after = &rest[pos..];
            // The handler body ends at the next handler attribute (or EOF for
            // the last one) - a gate call anywhere in between counts.
            let end = after[1..]
                .find("#[handler(variant = \"MlStudio")
                .map(|i| i + 1)
                .unwrap_or(after.len());
            let block = &after[..end];
            if !block.contains("require_read(") && !block.contains("require_write(") {
                let name_end = block[21..].find('"').map(|i| i + 21).unwrap_or(60);
                ungated.push(block[21..name_end].to_string());
            }
            rest = &after[end..];
        }
        assert!(
            ungated.is_empty(),
            "handlers without a matrix gate call: {ungated:?}"
        );
    }

    /// What a project member may do without the editor role. A handler that is
    /// not on this list must ask for the role itself (or be an administrator's),
    /// so a new operation is closed to viewers until somebody decides otherwise.
    const OPEN_WITHOUT_EDITOR_ROLE: &[&str] = &[
        // Looking at a project.
        "MlStudioProjectDetailRequest",
        "MlStudioProjectMembersListRequest",
        "MlStudioSchemaGetRequest",
        "MlStudioLookupDictsListRequest",
        "MlStudioRecogBuildStatusRequest",
        "MlStudioDatasetsListRequest",
        "MlStudioDatasetProfileRequest",
        "MlStudioDatasetRowsRequest",
        "MlStudioProjectResourcesRequest",
        "MlStudioTrainingRunsListRequest",
        "MlStudioModelsListRequest",
        "MlStudioProjectGrantsListRequest",
        "MlStudioDistillGenerateStatusRequest",
        "MlStudioFtTrainStatusRequest",
        "MlStudioRecogTrainStatusRequest",
        "MlStudioGenericTrainStatusRequest",
        "MlStudioRecogImagesListRequest",
        "MlStudioRecogImageRequest",
        "MlStudioRecogAutolabelStatusRequest",
        "MlStudioFtExportStatusRequest",
        "MlStudioRecogImportRecordingsStatusRequest",
        // No project is named: the caller's own list, a catalogue, a new project.
        "MlStudioProjectsListRequest",
        "MlStudioProjectCreateRequest",
        "MlStudioProjectTypesListRequest",
        "MlStudioServiceModelsListRequest",
        "MlStudioVisionModelsListRequest",
        "MlStudioRecordingsListRequest",
        "MlStudioJobsOverviewRequest",
        // The caller's own transfer, bound to their account; joining an
        // existing project asks for the role when it is applied.
        "MlStudioProjectExportStatusRequest",
        "MlStudioProjectImportUploadChunkRequest",
        "MlStudioProjectImportUploadStatusRequest",
        "MlStudioProjectImportPreviewRequest",
        "MlStudioProjectImportStatusRequest",
        "MlStudioProjectImportCancelRequest",
        "MlStudioRemoteImportPreviewRequest",
        "MlStudioRemoteImportStartRequest",
        "MlStudioRemoteImportStatusRequest",
    ];

    #[test]
    fn an_operation_is_closed_to_viewers_unless_it_is_listed() {
        let mut open = Vec::new();
        for source in [
            include_str!("ml_studio.rs"),
            include_str!("ml_studio_remote_import.rs"),
        ] {
            for block in source.split("#[handler(variant = \"").skip(1) {
                let (variant, rest) = block.split_once('"').expect("variant name");
                // The helpers between two handlers are not a gate of the first.
                let body = rest.split("\n}\n").next().unwrap_or(rest);
                let gated = ["require_project_editor(", "require_project_owner("]
                    .iter()
                    .any(|gate| body.contains(gate))
                    || body.contains("#[policy(Admin)]");
                if !gated {
                    open.push(variant.to_string());
                }
            }
        }
        let mut listed: Vec<String> = OPEN_WITHOUT_EDITOR_ROLE
            .iter()
            .map(|v| v.to_string())
            .collect();
        open.sort();
        listed.sort();
        assert_eq!(open, listed);
    }
}

#[handler(variant = "MlStudioSpeechRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn ml_studio_speech(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::MlStudioBody(MlStudioPayload::SpeechRequest { command_json }) = req else {
        return Err(ProtocolError::bad_request("expected MlStudioSpeechRequest"));
    };
    let org = require_write(ctx)?;
    let command = serde_json::from_str::<crate::ml_studio::speech::Command>(command_json)
        .map_err(|_| ProtocolError::bad_request("Invalid speech command"))?;
    if let Some(project) = command.project() {
        require_project_editor(&org.user_id, project)?;
    }
    let result = crate::ml_studio::speech::execute(ctx, org, command).map_err(|error| {
        error
            .downcast::<crate::compliance::governance::Error>()
            .map_or_else(|error| ProtocolError::bad_request(error.to_string()), Into::into)
    })?;
    Ok(MessageBody::MlStudioBody(MlStudioPayload::SpeechResponse {
        result_json: result.to_string(),
    }))
}

#[cfg(test)]
mod orphan_tests {
    use super::*;

    /// The console asks for the state of a training right after it starts, before its task runs.
    #[test]
    fn only_a_training_from_before_the_restart_is_closed() {
        let home = tempfile::tempdir().unwrap();
        // The pool is global: whichever test opens it first keeps its file for all the others.
        crate::ml_studio::db::init(&home.path().join("ml_studio.db")).unwrap();
        std::mem::forget(home);
        let run = "orphan-check";
        repository::create_training_run(run, run, "{}", "d").unwrap();
        let asked = || {
            let mut row = repository::get_training_run(run).unwrap().unwrap();
            reconcile_orphan_local_run(&mut row, Some("here"), "here");
            row.status
        };
        assert_eq!(asked(), "running");
        crate::ml_studio::live_view::forget_local_run(run);
        assert_eq!(asked(), "failed");
    }
}

#[cfg(test)]
#[path = "ml_studio_role_tests.rs"]
mod role_tests;
