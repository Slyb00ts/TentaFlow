// =============================================================================
// File: dispatch/environment.rs - node environment identity + manual
//       config-bundle pull (ROADMAP Z12)
// =============================================================================
//
// Two families of operation behind `MessageBody::EnvironmentPromotionBody`:
//
//   1. The node's OWN environment identity (`GetKind`/`SetKind`,
//      `SetStrictIsolation`) - `SetKind` toward Prod is fail-closed on
//      `confirm_environment_name == "PROD"`, validated HERE, not merely by a
//      disabled button in the UI (ZADANIA.md Z12 pitfall #8).
//   2. The manual config-bundle pull wizard (`ExportBundle`/
//      `ImportFromFile`/`PullDonorList`/`PullStart`/`PullStatus`/
//      `ImportPreviewDiff`/`ImportApply`), modeled on `mesh-baseline-adopt.js`
//      (`PHASE_ORDER` Elected -> Receiving -> Importing -> Imported ->
//      Completed). `ImportApply` toward a HIGHER-ranked environment (in
//      particular Prod) is fail-closed on `confirm_environment_name`
//      matching the target environment's name, independently of `SetKind`'s
//      own gate (pitfall #6) - two separate fields on two separate requests,
//      never one reused for both.
//
// Pending pulls are held in-process (a fetched-but-not-yet-applied bundle is
// not worth persisting across a restart) keyed by a random `pull_id`.
// =============================================================================

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use dashmap::DashMap;
use serde_json::json;
use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::environment::{
    EnvironmentChange, EnvironmentDiffEntry, EnvironmentExportBundleResponse,
    EnvironmentGetKindResponse, EnvironmentImportApplyResponse,
    EnvironmentImportPreviewDiffResponse, EnvironmentNeed, EnvironmentPromotionPayload,
    EnvironmentPullDonorInfo, EnvironmentPullDonorListResponse, EnvironmentPullStartResponse,
    EnvironmentPullStatusResponse, EnvironmentSetKindResponse,
    EnvironmentSetStrictIsolationResponse, NodeEnvironment,
};
use tentaflow_protocol::mesh::MeshCommandType;
use tentaflow_protocol::{MessageBody, ProtocolError, ProtocolErrorCode, SessionAuth};

use super::HandlerContext;
use crate::db::repository;
use crate::mesh::peer_registry::TrustStateTag;
use crate::services::config_bundle::preview::Entry;
use crate::services::config_bundle::{self, items::Need, ConfigBundle};
use crate::services::environment as env_settings;

fn db_err(e: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::internal(format!("environment database error: {e}"))
}

fn user_uuid(ctx: &HandlerContext) -> Option<String> {
    match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => {
            Some(uuid::Uuid::from_bytes(*user_id).to_string())
        }
        _ => None,
    }
}

#[path = "environment_import.rs"]
mod import;

