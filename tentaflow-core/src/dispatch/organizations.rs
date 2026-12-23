// =============================================================================
// File: dispatch/organizations.rs - the page "Organizations": the list, adding
//       one, its members, and deleting one with its data on every node
// =============================================================================
// For the administrator of the platform (`#[policy(Admin)]`). Deleting is in
// `services::org`; this file asks the other nodes what they have of an
// organization and how far their own clearing is.
//
// A node is asked with `ReqOrganizationsOnNode`, forwarded like every request to
// another node. One that cannot be reached is shown as off and does not stop a
// deletion: it clears its data when it comes back. One whose build does not know
// the question cannot clear anything, so the deletion is refused until it is
// updated (`BUS_FEATURE_ERASURE_STATUS`).
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    IamPayload as P, MessageBody, OrganizationBlocker, OrganizationData, OrganizationDatabase,
    OrganizationDeletionPreview, OrganizationDeletionProgress, OrganizationDeletionState,
    OrganizationMember, OrganizationNode, OrganizationOnNode, OrganizationOverview, ProtocolError,
    ProtocolErrorCode,
};

use super::state::AppState;
use super::{app_route, HandlerContext};
use crate::bus::replication::frames::BUS_FEATURE_ERASURE_STATUS;
use crate::db::repository::{self, erasures};
use crate::db::DbPool;
use crate::services::org::{self, OrgDeletionBlocker, OrgError};

/// How long another node has to answer. The page asks all of them at once.
const NODE_ANSWER: Duration = Duration::from_secs(5);

/// How long a database has to answer how many rows it holds.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const DATABASE_ANSWER: Duration = Duration::from_secs(5);

const NAME_MAX_CHARS: usize = 100;

#[handler(variant = "IamOrganizationsOverviewRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn organizations_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::IamBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected IamBody"));
    };
    let answer = match payload {
        P::ReqOrganizationsOverview => P::ResOrganizationsOverview {
            orgs: overview(ctx).await?,
        },
        P::ReqCreateOrganization { name } => P::ResCreateOrganization {
            org_id: create(ctx, name).await?,
        },
        P::ReqOrganizationDeletionPreview { org_id } => P::ResOrganizationDeletionPreview {
            preview: preview(ctx, org_id).await?,
        },
        P::ReqDeleteOrganization {
            org_id,
            confirm_name,
        } => {
            delete(ctx, org_id, confirm_name).await?;
            P::ResOk
        }
        P::ReqOrganizationDeletionProgress { org_id } => P::ResOrganizationDeletionProgress {
            progress: progress(ctx, org_id).await?,
        },
        P::ReqConfirmDatabaseCleared { org_id, target_id } => {
            confirm_database(ctx, org_id, target_id).await?;
            P::ResOk
        }
        P::ReqOrganizationsOnNode { org_id } => P::ResOrganizationsOnNode {
            orgs: on_this_node(ctx, org_id.clone()).await?,
        },
        P::ReqOrganizationMembers { org_id } => P::ResOrganizationMembers {
            members: members(ctx, org_id).await?,
            roles: org::MEMBER_ROLES
                .iter()
                .map(|role| role.to_string())
                .collect(),
        },
        P::ReqSetOrganizationMember {
            org_id,
            user_id,
            role,
        } => {
            set_member(ctx, org_id, user_id, role).await?;
            P::ResOk
        }
        P::ReqRemoveOrganizationMember { org_id, user_id } => {
            remove_member(ctx, org_id, user_id).await?;
            P::ResOk
        }
        _ => return Err(ProtocolError::bad_request("not an organization request")),
    };
    Ok(MessageBody::IamBody(answer))
}

macro_rules! register_organizations_variant {
    ($variant:literal, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: crate::dispatch::SessionAuthKind::Admin,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_organizations_dispatch,
            }
        }
    };
}

register_organizations_variant!(
    "IamCreateOrganizationRequest",
    "tentaflow_ws_handler_iam_create_organization"
);
register_organizations_variant!(
    "IamOrganizationDeletionPreviewRequest",
    "tentaflow_ws_handler_iam_organization_deletion_preview"
);
register_organizations_variant!(
    "IamDeleteOrganizationRequest",
    "tentaflow_ws_handler_iam_delete_organization"
);
register_organizations_variant!(
    "IamOrganizationDeletionProgressRequest",
    "tentaflow_ws_handler_iam_organization_deletion_progress"
);
register_organizations_variant!(
    "IamConfirmDatabaseClearedRequest",
    "tentaflow_ws_handler_iam_confirm_database_cleared"
);
register_organizations_variant!(
    "IamOrganizationsOnNodeRequest",
    "tentaflow_ws_handler_iam_organizations_on_node"
);
register_organizations_variant!(
    "IamOrganizationMembersRequest",
    "tentaflow_ws_handler_iam_organization_members"
);
register_organizations_variant!(
    "IamSetOrganizationMemberRequest",
    "tentaflow_ws_handler_iam_set_organization_member"
);
register_organizations_variant!(
    "IamRemoveOrganizationMemberRequest",
    "tentaflow_ws_handler_iam_remove_organization_member"
);

