//! The nodes that keep the files of an instance: which there are and how much
//! room they have, and turning the store on one of them on or off. A request
//! that changes a node is sent to that node (`app_route.rs`), which checks the
//! caller's rights again and looks at its own disks.

use std::collections::{BTreeMap, BTreeSet};

use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::s3::{S3HostInfo, S3NodeRef, S3NodeSettings, S3Payload};
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode};

use super::super::{app_gate, app_route, run_sync_handler};
use super::{block_on, connected_nodes, db_err, org_of, require, user_id};
use crate::db::repository::s3 as repo;
use crate::dispatch::HandlerContext;
use crate::s3::{self as app, setup, PACKAGE_ID};

/// How long a host is waited for to tell about itself.
const HOST_ASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Turning the store on a node on or off changes that machine: the
/// administrator of the store has to be one of the organization too.
fn require_host_admin(ctx: &HandlerContext, instance_id: &str) -> Result<(), ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    app_gate::require_instance_admin(ctx, PACKAGE_ID, instance_id, "s3.admin")
        .map(|_| ())
        .map_err(|e| match e.code {
            ProtocolErrorCode::PolicyDenied => e.because("role", [("permission", "org.admin")]),
            _ => e,
        })
}

/// [`require_host_admin`] as an answer.
pub(super) fn administers_hosts(ctx: &HandlerContext, instance_id: &str) -> bool {
    require_host_admin(ctx, instance_id).is_ok()
}

/// The refusal of settings, with the reason the console words.
fn settings_refused(e: anyhow::Error) -> ProtocolError {
    let refused = ProtocolError::bad_request(format!("{e:#}"));
    match setup::reason_of(&e) {
        Some(r) => refused.because(r.code, r.params),
        None => db_err(e),
    }
}