/// The organization whose topics, services and schedules a bundle carries.
fn org_id(ctx: &HandlerContext) -> Result<&str, ProtocolError> {
    let org = ctx.org_context.as_ref().map(|org| org.org_id.as_str());
    org.ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

#[derive(Clone)]
struct PendingPull {
    donor_node_id: String,
    bundle: ConfigBundle,
    /// What the last preview was compared with, by selection key.
    seen: HashMap<String, String>,
    // File-transport import carries a `source_environment` the CLIENT wrote
    // into the archive it uploaded - nothing here vouches for it the way a
    // trust-paired QUIC donor's own `ConfigBundleExport` response does
    // (P2-4). `true` for `ImportFromFileRequest`, `false` for `PullStart`.
    from_file: bool,
    created_at_ms: u64,
}

/// Held only for the wizard's own request/preview/apply round-trip, so an
/// abandoned pull (browser closed mid-wizard, admin never applies) must not
/// accumulate forever: bundles can carry MB-scale flow JSON, and each pull
/// holds one in full (P2-5). Both bounds are enforced together on every
/// insert; the TTL alone also self-heals a slow trickle of abandoned pulls
/// that never hits the entry cap.
const PENDING_PULL_TTL_MS: u64 = 15 * 60 * 1000;
const PENDING_PULL_MAX_ENTRIES: usize = 64;

fn pending_pulls() -> &'static DashMap<String, PendingPull> {
    static PENDING: OnceLock<DashMap<String, PendingPull>> = OnceLock::new();
    PENDING.get_or_init(DashMap::new)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Sweeps TTL-expired pulls, then - if still at/over capacity - evicts the
/// single oldest surviving entry to make room. Called on every insert so the
/// map never grows past `PENDING_PULL_MAX_ENTRIES` regardless of poll
/// traffic on `PullStatus`/`ImportPreviewDiff` (which only read, never sweep).
fn insert_pending_pull(pull_id: String, pending: PendingPull) {
    let map = pending_pulls();
    let now = now_ms();
    map.retain(|_, p| now.saturating_sub(p.created_at_ms) < PENDING_PULL_TTL_MS);
    if map.len() >= PENDING_PULL_MAX_ENTRIES {
        if let Some(oldest_id) = map
            .iter()
            .min_by_key(|entry| entry.value().created_at_ms)
            .map(|entry| entry.key().clone())
        {
            map.remove(&oldest_id);
        }
    }
    map.insert(pull_id, pending);
}

// =============================================================================
// Own environment identity - GetKind / SetKind / SetStrictIsolation
// =============================================================================

/// How long a switch waits for the bus replica sets to go on without this
/// node. The console gives a request up after 30 s.
const LEAVE_REPLICA_SETS_BUDGET: Duration = Duration::from_secs(20);

/// How many of the copies that stayed behind an audit row names.
const AUDITED_KEPT_COPIES: usize = 50;

/// Takes this node's copies out of the replica sets of one bus instance before
/// the node changes its environment from `from` to `to` (PLAN-M2 §1b fencing
/// point 4). Before and not after: from the switch on the mesh lets no bus
/// frame through between the two environments, and a row this node writes
/// goes into the ledger of the new one, which the copies it left never read.
///
/// A copy its set cannot let go stays in the set: the partition runs with one
/// copy missing, the console shows that copy as behind or its node as down, and
/// the audit row says why. The switch is not held up for it. It is refused,
/// with nothing switched, only while this node is needed to finish a change of
/// a set it has agreed to, or the copies it leaves have not received the new
/// set yet: gone, it could leave that partition without a leader.
///
/// One audit row per instance, not per partition (PLAN-M2 §1b pt.4): the
/// leaders audit each copy they take out. `None` (no coordinator: every
/// partition has one copy, here) is a no-op. Blocking.
fn leave_bus_replica_sets(
    coordinator: Option<std::sync::Arc<dyn crate::bus::ReplicationCoordinator>>,
    db: &crate::db::DbPool,
    instance_id: &str,
    local_node_id: &str,
    from: NodeEnvironment,
    to: NodeEnvironment,
    budget: Duration,
) -> Result<(), ProtocolError> {
    let Some(coordinator) = coordinator else {
        return Ok(());
    };
    record_departure(
        coordinator.leave_replica_sets(budget),
        db,
        instance_id,
        local_node_id,
        from,
        to,
    )
}

/// What came of `leave_bus_replica_sets` for the switch and for the audit log.
fn record_departure(
    outcome: Result<crate::bus::Departure, crate::bus::ReplError>,
    db: &crate::db::DbPool,
    instance_id: &str,
    local_node_id: &str,
    from: NodeEnvironment,
    to: NodeEnvironment,
) -> Result<(), ProtocolError> {
    let departure = outcome.map_err(|e| {
        ProtocolError::new(
            ProtocolErrorCode::Conflict,
            format!(
                "the environment was not changed, because the copies of a bus partition are \
                 still being changed ({e}); try again in a minute"
            ),
        )
    })?;
    let kept: Vec<String> = departure
        .kept
        .iter()
        .take(AUDITED_KEPT_COPIES)
        .map(|copy| {
            format!(
                "{}/{}/{}: {}",
                copy.org_id, copy.topic, copy.partition, copy.reason
            )
        })
        .collect();
    let _ = repository::log_audit(
        db,
        None,
        None,
        "bus.replica.evicted_env_change",
        None,
        Some(
            &json!({
                "instance_id": instance_id,
                "node_id": local_node_id,
                "from": from.as_str(),
                "to": to.as_str(),
                "partitions_evicted": departure.left,
                "partitions_kept": departure.kept.len(),
                "kept": kept,
            })
            .to_string(),
        ),
        None,
        Some(local_node_id),
    );
    Ok(())
}

#[handler(variant = "EnvironmentGetKindRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn environment_get_kind(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let kind = env_settings::get_node_environment(&ctx.state.db);
    let isolation_strict = env_settings::is_isolation_strict(&ctx.state.db);
    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::GetKindResponse(EnvironmentGetKindResponse {
            kind,
            isolation_strict,
        }),
    ))
}