fn internal(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("organizations: {e}"))
}

fn not_found() -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::NotFound,
        "organizations.not_found: there is no such organization",
    )
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ProtocolError> + Send + 'static,
) -> Result<T, ProtocolError> {
    let work = crate::audit::client::carry(work);
    tokio::task::spawn_blocking(work).await.map_err(internal)?
}

fn actor(ctx: &HandlerContext) -> Result<String, ProtocolError> {
    ctx.org_context
        .as_ref()
        .map(|org| org.user_id.clone())
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

// =============================================================================
// This node
// =============================================================================

async fn on_this_node(
    ctx: &HandlerContext,
    org_id: Option<String>,
) -> Result<Vec<OrganizationOnNode>, ProtocolError> {
    let db = ctx.state.db.clone();
    blocking(move || held_here(&db, org_id.as_deref()).map_err(internal)).await
}

/// What this node has of one organization, or of every one it knows. The journals
/// and the statistics are counted only for the one asked for: that reads them.
fn held_here(db: &DbPool, org_id: Option<&str>) -> anyhow::Result<Vec<OrganizationOnNode>> {
    let orgs = match org_id {
        Some(org_id) => org::get_organization(db, org_id)?.into_iter().collect(),
        None => org::list_organizations(db, None)?,
    };
    let instances = crate::bus::native::installed_instances(db)?;
    orgs.iter()
        .map(|org| one_held_here(db, &instances, &org.org_id, org_id.is_some()))
        .collect()
}

fn one_held_here(
    db: &DbPool,
    instances: &[String],
    org_id: &str,
    everything: bool,
) -> anyhow::Result<OrganizationOnNode> {
    let mut data = OrganizationData::default();
    for instance_id in instances {
        let found = crate::bus::native::org_footprint(db, instance_id, org_id)?;
        data.topics += found.topics;
        data.partitions += found.partitions;
        data.bytes += found.bytes;
        data.groups += found.groups;
        data.at_least |= found.at_least;
        data.bridges +=
            repository::bus_bridges::bus_bridge_list(db, instance_id, org_id)?.len() as u64;
    }
    let mut kept_s3_keys = Vec::new();
    if everything {
        data.journal_rows =
            crate::bus::bridge::journal::sqlite::org_journals(&crate::paths::data_dir(), org_id)?
                .rows;
        data.statistics_rows = crate::metrics::traffic::service::store()
            .map_or(Ok(0), |store| store.org_rows(org_id))?;
        kept_s3_keys.extend(
            org::organization_deletion_blockers(db, org_id)?
                .into_iter()
                .filter_map(|blocker| match blocker {
                    OrgDeletionBlocker::S3KeptKeys { instance_id } => Some(instance_id),
                    _ => None,
                }),
        );
    }
    let erasure = match erasures::org_erasure_get(db, org_id)? {
        Some(erasure) => Some(org::erasure::erasure_on_node(
            &erasure,
            &erasures::org_erasure_databases(db, org_id)?,
        )),
        None => None,
    };
    Ok(OrganizationOnNode {
        org_id: org_id.to_string(),
        data,
        kept_s3_keys,
        erasure,
    })
}

// =============================================================================
// Every node
// =============================================================================

/// One node of the mesh and what it said.
struct Node {
    node_id: String,
    label: String,
    this_node: bool,
    answer: Answer,
    /// What the node said of the organizations it had cleared, when it answered
    /// before (`recall_finished`): that holds while it does not answer.
    finished: Vec<OrganizationOnNode>,
}

enum Answer {
    Ok(Vec<OrganizationOnNode>),
    Off {
        last_seen_ms: Option<i64>,
        why: Option<String>,
    },
    Unsupported,
}

impl Node {
    fn of(&self, org_id: &str) -> Option<&OrganizationOnNode> {
        match &self.answer {
            Answer::Ok(orgs) => orgs.iter().find(|org| org.org_id == org_id),
            _ => self.finished.iter().find(|org| org.org_id == org_id),
        }
    }

    /// The node as the page shows it: `data` picks what is there now or what was
    /// removed.
    fn wire(
        &self,
        org_id: &str,
        data: fn(&OrganizationOnNode) -> OrganizationData,
    ) -> OrganizationNode {
        let org = self.of(org_id);
        let erasure = org.and_then(|org| org.erasure.as_ref());
        let (answer, last_seen_ms, why) = match &self.answer {
            Answer::Ok(_) => ("ok", None, None),
            Answer::Off { last_seen_ms, why } => ("off", *last_seen_ms, why.clone()),
            Answer::Unsupported => ("unsupported", None, None),
        };
        OrganizationNode {
            node_id: self.node_id.clone(),
            label: self.label.clone(),
            this_node: self.this_node,
            answer: answer.to_string(),
            last_seen_ms,
            data: org.map(data).unwrap_or_default(),
            state: erasure.map_or_else(|| "waiting".to_string(), |e| e.state.clone()),
            error: why.or_else(|| erasure.and_then(|e| e.error.clone())),
            finished_at_ms: erasure.and_then(|e| e.finished_at_ms),
        }
    }
}

/// This node and every paired one of the same environment: only those share the
/// organizations. `org_id` as in `ReqOrganizationsOnNode`.
async fn ask_every_node(
    ctx: &HandlerContext,
    org_id: Option<&str>,
) -> Result<Vec<Node>, ProtocolError> {
    if crate::code_studio::remote_proxy::current_remote_origin_id().is_some() {
        return Err(ProtocolError::new(
            ProtocolErrorCode::NotAvailable,
            "organizations.not_here: open the page on the node itself",
        ));
    }
    let here = ctx.state.local_node_id.to_string();
    let state = ctx.state.clone();
    let others: Vec<(String, String, Option<i64>)> = blocking({
        let (state, here) = (state.clone(), here.clone());
        move || other_nodes(&state, &here).map_err(internal)
    })
    .await?;
    let question =
        tentaflow_protocol::cbor::encode(&MessageBody::IamBody(P::ReqOrganizationsOnNode {
            org_id: org_id.map(str::to_string),
        }))
        .map_err(internal)?;
    let lacking = nodes_known_to_lack(&others);
    let asked = others.into_iter().map(|(node_id, label, last_seen_ms)| {
        let question = question.clone();
        let known_old = lacking.contains(&node_id);
        async move {
            let answer = ask_node(ctx, &node_id, question, known_old, last_seen_ms).await;
            Node {
                node_id,
                label,
                this_node: false,
                answer,
                finished: Vec::new(),
            }
        }
    });
    let mine = on_this_node(ctx, org_id.map(str::to_string));
    let (mine, others) = futures::join!(mine, futures::future::join_all(asked));
    let mut nodes = vec![Node {
        label: app_route::node_display_name_in(&state, &here),
        node_id: here,
        this_node: true,
        answer: Answer::Ok(mine?),
        finished: Vec::new(),
    }];
    nodes.extend(others);
    let db = ctx.state.db.clone();
    blocking(move || recall_finished(&db, nodes).map_err(internal)).await
}

/// A node that has cleared an organization stays done when it is off later:
/// its account, sent by the node itself (`erasures::FINISHED_FIELD`) or its
/// first answer here that says so, stands for it while it does not answer.
fn recall_finished(db: &DbPool, mut nodes: Vec<Node>) -> anyhow::Result<Vec<Node>> {
    let prefix = erasures::FINISHED_PREFIX;
    let mut kept: BTreeMap<(String, String), OrganizationOnNode> = BTreeMap::new();
    for (key, value) in repository::list_settings_with_prefix(db, prefix)? {
        let Some((org_id, node_id)) = key[prefix.len()..].split_once(':') else {
            continue;
        };
        if let Ok(org) = serde_json::from_str::<OrganizationOnNode>(&value) {
            kept.insert((node_id.to_string(), org_id.to_string()), org);
        }
    }
    for node in nodes.iter_mut().filter(|node| !node.this_node) {
        let Answer::Ok(orgs) = &node.answer else {
            node.finished = kept
                .iter()
                .filter(|((node_id, _), _)| *node_id == node.node_id)
                .map(|(_, org)| org.clone())
                .collect();
            continue;
        };
        let done = orgs
            .iter()
            .filter(|org| org.erasure.as_ref().is_some_and(|e| e.state == "done"));
        for org in done {
            let key = (node.node_id.clone(), org.org_id.clone());
            if kept.contains_key(&key) {
                continue;
            }
            // Only the account of the deletion: what is there now is asked anew.
            let finished = OrganizationOnNode {
                data: OrganizationData::default(),
                kept_s3_keys: Vec::new(),
                ..org.clone()
            };
            erasures::remember_finished(
                db,
                &org.org_id,
                &node.node_id,
                &serde_json::to_string(&finished)?,
            )?;
            kept.insert(key, finished);
        }
    }
    Ok(nodes)
}

/// `(id, name, last seen)` of the paired nodes that share the organizations.
pub(super) fn other_nodes(
    state: &AppState,
    here: &str,
) -> anyhow::Result<Vec<(String, String, Option<i64>)>> {
    use tentaflow_protocol::environment::NodeEnvironment;
    let environment = crate::services::environment::try_node_environment(&state.db)?;
    let mut nodes = Vec::new();
    for node in repository::list_trusted_nodes(&state.db)? {
        // Nothing declared: asked, rather than left out of the account.
        let elsewhere = node
            .environment
            .as_deref()
            .and_then(NodeEnvironment::parse)
            .is_some_and(|theirs| theirs != environment);
        if elsewhere || node.node_id == here {
            continue;
        }
        let name = app_route::node_display_name_in(state, &node.node_id);
        let label = [name, node.hostname]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| node.node_id.chars().take(8).collect());
        let last_seen_ms = repository::get_peer_last_seen_ms(&state.db, &node.node_id)?;
        nodes.push((node.node_id, label, last_seen_ms));
    }
    nodes.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(nodes)
}