/// The hosts of the instance as this node knows them, without what only they
/// can tell.
pub(super) fn hosts(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<Vec<S3HostInfo>, ProtocolError> {
    let connected = connected_nodes(ctx)?;
    let here = app::local_node_id();
    Ok(repo::s3_hosts(&ctx.state.db, instance_id)
        .map_err(db_err)?
        .into_iter()
        .map(|(node_id, since_ms)| {
            // Settings that do not read belong to one node, and the others are
            // still told of.
            let settings = app::node_settings(&ctx.state.db, instance_id, &node_id)
                .inspect_err(|e| tracing::warn!("s3 host {node_id}: {e:#}"))
                .unwrap_or_default();
            S3HostInfo {
                local: node_id == here,
                online: node_id == here || connected.contains(&node_id),
                name: app_route::node_display_name(ctx, &node_id),
                node_id,
                since_ms,
                free_bytes: None,
                volume_encryption: None,
                enabled: settings.as_ref().is_none_or(|s| s.enabled),
                running: None,
                problem: None,
                volume_path: settings.map(|s| s.volume_path).unwrap_or_default(),
                total_bytes: None,
                buckets: Vec::new(),
                index: None,
            }
        })
        .collect())
}

pub(super) fn host_list(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<S3Payload, ProtocolError> {
    require(ctx, instance_id, "s3.admin")?;
    let mut hosts = hosts(ctx, instance_id)?;
    let asked_here = ctx.origin.is_local();
    // Another host asks only what this node alone can tell.
    if !asked_here {
        hosts.retain(|h| h.local);
    }
    let mut told = if asked_here {
        what_others_say(ctx, instance_id, &hosts)?
    } else {
        BTreeMap::new()
    };
    let org = org_of(ctx)?;
    let mut buckets: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for b in repo::s3_bucket_list(&ctx.state.db, instance_id).map_err(db_err)? {
        // Those of another organization stay out of this one's view (owner
        // decision P16).
        if b.org_id == org {
            buckets.entry(b.home_node).or_default().push(b.bucket);
        }
    }
    for h in &mut hosts {
        if h.local {
            tell_about_this_node(instance_id, h);
        } else if let Some(said) = told.remove(&h.node_id) {
            believe(h, said);
        }
        if let Some(reason) = &mut h.problem {
            name_the_node(ctx, reason);
        }
        h.buckets = buckets.remove(&h.node_id).unwrap_or_default();
    }
    let candidates = if asked_here {
        candidates(ctx, &hosts)?
    } else {
        Vec::new()
    };
    Ok(S3Payload::HostListResponse {
        instance_id: instance_id.to_string(),
        hosts,
        candidates,
        manage: require_host_admin(ctx, instance_id).is_ok(),
    })
}

/// What a host says of itself, over what this node has stored of it: a change
/// made there a moment ago has not arrived here yet, and "turned on" from here
/// beside "does not run" from there reads as a failure.
pub(super) fn believe(h: &mut S3HostInfo, said: S3HostInfo) {
    h.enabled = said.enabled;
    h.free_bytes = said.free_bytes;
    h.total_bytes = said.total_bytes;
    h.volume_encryption = said.volume_encryption;
    h.running = said.running;
    h.problem = said.problem;
    h.index = said.index;
    // A host of an older version does not say it.
    if !said.volume_path.is_empty() {
        h.volume_path = said.volume_path;
    }
}

/// What this node alone knows of itself as a host.
fn tell_about_this_node(instance_id: &str, h: &mut S3HostInfo) {
    let run = app::running(instance_id);
    h.running = Some(run.is_some());
    let Some(run) = run else {
        h.problem = app::last_problem(instance_id).filter(|_| h.enabled);
        return;
    };
    h.index = Some(run.index.health());
    let volume = run.engine.volume().root();
    h.volume_encryption = Some(app::volume_crypt::detect(volume).state.as_str().to_string());
    if let Some(space) = setup::space_of(volume) {
        h.free_bytes = Some(space.free);
        h.total_bytes = Some(space.total);
    }
}

/// A person knows a node by its name.
fn name_the_node(ctx: &HandlerContext, reason: &mut ErrorReason) {
    if let Some(node) = reason.params.get("node") {
        let name = app_route::node_display_name(ctx, node);
        reason.params.insert("name".into(), name);
    }
}

/// What the other hosts say of themselves, asked with the same question. One
/// that does not answer in time is left out, never guessed.
fn what_others_say(
    ctx: &HandlerContext,
    instance_id: &str,
    hosts: &[S3HostInfo],
) -> Result<BTreeMap<String, S3HostInfo>, ProtocolError> {
    let others: Vec<&str> = hosts
        .iter()
        .filter(|h| h.online && !h.local)
        .map(|h| h.node_id.as_str())
        .collect();
    if others.is_empty() {
        return Ok(BTreeMap::new());
    }
    let question = MessageBody::S3Body(S3Payload::HostListRequest {
        instance_id: instance_id.to_string(),
    });
    let body = tentaflow_protocol::cbor::encode(&question)
        .map_err(|e| ProtocolError::internal(format!("message body encode failed: {e}")))?;
    let asked = others.iter().map(|node| {
        let ask = app_route::forward_to_node(ctx, node, body.clone());
        tokio::time::timeout(HOST_ASK_LIMIT, ask)
    });
    // The limit needs the runtime from the start.
    let answers = block_on(async { futures::future::join_all(asked).await })?;
    let mut out = BTreeMap::new();
    for (node, answer) in others.into_iter().zip(answers) {
        let Ok(Ok(MessageBody::S3Body(S3Payload::HostListResponse { hosts, .. }))) = answer else {
            tracing::info!(peer = %node, "s3: this host says nothing about itself");
            continue;
        };
        let own = hosts.into_iter().find(|h| h.local && h.node_id == node);
        out.extend(own.map(|h| (node.to_string(), h)));
    }
    Ok(out)
}

/// Nodes that could become a host: this one and the paired ones it is
/// connected to, which run the server and not only a console.
fn candidates(ctx: &HandlerContext, hosts: &[S3HostInfo]) -> Result<Vec<S3NodeRef>, ProtocolError> {
    use crate::addon::native_apps::{console_only_node, console_only_platform};
    let here = app::local_node_id();
    let mut nodes = Vec::new();
    if !console_only_node() {
        nodes.push(here.clone());
    }
    if let Some(mesh) = &ctx.state.quic_mesh {
        let console_only: BTreeSet<String> = ctx
            .state
            .mesh_peer_store
            .list()
            .into_iter()
            .filter(|p| console_only_platform(&p.platform))
            .map(|p| p.node_id)
            .collect();
        nodes.extend(
            connected_nodes(ctx)?
                .into_iter()
                .filter(|n| *n != here && mesh.is_trusted(n) && !console_only.contains(n)),
        );
    }
    nodes.retain(|n| !hosts.iter().any(|h| h.node_id == *n));
    Ok(nodes
        .into_iter()
        .map(|node_id| S3NodeRef {
            name: app_route::node_display_name(ctx, &node_id),
            node_id,
        })
        .collect())
}

/// The free space of the hosts that serve the instance now, this node
/// included. A host remembers what the others said for a moment, as it places
/// buckets by it.
pub(super) fn serving(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<BTreeMap<String, u64>, ProtocolError> {
    let nodes: BTreeSet<String> = hosts(ctx, instance_id)?
        .into_iter()
        .filter(|h| h.online && h.enabled)
        .map(|h| h.node_id)
        .collect();
    let run = app::running(instance_id);
    let free: Vec<(String, u64)> = block_on(async {
        if let Some(run) = run {
            return run.platform.free_space(&nodes).await;
        }
        let local = app::local_node_id();
        let ask = nodes.iter().filter(|n| **n != local).map(|n| async move {
            let free = app::cluster::free_space(instance_id, n).await.ok()?;
            Some((n.clone(), free))
        });
        let answers = futures::future::join_all(ask).await;
        answers.into_iter().flatten().collect()
    })?;
    Ok(free.into_iter().collect())
}

/// The serving host with the most free space.
pub(super) fn roomiest(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<Option<String>, ProtocolError> {
    let free = serving(ctx, instance_id)?;
    Ok(free
        .into_iter()
        .max_by(|(a, free_a), (b, free_b)| free_a.cmp(free_b).then_with(|| b.cmp(a)))
        .map(|(node, _)| node))
}

/// Starts the instance on this node; the error also when it is not served
/// for a reason of its own (the node waits for the instance's keys).
pub(super) fn start_here(
    ctx: &HandlerContext,
    instance_id: &str,
    data_dir: &std::path::Path,
) -> (bool, Option<String>) {
    match run_sync_handler(|| app::start(&ctx.state.db, instance_id, data_dir)) {
        Ok(true) => (true, None),
        Ok(false) => (false, app::last_error(instance_id)),
        Err(e) => (false, Some(format!("{e:#}"))),
    }
}

/// Starts or stops the store after a change of its settings, and says why it
/// does not run when it should.
fn apply(
    ctx: &HandlerContext,
    instance_id: &str,
) -> Result<(bool, Option<String>, Option<ErrorReason>), ProtocolError> {
    let data_dir =
        crate::addon::fs_sandbox::addon_data_dir(crate::services::org::DEFAULT_ORG_ID, instance_id)
            .map_err(|e| ProtocolError::internal(format!("instance data dir: {e:?}")))?;
    let (running, error) = start_here(ctx, instance_id, &data_dir);
    let mut problem = app::last_problem(instance_id).filter(|_| !running);
    if let Some(reason) = &mut problem {
        name_the_node(ctx, reason);
    }
    Ok((running, error, problem))
}

pub(super) fn node_settings_set(
    ctx: &HandlerContext,
    instance_id: &str,
    settings: &S3NodeSettings,
) -> Result<S3Payload, ProtocolError> {
    require_host_admin(ctx, instance_id)?;
    let me = user_id(ctx)?;
    let node_id = app::local_node_id();
    run_sync_handler(|| app::set_node_settings(&ctx.state.db, instance_id, &node_id, settings, me))
        .map_err(settings_refused)?;
    let (running, error, problem) = apply(ctx, instance_id)?;
    Ok(S3Payload::NodeSettingsSetResponse {
        instance_id: instance_id.to_string(),
        running,
        error,
        problem,
    })
}

pub(super) fn node_check(
    ctx: &HandlerContext,
    instance_id: &str,
    settings: Option<&S3NodeSettings>,
) -> Result<S3Payload, ProtocolError> {
    require_host_admin(ctx, instance_id)?;
    let db = &ctx.state.db;
    let org = org_of(ctx)?;
    let node_id = app::local_node_id();
    let data_dir = app::instance_data_dir(instance_id).map_err(db_err)?;
    // Disks are looked at, some of which may have to spin up first.
    run_sync_handler(|| {
        let settings = match settings {
            Some(s) => s.clone(),
            None => app::node_settings(db, instance_id, &node_id)
                .map_err(db_err)?
                .unwrap_or_else(|| setup::propose(db, instance_id, &node_id, &data_dir)),
        };
        let problem = match setup::check(db, instance_id, &node_id, &data_dir, &settings) {
            Ok(()) => None,
            Err(e) => match setup::reason_of(&e) {
                Some(reason) => Some(reason),
                None => return Err(db_err(e)),
            },
        };
        let folder = std::path::Path::new(&settings.volume_path);
        let space = folder
            .is_absolute()
            .then(|| setup::space_of(folder))
            .flatten();
        Ok(S3Payload::NodeCheckResponse {
            instance_id: instance_id.to_string(),
            node_id: node_id.clone(),
            folder_exists: folder.is_dir(),
            free_bytes: space.map(|s| s.free),
            total_bytes: space.map(|s| s.total),
            problem,
            settings,
            index_dbs: app::index::choices(db, org).map_err(db_err)?,
        })
    })
}

pub(super) fn host_switch(
    ctx: &HandlerContext,
    instance_id: &str,
    on: bool,
) -> Result<S3Payload, ProtocolError> {
    require_host_admin(ctx, instance_id)?;
    let me = user_id(ctx)?;
    let node_id = app::local_node_id();
    run_sync_handler(|| setup::switch(&ctx.state.db, instance_id, &node_id, on, me))
        .map_err(settings_refused)?;
    let (running, _, problem) = apply(ctx, instance_id)?;
    Ok(S3Payload::HostSwitchResponse {
        instance_id: instance_id.to_string(),
        running,
        problem,
    })
}