#[handler(variant = "EnvironmentSetKindRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn environment_set_kind(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(EnvironmentPromotionPayload::SetKindRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentSetKindRequest",
            ))
        }
    };

    // Fail-closed server-side gate (pitfall #8) - a disabled UI button is UX
    // only, never the actual guarantee. `SetKind` carries its OWN
    // `confirm_environment_name`, independent of `ImportApply`'s.
    if payload.new_kind == NodeEnvironment::Prod
        && payload.confirm_environment_name.as_deref() != Some("PROD")
    {
        return Err(ProtocolError::bad_request(
            "switching to Prod requires confirm_environment_name == \"PROD\"",
        ));
    }

    // Ledger FIRST, settings SECOND (P1-5): `settings.node_environment` is the
    // canonical source of truth, so it must only ever advance to a value the
    // ledger has ALREADY committed to - never the other way around. Flipping
    // settings first (the previous order) left a window where a
    // `switch_node_environment` failure stranded settings pointing at the new
    // environment while the ledger (and every admission/outbox/resolver
    // decision keyed off it) stayed on the old one, with no rollback.
    let from = env_settings::get_node_environment(&ctx.state.db);
    if payload.new_kind != from {
        let (db, node_id, to) = (
            ctx.state.db.clone(),
            ctx.state.local_node_id.to_string(),
            payload.new_kind,
        );
        tokio::task::spawn_blocking(move || {
            let until = Instant::now() + LEAVE_REPLICA_SETS_BUDGET;
            for bus_service in crate::bus::running_instances() {
                leave_bus_replica_sets(
                    bus_service.replication(),
                    &db,
                    bus_service.instance_id(),
                    &node_id,
                    from,
                    to,
                    until.saturating_duration_since(Instant::now()),
                )?;
            }
            Ok::<(), ProtocolError>(())
        })
        .await
        .map_err(|e| ProtocolError::internal(format!("environment switch failed: {e}")))??;
    }
    let reseeded = crate::sync::runtime::switch_node_environment(payload.new_kind)
        .map_err(|e| ProtocolError::internal(format!("environment switch failed: {e}")))?;
    env_settings::set_node_environment(&ctx.state.db, payload.new_kind).map_err(db_err)?;

    // TentaBus Z12 fencing (SUM/tentabus/PLAN.md §4.4 pt.1): `BusService`
    // caches the node's environment (`publish`/`open_consumer`'s hot paths
    // must not re-read `settings.node_environment` from SQLite on every
    // call) - a `SetKind` that lands after the cache was primed must
    // invalidate it immediately, or every open `ConsumerHandle` and the
    // service itself keep enforcing fencing against the STALE environment
    // until this node restarts. plan-app-platform §7 W4 finding 6:
    // iterates EVERY running instance (`bus::running_instances()`), not
    // `bus::global()` - with two instances enabled, `global()` returns
    // `None` (its own §7 W4 finding 3 fix: it only ever resolves the
    // single-instance shim), so a node-environment change would silently
    // stop invalidating either engine's cache the moment a second instance
    // is enabled. Zero running instances is a no-op, not an error.
    for bus_service in crate::bus::running_instances() {
        bus_service.invalidate_environment_cache();
    }

    // The same for replication: it was started for the old environment and
    // names that one on every frame, so a copy whose set did not let it go
    // would go on being fed from there.
    if payload.new_kind != from {
        tokio::task::spawn_blocking(crate::bus::native::restart_replication)
            .await
            .map_err(|e| ProtocolError::internal(format!("replication restart failed: {e}")))?;
    }

    // Immediate rebuild (P2-8) - the catalog stamps `trusted_nodes.environment`
    // vs the LOCAL environment at snapshot-build time (`build_service_model_
    // entries`), so a stale snapshot after a `SetKind` would keep serving the
    // pre-switch instance set until the next unrelated rebuild trigger fired
    // (a full window of either wrongly-hidden or wrongly-exposed instances).
    ctx.state.router.rebuild_catalog();

    let _ = repository::log_audit(
        &ctx.state.db,
        user_uuid(ctx).as_deref(),
        None,
        "environment.changed",
        None,
        Some(
            &json!({
                "from": from.as_str(),
                "to": payload.new_kind.as_str(),
                "reseeded_operations": reseeded,
            })
            .to_string(),
        ),
        None,
        Some(&ctx.state.local_node_id),
    );

    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::SetKindResponse(EnvironmentSetKindResponse {
            kind: payload.new_kind,
            reseeded_operations: reseeded as u64,
        }),
    ))
}