/// The nodes that said, while they were connected, that they cannot clear the
/// data of an organization. Asks nobody.
fn nodes_known_to_lack(nodes: &[(String, String, Option<i64>)]) -> BTreeSet<String> {
    let ids: Vec<String> = nodes.iter().map(|(id, _, _)| id.clone()).collect();
    let mut lacking = BTreeSet::new();
    for service in crate::bus::running_instances() {
        let Some(coordinator) = service.replication() else {
            continue;
        };
        let answers =
            coordinator.node_feature_support(&ids, Duration::ZERO, BUS_FEATURE_ERASURE_STATUS);
        lacking.extend(
            ids.iter()
                .zip(answers)
                .filter(|(_, answer)| *answer == crate::bus::NodeForwarding::Lacking)
                .map(|(id, _)| id.clone()),
        );
    }
    lacking
}

async fn ask_node(
    ctx: &HandlerContext,
    node_id: &str,
    question: Vec<u8>,
    known_old: bool,
    last_seen_ms: Option<i64>,
) -> Answer {
    let connected = match ctx.state.quic_mesh.as_ref() {
        Some(mesh) => mesh.is_connected(node_id).await,
        None => false,
    };
    if !connected {
        // It may have been updated while it was off, but nobody knows that yet.
        return if known_old {
            Answer::Unsupported
        } else {
            Answer::Off {
                last_seen_ms,
                why: None,
            }
        };
    }
    let answered = tokio::time::timeout(
        NODE_ANSWER,
        app_route::forward_to_node(ctx, node_id, question),
    )
    .await;
    let why = match answered {
        Ok(Ok(MessageBody::IamBody(P::ResOrganizationsOnNode { orgs }))) => {
            return Answer::Ok(orgs)
        }
        // A build that does not know the question cannot read it.
        Ok(Err(e))
            if matches!(
                e.code,
                ProtocolErrorCode::BadRequest | ProtocolErrorCode::NotImplemented
            ) =>
        {
            return Answer::Unsupported
        }
        Ok(Err(e)) => e.message,
        Ok(Ok(_)) => "an unexpected answer".to_string(),
        Err(_) => "no answer in time".to_string(),
    };
    tracing::warn!(node = %node_id, why = %why, "organizations: a node did not answer");
    Answer::Off {
        last_seen_ms,
        why: Some(why),
    }
}

/// The databases of a deletion, as the nodes know them together: rows are
/// removed by every node, and one failure is enough to say so.
fn merged_databases(nodes: &[Node], org_id: &str) -> Vec<OrganizationDatabase> {
    let rank = |state: &str| match state {
        "failed" => 3,
        "pending" => 2,
        "done" => 1,
        _ => 0,
    };
    let mut merged: BTreeMap<String, OrganizationDatabase> = BTreeMap::new();
    let all = nodes
        .iter()
        .filter_map(|node| node.of(org_id)?.erasure.as_ref())
        .flat_map(|erasure| &erasure.databases);
    for database in all {
        let Some(known) = merged.get_mut(&database.target_id) else {
            merged.insert(database.target_id.clone(), database.clone());
            continue;
        };
        known.rows_deleted += database.rows_deleted;
        known.rows_at_least |= database.rows_at_least;
        // The word of the administrator holds for every node, also before the
        // others have heard of it.
        let theirs = database.state == "confirmed";
        let ours = known.state == "confirmed";
        if (theirs && !ours) || (theirs == ours && rank(&database.state) > rank(&known.state)) {
            *known = OrganizationDatabase {
                rows_deleted: known.rows_deleted,
                rows_at_least: known.rows_at_least,
                ..database.clone()
            };
        }
    }
    merged.into_values().collect()
}

/// The first node that has not said that it stopped writing rows of a deleted
/// organization. One that does not answer may be writing: it is connected to the
/// database, not to this node. One removed from the mesh is not among `nodes`.
fn still_writing<'a>(nodes: &'a [Node], org_id: &str) -> Option<&'a str> {
    nodes
        .iter()
        .find(|node| {
            !node
                .of(org_id)
                .and_then(|org| org.erasure.as_ref())
                .is_some_and(|erasure| erasure.writes_ended)
        })
        .map(|node| node.label.as_str())
}