#[handler(variant = "EnvironmentSetStrictIsolationRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn environment_set_strict_isolation(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(
            EnvironmentPromotionPayload::SetStrictIsolationRequest(p),
        ) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentSetStrictIsolationRequest",
            ))
        }
    };
    env_settings::set_isolation_strict(&ctx.state.db, payload.strict).map_err(db_err)?;
    let _ = repository::log_audit(
        &ctx.state.db,
        user_uuid(ctx).as_deref(),
        None,
        "environment.isolation_strict_toggled",
        None,
        Some(&json!({ "strict": payload.strict }).to_string()),
        None,
        Some(&ctx.state.local_node_id),
    );
    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::SetStrictIsolationResponse(
            EnvironmentSetStrictIsolationResponse {
                strict: payload.strict,
            },
        ),
    ))
}

// =============================================================================
// Config bundle - file transport (export local, import a previously
// downloaded/received archive).
// =============================================================================

#[handler(variant = "EnvironmentExportBundleRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn environment_export_bundle(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let exported = config_bundle::export_bundle(
        &ctx.state.db,
        &ctx.state.local_node_id,
        org_id(ctx)?,
        &import::may_read(ctx),
    )
    .map_err(|e| ProtocolError::internal(format!("export failed: {e}")))?;
    let table_counts =
        exported
            .table_counts
            .into_iter()
            .map(|(table, row_count)| {
                tentaflow_protocol::environment::EnvironmentBundleTableCount { table, row_count }
            })
            .collect();
    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::ExportBundleResponse(EnvironmentExportBundleResponse {
            filename: exported.filename,
            archive_bytes: exported.archive_bytes,
            manifest_sha256: exported.manifest_sha256,
            source_environment: exported.bundle.source_environment,
            table_counts,
        }),
    ))
}

/// File-transport import: stores the uploaded bundle as a pending pull (the
/// local node as its own "donor" label - file transport carries no live
/// donor node id), ready for `ImportPreviewDiff`/`ImportApply` exactly like a
/// QUIC pull.
#[handler(variant = "EnvironmentImportFromFileRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn environment_import_from_file(
    req: &MessageBody,
    _ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(
            EnvironmentPromotionPayload::ImportFromFileRequest(p),
        ) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentImportFromFileRequest",
            ))
        }
    };
    let bundle = config_bundle::parse_bundle(&payload.archive_bytes)
        .map_err(|e| ProtocolError::bad_request(format!("invalid config bundle file: {e}")))?;
    let pull_id = uuid::Uuid::new_v4().to_string();
    let donor_node_id = bundle.source_node_id.clone();
    insert_pending_pull(
        pull_id.clone(),
        PendingPull {
            donor_node_id,
            bundle,
            seen: HashMap::new(),
            from_file: true,
            created_at_ms: now_ms(),
        },
    );
    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::PullStartResponse(EnvironmentPullStartResponse {
            pull_id,
            phase: "imported".to_string(),
            error: None,
        }),
    ))
}

// =============================================================================
// Config bundle - QUIC pull wizard (donor select -> start -> poll).
// =============================================================================

#[handler(variant = "EnvironmentPullDonorListRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn environment_pull_donor_list(
    _req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let local_node_id = ctx.state.local_node_id.as_ref();
    let donors: Vec<EnvironmentPullDonorInfo> = ctx
        .state
        .mesh_peer_store
        .registry()
        .map(|reg| {
            reg.snapshot_summary()
                .into_iter()
                .filter(|s| matches!(s.trust, TrustStateTag::Trusted))
                .filter_map(|s| {
                    let node_id = hex::encode(s.node_id);
                    if node_id == local_node_id {
                        return None;
                    }
                    let hostname = if s.hostname.is_empty() {
                        node_id.clone()
                    } else {
                        (*s.hostname).to_string()
                    };
                    // Fail-closed (P1-2): a peer whose environment is unknown
                    // (no active `trusted_nodes` row, or a NULL pre-Z12 row)
                    // never appears as a pull donor candidate - showing it as
                    // "prod" by default would let an operator pull config from
                    // a peer whose real environment nobody actually confirmed.
                    let environment =
                        repository::get_trusted_node_environment(&ctx.state.db, &node_id)
                            .ok()
                            .flatten()?;
                    Some(EnvironmentPullDonorInfo {
                        node_id,
                        hostname,
                        environment,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::PullDonorListResponse(EnvironmentPullDonorListResponse {
            donors,
        }),
    ))
}

#[handler(variant = "EnvironmentPullStartRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn environment_pull_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(EnvironmentPromotionPayload::PullStartRequest(p)) => {
            p
        }
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentPullStartRequest",
            ))
        }
    };

    let is_trusted = ctx
        .state
        .mesh_security
        .as_ref()
        .map_or(false, |s| s.is_trusted(&payload.donor_node_id));
    if !is_trusted {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "donor node is not a trusted paired peer",
        ));
    }
    let qm = ctx
        .state
        .quic_mesh
        .clone()
        .ok_or_else(|| ProtocolError::internal("mesh manager unavailable"))?;

    let response = qm
        .send_command(&payload.donor_node_id, MeshCommandType::ConfigBundleExport)
        .await
        .map_err(|e| {
            ProtocolError::new(
                ProtocolErrorCode::Internal,
                format!("config bundle pull from donor failed: {e}"),
            )
        })?;

    if !response.ok {
        return Ok(MessageBody::EnvironmentPromotionBody(
            EnvironmentPromotionPayload::PullStartResponse(EnvironmentPullStartResponse {
                pull_id: String::new(),
                phase: "failed".to_string(),
                error: response.error,
            }),
        ));
    }

    let archive_bytes = match response.payload {
        tentaflow_protocol::mesh::MeshCommandResponsePayload::ConfigBundleExport {
            archive_bytes,
            manifest_sha256,
            ..
        } => {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(&archive_bytes);
            let actual = hex::encode(hasher.finalize());
            if actual != manifest_sha256 {
                return Err(ProtocolError::new(
                    ProtocolErrorCode::Internal,
                    "config bundle integrity check failed (sha256 mismatch)",
                ));
            }
            archive_bytes
        }
        _ => {
            return Err(ProtocolError::new(
                ProtocolErrorCode::Internal,
                "donor returned an unexpected response payload",
            ))
        }
    };

    let bundle = config_bundle::parse_bundle(&archive_bytes)
        .map_err(|e| ProtocolError::internal(format!("invalid config bundle from donor: {e}")))?;
    let pull_id = uuid::Uuid::new_v4().to_string();
    insert_pending_pull(
        pull_id.clone(),
        PendingPull {
            donor_node_id: payload.donor_node_id.clone(),
            bundle,
            seen: HashMap::new(),
            from_file: false,
            created_at_ms: now_ms(),
        },
    );

    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::PullStartResponse(EnvironmentPullStartResponse {
            pull_id,
            phase: "imported".to_string(),
            error: None,
        }),
    ))
}

#[handler(variant = "EnvironmentPullStatusRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn environment_pull_status(
    req: &MessageBody,
    _ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(EnvironmentPromotionPayload::PullStatusRequest(
            p,
        )) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentPullStatusRequest",
            ))
        }
    };
    let phase = if pending_pulls().contains_key(&payload.pull_id) {
        "imported".to_string()
    } else {
        "failed".to_string()
    };
    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::PullStatusResponse(EnvironmentPullStatusResponse {
            pull_id: payload.pull_id.clone(),
            phase,
            error: None,
        }),
    ))
}