/// One word for the whole deletion, the most pressing one first.
fn overall(
    nodes: &[OrganizationNode],
    databases: &[OrganizationDatabase],
) -> OrganizationDeletionState {
    let state = |state: &str, subject: &str| OrganizationDeletionState {
        state: state.to_string(),
        subject: subject.to_string(),
    };
    let answered = |wanted: &str| {
        nodes
            .iter()
            .find(|node| node.answer == "ok" && node.state == wanted)
    };
    if let Some(node) = answered("failed") {
        return state("failed", &node.label);
    }
    if let Some(node) = answered("running") {
        return state("running", &node.label);
    }
    // A node that is off and said earlier that it was done stays done.
    if let Some(node) = nodes
        .iter()
        .find(|node| node.state == "waiting" || (node.answer != "ok" && node.state != "done"))
    {
        return state("waiting_node", &node.label);
    }
    if let Some(database) = databases
        .iter()
        .find(|database| !matches!(database.state.as_str(), "done" | "confirmed"))
    {
        return state("waiting_database", &database.label);
    }
    state("done", "")
}

// =============================================================================
// The page
// =============================================================================

async fn overview(ctx: &HandlerContext) -> Result<Vec<OrganizationOverview>, ProtocolError> {
    let db = ctx.state.db.clone();
    let orgs = blocking(move || {
        org::list_organizations(&db, None)
            .map_err(internal)?
            .into_iter()
            .map(|org| {
                let members = org::list_memberships_for_org(&db, &org.org_id)
                    .map_err(internal)?
                    .len() as u32;
                Ok((org, members))
            })
            .collect::<Result<Vec<_>, ProtocolError>>()
    })
    .await?;
    let nodes = ask_every_node(ctx, None).await?;
    let (unanswered, outdated) = silent_nodes(&nodes);
    Ok(orgs
        .into_iter()
        .map(|(org, members)| {
            let held = |node: &&Node| {
                node.of(&org.org_id)
                    .is_some_and(|org| org.data != OrganizationData::default())
            };
            let deletion = (org.status == "deleted").then(|| {
                let wire: Vec<OrganizationNode> = nodes
                    .iter()
                    .map(|node| node.wire(&org.org_id, |org| org.data.clone()))
                    .collect();
                overall(&wire, &merged_databases(&nodes, &org.org_id))
            });
            OrganizationOverview {
                is_default: org.org_id == org::DEFAULT_ORG_ID,
                members,
                // A topic is on several nodes; its row is on every one.
                topics: nodes
                    .iter()
                    .filter_map(|node| Some(node.of(&org.org_id)?.data.topics))
                    .max()
                    .unwrap_or(0) as u32,
                bytes: nodes
                    .iter()
                    .filter_map(|node| Some(node.of(&org.org_id)?.data.bytes))
                    .sum(),
                nodes: nodes
                    .iter()
                    .filter(held)
                    .map(|node| node.label.clone())
                    .collect(),
                deletion,
                unanswered: unanswered.clone(),
                outdated: outdated.clone(),
                org_id: org.org_id,
                name: org.name,
                created_at: org.created_at,
            }
        })
        .collect())
}

/// The labels of the nodes missing from the numbers: those that are off or did
/// not answer, and those that run a build too old to be asked. An old one is
/// running, and the page says to update it rather than that it is off.
fn silent_nodes(nodes: &[Node]) -> (Vec<String>, Vec<String>) {
    let labels = |wanted: fn(&Answer) -> bool| {
        nodes
            .iter()
            .filter(|node| wanted(&node.answer))
            .map(|node| node.label.clone())
            .collect::<Vec<_>>()
    };
    (
        labels(|answer| matches!(answer, Answer::Off { .. })),
        labels(|answer| matches!(answer, Answer::Unsupported)),
    )
}

async fn create(ctx: &HandlerContext, name: &str) -> Result<String, ProtocolError> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > NAME_MAX_CHARS || name.contains(char::is_control) {
        return Err(ProtocolError::bad_request(
            "organizations.name_invalid: a name has 1 to 100 characters",
        ));
    }
    let (db, user) = (ctx.state.db.clone(), actor(ctx)?);
    blocking(move || create_named(&db, &name, &user)).await
}

fn create_named(db: &DbPool, name: &str, user: &str) -> Result<String, ProtocolError> {
    // The name is what the administrator types to delete one, so two in use
    // never share it.
    let taken = org::list_organizations(db, None)
        .map_err(internal)?
        .iter()
        .any(|org| org.status != "deleted" && org.name.to_lowercase() == name.to_lowercase());
    if taken {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "organizations.name_taken: there is an organization of that name",
        ));
    }
    let slug = slug_of(name);
    let mut tried = slug.clone();
    // A deleted organization keeps its slug.
    for suffix in 2u32.. {
        match org::create_organization(db, name, &tried, None, None, None, Some(user)) {
            Ok(created) => {
                repository::log_audit(
                    db,
                    Some(user),
                    None,
                    "org.created",
                    Some(&created.org_id),
                    Some(name),
                    None,
                    crate::sync::runtime::local_node_id().as_deref(),
                )
                .map_err(internal)?;
                return Ok(created.org_id);
            }
            Err(OrgError::SlugConflict(_)) => tried = format!("{slug}-{suffix}"),
            Err(e) => return Err(internal(e)),
        }
    }
    Err(internal("no free short name"))
}