#[handler(variant = "EnvironmentImportPreviewDiffRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub fn environment_import_preview_diff(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(
            EnvironmentPromotionPayload::ImportPreviewDiffRequest(p),
        ) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentImportPreviewDiffRequest",
            ))
        }
    };
    let mut pending = pending_pulls()
        .get_mut(&payload.pull_id)
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "unknown pull_id"))?;
    let here = import::here(ctx, org_id(ctx)?, &import::may_read(ctx)).map_err(db_err)?;
    let bundle = here.place(&pending.bundle);
    let diff = here.preview(&bundle).map_err(db_err)?;
    pending.seen = diff
        .added
        .iter()
        .chain(&diff.changed)
        .map(|entry| (entry.selection_key(), entry.mark.clone()))
        .collect();

    let _ = repository::log_audit(
        &ctx.state.db,
        user_uuid(ctx).as_deref(),
        None,
        "environment.pull_previewed",
        Some(&format!("node:{}", pending.donor_node_id)),
        Some(
            &json!({
                "from_environment": diff.from_environment.as_str(),
                "to_environment": diff.to_environment.as_str(),
                "added": diff.added.len(),
                "changed": diff.changed.len(),
                "skipped": diff.skipped.len(),
            })
            .to_string(),
        ),
        None,
        Some(&ctx.state.local_node_id),
    );

    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::ImportPreviewDiffResponse(
            EnvironmentImportPreviewDiffResponse {
                pull_id: payload.pull_id.clone(),
                from_environment: diff.from_environment,
                to_environment: diff.to_environment,
                added: diff.added.into_iter().map(to_wire_entry).collect(),
                changed: diff.changed.into_iter().map(to_wire_entry).collect(),
                skipped: diff.skipped.into_iter().map(to_wire_entry).collect(),
                flows_count: bundle.flows.len() as u32,
                settings_count: bundle.settings.len() as u32,
                aliases_count: bundle.model_aliases.len() as u32,
                unchanged_count: diff.unchanged,
                needs_confirmation: needs_confirmation(
                    diff.from_environment,
                    diff.to_environment,
                    pending.from_file,
                ),
                from_file: pending.from_file,
                exported_at: bundle.exported_at,
                source_name: bundle.source_name,
            },
        ),
    ))
}

fn to_wire_need(need: Need) -> EnvironmentNeed {
    EnvironmentNeed {
        kind: need.kind,
        name: need.name,
        block: need.block,
        block_kind: need.block_kind,
    }
}

fn to_wire_entry(e: Entry) -> EnvironmentDiffEntry {
    EnvironmentDiffEntry {
        table: e.table,
        resource_id: e.resource_id,
        label: e.label,
        changes: e
            .changes
            .into_iter()
            .map(|change| EnvironmentChange {
                part: change.part,
                part_kind: change.kind,
                field: change.field,
                before: change.before,
                after: change.after,
            })
            .collect(),
        keeps_history: e.keeps_history,
        needs: e.needs.into_iter().map(to_wire_need).collect(),
        reason: e.reason,
    }
}

/// Fail-closed server-side gate (D-Z12.8 / pitfall #6) - a promotion upward (in
/// particular anything landing on Prod) requires the target environment's name
/// typed EXACTLY, independently of whether the client ever showed the warning.
/// Own field, own gate - NOT the same one `SetKind` uses (pitfall #6).
///
/// File-transport import is additionally gated whenever the LOCAL (target)
/// environment is Prod, regardless of rank (P2-4): the environment a file
/// bundle comes from is whatever the uploaded archive itself claims - nobody
/// vouches for it the way a trust-paired QUIC donor's own `ConfigBundleExport`
/// response does, so a bundle that lies about being "prod" must not bypass the
/// confirmation.
fn needs_confirmation(from: NodeEnvironment, to: NodeEnvironment, from_file: bool) -> bool {
    to > from || (from_file && to == NodeEnvironment::Prod)
}