fn slug_of(name: &str) -> String {
    let parts: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if parts.is_empty() {
        "org".to_string()
    } else {
        parts.join("-")
    }
}

async fn preview(
    ctx: &HandlerContext,
    org_id: &str,
) -> Result<OrganizationDeletionPreview, ProtocolError> {
    struct Local {
        name: String,
        members: u32,
        topics: BTreeSet<String>,
        bridges: Vec<String>,
        databases: Vec<erasures::OrgErasureDatabase>,
    }
    let (db, id) = (ctx.state.db.clone(), org_id.to_string());
    let local = blocking(move || {
        let org = org::get_organization(&db, &id)
            .map_err(internal)?
            .filter(|org| org.status != "deleted")
            .ok_or_else(not_found)?;
        let mut topics = BTreeSet::new();
        let mut bridges = Vec::new();
        for instance in crate::bus::native::installed_instances(&db).map_err(internal)? {
            topics.extend(
                repository::bus_topic_list(&db, &instance, &id)
                    .map_err(internal)?
                    .into_iter()
                    .map(|topic| topic.name)
                    .filter(|name| !crate::bus::topics::is_internal(name)),
            );
            bridges.extend(
                repository::bus_bridges::bus_bridge_list(&db, &instance, &id)
                    .map_err(internal)?
                    .into_iter()
                    .map(|bridge| bridge.name),
            );
        }
        Ok(Local {
            members: org::list_memberships_for_org(&db, &id)
                .map_err(internal)?
                .len() as u32,
            databases: erasures::databases_of_org(&db, &id).map_err(internal)?,
            name: org.name,
            topics,
            bridges,
        })
    })
    .await?;
    let (nodes, rows) = futures::join!(
        ask_every_node(ctx, Some(org_id)),
        futures::future::join_all(local.databases.iter().map(|d| rows_in_database(ctx, d)))
    );
    let nodes = nodes?;
    Ok(OrganizationDeletionPreview {
        org_id: org_id.to_string(),
        blockers: blockers(ctx, org_id, &nodes).await?,
        name: local.name,
        topics: local.topics.into_iter().collect(),
        bridges: local.bridges,
        members: local.members,
        nodes: nodes
            .iter()
            .map(|node| node.wire(org_id, |org| org.data.clone()))
            .collect(),
        databases: local
            .databases
            .iter()
            .zip(rows)
            .map(|(database, rows)| OrganizationDatabase {
                rows,
                // The nodes still write there.
                script: String::new(),
                ..org::erasure::database_on_node(database)
            })
            .collect(),
    })
}

/// `None` when the database did not answer, or does not let the nodes read it.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn rows_in_database(
    ctx: &HandlerContext,
    database: &erasures::OrgErasureDatabase,
) -> Option<u64> {
    let count = async {
        let target = org::erasure::database_target(
            &ctx.state.db,
            Some(ctx.state.settings_cipher.as_ref()),
            database,
        )
        .await
        .ok()?;
        let tables = org::erasure::database_tables(database);
        let tables: Vec<&str> = tables.iter().map(String::as_str).collect();
        crate::metrics::traffic::pg::count_org(&target, &tables, &database.org_id)
            .await
            .ok()
    };
    tokio::time::timeout(DATABASE_ANSWER, count).await.ok()?
}

#[cfg(any(target_os = "ios", target_os = "android"))]
async fn rows_in_database(
    _ctx: &HandlerContext,
    _database: &erasures::OrgErasureDatabase,
) -> Option<u64> {
    None
}

/// What stands in the way of the deletion, on this node and on the others.
async fn blockers(
    ctx: &HandlerContext,
    org_id: &str,
    nodes: &[Node],
) -> Result<Vec<OrganizationBlocker>, ProtocolError> {
    let (db, id) = (ctx.state.db.clone(), org_id.to_string());
    let local =
        blocking(move || org::organization_deletion_blockers(&db, &id).map_err(internal)).await?;
    Ok(with_other_nodes(local, org_id, nodes))
}

fn with_other_nodes(
    local: Vec<OrgDeletionBlocker>,
    org_id: &str,
    nodes: &[Node],
) -> Vec<OrganizationBlocker> {
    let blocker = |kind: &str, subject: String| OrganizationBlocker {
        kind: kind.to_string(),
        subject,
    };
    let mut blockers: Vec<OrganizationBlocker> = local
        .into_iter()
        .map(|found| match found {
            OrgDeletionBlocker::DefaultOrganization => blocker("default", String::new()),
            OrgDeletionBlocker::S3Instance { name, .. } => blocker("s3_instance", name),
            OrgDeletionBlocker::S3Data { instance_id } => blocker("s3_data", instance_id),
            OrgDeletionBlocker::S3KeptKeys { instance_id } => blocker("s3_kept_keys", instance_id),
            OrgDeletionBlocker::StatisticsBridge { name, .. } => blocker("statistics_bridge", name),
        })
        .collect();
    for node in nodes {
        if matches!(node.answer, Answer::Unsupported) {
            blockers.push(blocker("node_unsupported", node.label.clone()));
        }
        // Keys of a removed S3 instance are only where it ran.
        for instance_id in node
            .of(org_id)
            .into_iter()
            .flat_map(|org| &org.kept_s3_keys)
        {
            let found = blocker("s3_kept_keys", instance_id.clone());
            if !blockers.contains(&found) {
                blockers.push(found);
            }
        }
    }
    blockers
}

async fn delete(
    ctx: &HandlerContext,
    org_id: &str,
    confirm_name: &str,
) -> Result<(), ProtocolError> {
    let user = actor(ctx)?;
    let (db, id, typed) = (
        ctx.state.db.clone(),
        org_id.to_string(),
        confirm_name.trim().to_string(),
    );
    blocking(move || {
        let org = org::get_organization(&db, &id)
            .map_err(internal)?
            .filter(|org| org.status != "deleted")
            .ok_or_else(not_found)?;
        if org.name.trim() != typed {
            return Err(ProtocolError::bad_request(
                "organizations.name_mismatch: the typed name is not the name of the organization",
            ));
        }
        Ok(())
    })
    .await?;
    let nodes = ask_every_node(ctx, Some(org_id)).await?;
    let blockers = blockers(ctx, org_id, &nodes).await?;
    if !blockers.is_empty() {
        return Err(blocked(
            blockers
                .iter()
                .map(|b| format!("{} {}", b.kind, b.subject))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    let (db, id) = (ctx.state.db.clone(), org_id.to_string());
    blocking(
        move || match org::delete_organization(&db, &id, Some(&user)) {
            Ok(true) => Ok(()),
            Ok(false) => Err(not_found()),
            Err(e @ OrgError::DeletionBlocked(_)) => Err(blocked(e.to_string())),
            Err(e) => Err(internal(e)),
        },
    )
    .await
}

fn blocked(why: String) -> ProtocolError {
    ProtocolError::new(
        ProtocolErrorCode::Conflict,
        format!("organizations.blocked: {why}"),
    )
}

async fn progress(
    ctx: &HandlerContext,
    org_id: &str,
) -> Result<OrganizationDeletionProgress, ProtocolError> {
    let (db, id) = (ctx.state.db.clone(), org_id.to_string());
    let (erasure, requested_by) = blocking(move || {
        let erasure = erasures::org_erasure_get(&db, &id)
            .map_err(internal)?
            .ok_or_else(not_found)?;
        let requested_by = match &erasure.request.requested_by {
            Some(user) => Some(user_name(&db, user)?),
            None => None,
        };
        Ok((erasure, requested_by))
    })
    .await?;
    let nodes = ask_every_node(ctx, Some(org_id)).await?;
    let still_writing = still_writing(&nodes, org_id).map(str::to_string);
    let (db, mut databases) = (ctx.state.db.clone(), merged_databases(&nodes, org_id));
    if still_writing.is_some() {
        for database in &mut databases {
            database.script.clear();
        }
    }
    let databases = blocking(move || {
        for database in &mut databases {
            if let Some(user) = &database.confirmed_by {
                database.confirmed_by = Some(user_name(&db, user)?);
            }
        }
        Ok(databases)
    })
    .await?;
    let wire: Vec<OrganizationNode> = nodes
        .iter()
        .map(|node| {
            node.wire(org_id, |org| {
                org.erasure
                    .as_ref()
                    .map(|erasure| erasure.removed.clone())
                    .unwrap_or_default()
            })
        })
        .collect();
    Ok(OrganizationDeletionProgress {
        org_id: org_id.to_string(),
        name: erasure.org_name,
        requested_by,
        requested_at_ms: erasure.request.requested_at_ms,
        overall: overall(&wire, &databases),
        nodes: wire,
        databases,
        still_writing,
    })
}

/// The name of an account, or its id when the account is gone.
fn user_name(db: &DbPool, user_id: &str) -> Result<String, ProtocolError> {
    Ok(repository::get_user_account_by_id(db, user_id)
        .map_err(internal)?
        .map(|user| {
            if user.display_name.is_empty() {
                user.username
            } else {
                user.display_name
            }
        })
        .unwrap_or_else(|| user_id.to_string()))
}

async fn confirm_database(
    ctx: &HandlerContext,
    org_id: &str,
    target_id: &str,
) -> Result<(), ProtocolError> {
    let user = actor(ctx)?;
    let nodes = ask_every_node(ctx, Some(org_id)).await?;
    if let Some(label) = still_writing(&nodes, org_id) {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!("organizations.still_writing: '{label}' has not stopped writing yet"),
        ));
    }
    let waits_elsewhere = merged_databases(&nodes, org_id).iter().any(|database| {
        database.target_id == target_id && matches!(database.state.as_str(), "pending" | "failed")
    });
    let (db, id, target) = (
        ctx.state.db.clone(),
        org_id.to_string(),
        target_id.to_string(),
    );
    blocking(move || {
        match org::confirm_database_cleared(&db, &id, &target, &user, waits_elsewhere) {
            Ok(true) => Ok(()),
            Ok(false) => Err(ProtocolError::new(
                ProtocolErrorCode::NotFound,
                "organizations.database_not_waiting: no such database is waiting",
            )),
            Err(e) => Err(internal(e)),
        }
    })
    .await
}

// =============================================================================
// Members: what `tentaflow-cli org members|invite|remove` does, for the same
// person, the administrator of the platform
// =============================================================================

/// An organization that is not deleted, or why the page cannot change it.
fn in_use(db: &DbPool, org_id: &str) -> Result<(), ProtocolError> {
    match org::get_organization(db, org_id).map_err(internal)? {
        Some(org) if org.status != "deleted" => Ok(()),
        Some(_) => Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "organizations.deleted: the organization is deleted",
        )),
        None => Err(not_found()),
    }
}