#[handler(variant = "EnvironmentImportApplyRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn environment_import_apply(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::EnvironmentPromotionBody(EnvironmentPromotionPayload::ImportApplyRequest(
            p,
        )) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected EnvironmentImportApplyRequest",
            ))
        }
    };
    // A copy: the lock of the map must not be held while the parts are written.
    let pending = pending_pulls()
        .get(&payload.pull_id)
        .map(|pending| pending.value().clone())
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::NotFound, "unknown pull_id"))?;

    let from_environment = pending.bundle.source_environment;
    let to_environment = env_settings::get_node_environment(&ctx.state.db);
    let expected = to_environment.as_str().to_uppercase();
    if needs_confirmation(from_environment, to_environment, pending.from_file)
        && payload.confirm_environment_name.as_deref() != Some(expected.as_str())
    {
        return Err(ProtocolError::bad_request(format!(
            "promoting from {from_environment} to {to_environment} requires \
             confirm_environment_name == \"{expected}\""
        )));
    }

    let keys = &payload.selected_resource_keys;
    let result = import::apply(ctx, &pending.bundle, keys, &pending.seen)
        .await
        .map_err(db_err)?;
    // With something refused the person goes back to the preview and tries again.
    if result.failed.is_empty() {
        pending_pulls().remove(&payload.pull_id);
    }
    let PendingPull {
        donor_node_id,
        from_file,
        ..
    } = pending;
    let imported_count = result.imported.len() as u32;
    let keys_of = |entries: &[EnvironmentDiffEntry]| -> Vec<String> {
        let keys = entries.iter();
        keys.map(|entry| config_bundle::preview::selection_key(&entry.table, &entry.resource_id))
            .collect()
    };

    let _ = repository::log_audit(
        &ctx.state.db,
        user_uuid(ctx).as_deref(),
        None,
        "environment.pull_imported",
        Some(&format!("node:{donor_node_id}")),
        Some(
            &json!({
                "from_environment": from_environment.as_str(),
                // File-transport `from_environment` is a self-reported claim
                // in the uploaded archive (P2-4) - flagged so an auditor
                // never conflates it with the QUIC path's donor-attested
                // value.
                "from_environment_unverified": from_file,
                "to_environment": to_environment.as_str(),
                "imported_count": imported_count,
                "imported": keys_of(&result.imported),
                "failed": keys_of(&result.failed),
                "confirm_environment_name": payload.confirm_environment_name,
            })
            .to_string(),
        ),
        None,
        Some(&ctx.state.local_node_id),
    );

    Ok(MessageBody::EnvironmentPromotionBody(
        EnvironmentPromotionPayload::ImportApplyResponse(EnvironmentImportApplyResponse {
            applied: true,
            imported_count,
            demoted_flows: result.demoted,
            imported: result.imported,
            failed: result.failed,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::environment::EnvironmentSetKindRequest;

    /// `environment_set_kind` calls `sync::runtime::switch_node_environment`,
    /// which needs the process-global `SYNC_RUNTIME` singleton
    /// (`sync::runtime::init`) - production always has one (booted at
    /// startup), but a bare `HandlerContext` fixture does not. `init` is
    /// idempotent (a second call in the same process returns the existing
    /// runtime), so this is safe to call from every test in this module;
    /// only the FIRST call actually opens the Fjall ledger.
    ///
    /// Environment (unlike `AppState::for_test()`'s own fresh per-test
    /// SQLite pool) lives in ONE Fjall ledger shared by the WHOLE test
    /// binary - `resolver.rs`'s environment-fencing tests read the exact
    /// same `sync::runtime::core_environment()` (ROADMAP Z12, P2-11).
    /// Without serialization, two tests in different modules that both flip
    /// it (this module's `SetKind` tests do, on purpose) can interleave and
    /// make each other's assertions depend on execution order. Held for the
    /// FULL test body (the caller keeps the returned guard alive, not just
    /// during setup) and always resets to `Prod` before returning, so every
    /// test that uses this fixture observes the SAME starting point
    /// regardless of what ran before it in the same process.
    fn locked_env_fixture() -> std::sync::MutexGuard<'static, ()> {
        let guard = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // `OnceLock`, not `std::sync::Once`: a `Once` poisons forever the
        // moment its closure panics, so a transient `Fjall(Locked)` (another
        // test in the binary still holding the ledger under the shared HOME
        // at the exact instant this fixture races to open it first) would
        // brick every later test that shares this fixture. `OnceLock` is
        // only marked done AFTER a successful `init`, so a failed attempt
        // lets the next test retry cleanly instead of inheriting a poison.
        static INITIALIZED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if INITIALIZED.get().is_none() {
            let tmp = tempfile::tempdir().expect("tempdir");
            std::env::set_var("HOME", tmp.path());
            std::env::set_var("TENTAFLOW_HOME", tmp.path());

            let conn = rusqlite::Connection::open_in_memory().expect("open db");
            crate::db::migrations::run(&conn).expect("run migrations");
            let db: crate::db::DbPool = std::sync::Arc::new(crate::db::Db::from_connection(conn));
            let cipher = std::sync::Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]));
            let security = std::sync::Arc::new(
                crate::mesh::security::MeshSecurity::new(db.clone(), cipher.clone())
                    .expect("mesh security"),
            );
            // Retry with backoff on a transient lock instead of failing
            // outright - up to ~30s, matching the other Fjall-init fixtures
            // in the test binary (`resolver.rs`, `dispatch/mod.rs`).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                match crate::sync::runtime::init(db.clone(), security.clone()) {
                    Ok(_) => break,
                    Err(crate::sync::ledger::SyncLedgerError::Fjall(fjall::Error::Locked))
                        if std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    Err(e) => panic!("sync runtime init: {e:?}"),
                }
            }
            // The ledger stays open for the rest of the process; the tempdir
            // handle is intentionally leaked (not dropped) so its path stays
            // valid for the runtime's lifetime.
            std::mem::forget(tmp);
            let _ = INITIALIZED.set(());
        }
        if crate::sync::runtime::core_environment() != NodeEnvironment::Prod {
            crate::sync::runtime::switch_node_environment(NodeEnvironment::Prod)
                .expect("reset environment to prod baseline");
        }
        guard
    }

    fn ctx_admin() -> (HandlerContext, std::sync::MutexGuard<'static, ()>) {
        let guard = locked_env_fixture();
        let ctx = HandlerContext {
            origin: crate::dispatch::RequestOrigin::Local,
            session: SessionAuth::UserSession {
                user_id: *uuid::Uuid::new_v4().as_bytes(),
                role: Some("admin".to_string()),
            },
            correlation_id: 1,
            connection_id: 0,
            resume_secret: None,
            state: crate::dispatch::state::AppState::for_test(),
            org_context: None,
        };
        crate::dispatch::seed_session_account(&ctx);
        (ctx, guard)
    }

    fn set_kind_body(new_kind: NodeEnvironment, confirm: Option<&str>) -> MessageBody {
        MessageBody::EnvironmentPromotionBody(EnvironmentPromotionPayload::SetKindRequest(
            EnvironmentSetKindRequest {
                new_kind,
                confirm_environment_name: confirm.map(str::to_string),
            },
        ))
    }

    // -------------------------------------------------------------------
    // SetKind - server-side confirmation gate (D-Z12.9, pitfall #8).
    // -------------------------------------------------------------------

    #[tokio::test]
    async fn set_kind_to_prod_without_confirmation_is_rejected() {
        let (ctx, _env_lock) = ctx_admin();
        let (body, is_err) =
            crate::dispatch::dispatch(&set_kind_body(NodeEnvironment::Prod, None), &ctx).await;
        assert!(is_err, "SetKind to Prod without confirmation must fail");
        match body {
            MessageBody::Error(e) => assert_eq!(e.code, ProtocolErrorCode::BadRequest),
            other => panic!("expected BadRequest error, got {other:?}"),
        }
    }

    // -------------------------------------------------------------------
    // ImportApply - server-side confirmation gate for upward promotion
    // (D-Z12.8, pitfall #6), independent of `SetKind`'s own gate.
    // -------------------------------------------------------------------

    // -------------------------------------------------------------------
    // TentaBus: what a switch does with this node's copies (PLAN-M2 §1b pt.4)
    // -------------------------------------------------------------------

    /// One audit row per instance and switch, naming the copies that stayed
    /// and why. A change this node is needed for refuses the switch and is not
    /// audited as one.
    #[test]
    fn a_switch_audits_what_became_of_the_bus_copies() {
        let state = crate::dispatch::state::AppState::for_test();
        let record = |outcome| {
            record_departure(
                outcome,
                &state.db,
                "tentabus-00000001",
                "node-c",
                NodeEnvironment::Prod,
                NodeEnvironment::Test,
            )
        };
        let rows = || -> Vec<String> {
            let conn = state.db.read().expect("db");
            let mut stmt = conn
                .prepare(
                    "SELECT details FROM audit_log \
                     WHERE action = 'bus.replica.evicted_env_change'",
                )
                .expect("prepare");
            let rows = stmt
                .query_map([], |row| row.get(0))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            rows
        };

        let refused = record(Err(crate::bus::ReplError::ReplicaAddUnconfirmed {
            topic: "orders".to_string(),
            partition: 3,
        }))
        .expect_err("a change is open");
        assert_eq!(refused.code, ProtocolErrorCode::Conflict);
        assert!(refused.message.contains("'orders'/3"), "{refused:?}");
        assert!(rows().is_empty());

        record(Ok(crate::bus::Departure {
            left: 2,
            kept: vec![crate::bus::KeptCopy {
                org_id: "org-1".to_string(),
                topic: "orders".to_string(),
                partition: 1,
                reason: "node-b is down".to_string(),
            }],
        }))
        .expect("the switch goes on");
        let rows = rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let details: serde_json::Value = serde_json::from_str(&rows[0]).expect("json");
        assert_eq!(details["instance_id"], "tentabus-00000001");
        assert_eq!(details["node_id"], "node-c");
        assert_eq!(details["partitions_evicted"], 2);
        assert_eq!(details["partitions_kept"], 1);
        assert_eq!(details["kept"][0], "org-1/orders/1: node-b is down");
    }
}