async fn members(
    ctx: &HandlerContext,
    org_id: &str,
) -> Result<Vec<OrganizationMember>, ProtocolError> {
    let (db, id) = (ctx.state.db.clone(), org_id.to_string());
    blocking(move || {
        if org::get_organization(&db, &id).map_err(internal)?.is_none() {
            return Err(not_found());
        }
        let accounts: BTreeMap<String, _> = repository::list_user_accounts(&db)
            .map_err(internal)?
            .into_iter()
            .map(|account| (account.id.clone(), account))
            .collect();
        let mut members: Vec<OrganizationMember> = org::list_memberships_for_org(&db, &id)
            .map_err(internal)?
            .into_iter()
            .map(|(user_id, role)| {
                let account = accounts.get(&user_id);
                OrganizationMember {
                    username: account.map(|a| a.username.clone()).unwrap_or_default(),
                    display_name: account.map(|a| a.display_name.clone()).unwrap_or_default(),
                    user_id,
                    role: role.name,
                }
            })
            .collect();
        members.sort_by_cached_key(|member| {
            let name = if member.display_name.is_empty() {
                &member.username
            } else {
                &member.display_name
            };
            name.to_lowercase()
        });
        Ok(members)
    })
    .await
}

/// Adds the user with the role, or gives a member that role.
async fn set_member(
    ctx: &HandlerContext,
    org_id: &str,
    user_id: &str,
    role: &str,
) -> Result<(), ProtocolError> {
    let granted_by = actor(ctx)?;
    if !org::MEMBER_ROLES.contains(&role) {
        return Err(ProtocolError::bad_request(format!(
            "organizations.role_unknown: '{role}' is not one of {}",
            org::MEMBER_ROLES.join(", ")
        )));
    }
    let (db, id, user, role) = (
        ctx.state.db.clone(),
        org_id.to_string(),
        user_id.to_string(),
        role.to_string(),
    );
    blocking(move || {
        in_use(&db, &id)?;
        if repository::get_user_account_by_id(&db, &user)
            .map_err(internal)?
            .is_none()
        {
            return Err(ProtocolError::new(
                ProtocolErrorCode::NotFound,
                "organizations.user_not_found: there is no such account",
            ));
        }
        let role_id = org::list_roles(&db)
            .map_err(internal)?
            .into_iter()
            .find(|seeded| seeded.name == role)
            .map(|seeded| seeded.role_id)
            .ok_or_else(|| internal(format!("the role {role} is not seeded")))?;
        let member = org::get_user_role_in_org(&db, &user, &id)
            .map_err(internal)?
            .is_some();
        if member {
            org::set_membership_role(&db, &id, &user, &role_id, &granted_by).map_err(internal)?;
        } else {
            org::add_membership(&db, &id, &user, &role_id, &granted_by).map_err(internal)?;
        }
        Ok(())
    })
    .await
}

async fn remove_member(
    ctx: &HandlerContext,
    org_id: &str,
    user_id: &str,
) -> Result<(), ProtocolError> {
    // The page would lose the organization it works in; another administrator
    // can do it, or the command line.
    let removed_by = actor(ctx)?;
    if removed_by == user_id {
        return Err(ProtocolError::new(
            ProtocolErrorCode::Conflict,
            "organizations.member_self: you cannot remove yourself",
        ));
    }
    let (db, id, user) = (
        ctx.state.db.clone(),
        org_id.to_string(),
        user_id.to_string(),
    );
    blocking(move || {
        in_use(&db, &id)?;
        org::remove_membership(&db, &id, &user, Some(&removed_by)).map_err(internal)?;
        Ok(())
    })
    .await
}

#[cfg(test)]
#[path = "organizations_tests.rs"]
mod tests;
