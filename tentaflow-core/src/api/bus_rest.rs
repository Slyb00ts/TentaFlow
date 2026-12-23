// =============================================================================
// Plik: api/bus_rest.rs
// Opis: cienki zewnetrzny REST endpoint dla TentaBus (PLAN §6.5/M4) -
//       `POST /v1/bus/instances/{instance_id}/topics/{topic}/records`
//       publikuje batch rekordow (CBOR lub NDJSON), `GET` na tej samej
//       sciezce konsumuje przez long-poll (plan-app-platform §3.2). Dla
//       odbiorcow ABM/CWBK i systemow, ktore nie mowia przez mesh (PLAN
//       §6.5's own framing).
//
// Instance resolution (plan-app-platform §3.2): `instance_id` w sciezce
// jest walidowany ksztaltem (`BusInstanceId::parse`) PRZED jakimkolwiek
// odczytem z bazy, a nastepnie wymaga byc zainstalowana-i-wlaczona instancja
// TentaBus (`app_gate::instance_enabled`) - instancja wylaczona i instancja
// nigdy nie zainstalowana odpowiadaja identycznie (404
// `bus_instance_not_found`), zeby nie zdradzac ktora z nich to przypadek.
// Legacy sciezka bez segmentu instancji (`/v1/bus/topics/{topic}/records`)
// jest jedynym dopuszczonym kompatybilnosciowym skrotem: rozwiazuje sie
// przez `app_gate::sole_enabled_instance` - dokladnie jedna wlaczona
// instancja, albo 404 (zero), albo 409 `bus_instance_ambiguous` z lista
// kandydatow i wskazaniem nowej, jednoznacznej sciezki. W obu przypadkach
// silnik jest pobierany przez `bus::instance(&id)` (rejestr per-instancja),
// NIGDY przez `bus::global()` - zadanie zaadresowane do jednej instancji nie
// moze nigdy trafic do innej, nawet gdy ta inna akurat dziala sama na wezle.
//
// Org resolution (nie okreslone wprost w PLAN §6.5): caly istniejacy `/v1/*`
// surface (openai/server.rs) jest jednoorganizacyjny w praktyce - zaden
// handler tam nie ma pojecia `org_id`, `Principal`/`UserContext` tez go nie
// niosa. TentaBus jest jednak z zalozenia wieloorganizacyjny (`BusCallContext.
// org_id` wymagane wszedzie indziej), so every call names its organisation
// with an explicit `?org_id=`. Two kinds of key are accepted:
//
// * A user-bound key (`Principal::User`) acts as its user: membership in the
//   organisation is verified (`org::repo::get_user_role_in_org`, fail-closed
//   403), then `BusService::publish`/`open_consumer` run with `ctx.actor =
//   user_id` through `InstanceBusAuthorizer` (permission matrix + per-topic
//   ACL), exactly like every other caller of the bus.
// * A general key (`Principal::ApiKey`, package K, owner decision P5: one
//   general key may also carry read/write rights to the messages of chosen
//   topics) acts as the key itself (`ActorKind::ApiKey`, `ctx.actor` = key
//   uid). Its only rights are the topic's `api_key` ACL rows for exactly
//   `read`/`write` - default DENY, no matrix row, never `admin`, never a
//   reserved topic, never auto-creation (`bus_authorizer`'s `API KEY
//   SUBJECTS` doc). The right is checked before the instance is looked up
//   (on the legacy path: before it is resolved), so a key without a grant
//   learns nothing about which instances or topics exist, and again by the
//   engine's authorizer on the call itself. A key consumes only under its
//   own groups (`k:<key uid>` / `k:<key uid>.<name>`), which no other caller
//   may use. Its requests are audited under `api_key:<uid>` with the key's
//   name through `bus::key_audit`: the first request of every outcome at
//   once, the rest counted per minute and flushed.
//
// A group-bound key (`Principal::Group`) is refused: it has neither a user
// to act as nor grants of its own.
//
// Cluster routing (TB-04): a node that does not lead the topic hands the
// request to the node that does, so both verbs work on any node.
//
// * 503 with `Retry-After: 1` - nothing was written or consumed, so repeating
//   in a moment is safe (a commit of a topic split between leaders is the
//   exception, below): `bus_not_leader`, `bus_not_enough_replicas`,
//   `bus_partition_unavailable` (no leader at the moment, too few in-sync
//   replicas, no assignment yet; also a topic whose partitions are led by
//   several nodes, which is transient). The body is fixed text: no node ids,
//   epochs or reasons.
// * 504 without `Retry-After` - the request left this node and may have taken
//   effect: `bus_forward_outcome_unknown` (no answer from the leader) and
//   `bus_ack_timeout` (replicas did not acknowledge in time). A write may or
//   may not be in the log, and a repeat may store it twice even with an
//   idempotency key: the key is recorded only once the replicas confirm the
//   write. An automatic (`commit=auto`) read may have consumed and committed
//   records the caller never saw: it is at-most-once when its reply is lost;
//   a manual read commits nothing and is simply repeated. A commit
//   (idempotent) is repeated with the same body; for a topic split between
//   leaders a 503 or 504 may have applied part of it, and repeating the whole
//   body is safe.
// * 502 `bus_leader_failure` - the leader failed on its own side; not a state
//   that passes, so no `Retry-After`.
// * 409 `bus_environment_mismatch` without `Retry-After` - the topic belongs to
//   another environment (Dev, Test, Prod) than the node asked: nothing was
//   written, read or committed, and a repeat is refused the same way. Only a
//   caller with the right to the topic gets it.
// * 500 `bus_partially_published` without `Retry-After` - a partition group
//   of the batch landed (`error.acked`: in the log and confirmed as the
//   topic's `acks` requires) or may have (`error.uncertain`: the replicas did
//   not confirm it, or the leader it went to did not answer) before another
//   step failed. Whatever failed, the status is 500, which no client of
//   `clients/bus` repeats: repeating the whole batch stores the `acked`
//   partitions again. `error.cause` is the code of the failed step and
//   `error.cause_status` the status it has on its own. A batch whose schema
//   validation wrote a record to the dead-letter topic fails the same way,
//   even with nothing of the topic written, and so does a failing batch with
//   a record the topic's idempotency key dropped as a duplicate.
//   `error.record_partitions` is the partition of each record of the
//   request, in order (`null`: not routed to one, or dropped as a
//   duplicate), and `error.record_states` what became of it: `stored`,
//   `not_stored` (may be sent again), `uncertain` (the caller's choice),
//   `dlq` (its copy is in the dead-letter topic: never sent again) or
//   `duplicate` (its key is already stored, or an earlier record of the
//   request carries it: never sent again).
// =============================================================================

use crate::api::openai::server::{OpenAIBody, V1PeerIp};
use crate::auth::acl::Principal;
use crate::auth::actor::ActorKind;
use crate::bus::instance::BusInstanceId;
use crate::bus::key_audit;
use crate::bus::replication::consume_forward::ReadCommit;
use crate::bus::{
    self, BusAction, BusCallContext, BusServiceError, FetchedRecordMeta, PublishBatch,
    PublishRecord, PublishResult,
};
use crate::dispatch::app_gate::{self, SoleInstanceError};
use crate::routing::router::Router;
use crate::services::bus_authorizer::{
    api_key_owns_group, api_key_topic_allows, api_key_topic_granted_anywhere,
};

use base64::Engine;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::{Request, Response, StatusCode};

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use tentaflow_sdk_spec::{BusHeader as CborBusHeader, BusPublishInput, BusRecordIn};

/// Same cap as the addon SDK's `bus_publish_v1` (`host_functions/bus.rs`'s
/// `MAX_PUBLISH_RECORDS`) - one REST call is bounded the same way regardless
/// of which boundary (WASM ABI or HTTP) it crosses.
pub(crate) const MAX_PUBLISH_RECORDS: usize = 1000;
/// Mirrors `host_functions/bus.rs`'s `MAX_CONSUME_RECORDS`/`MAX_CONSUME_WAIT_MS`.
pub(crate) const MAX_CONSUME_RECORDS: u32 = 1000;
pub(crate) const DEFAULT_CONSUME_RECORDS: u32 = 100;
pub(crate) const MAX_CONSUME_WAIT_MS: u32 = 5_000;
pub(crate) const DEFAULT_CONSUME_WAIT_MS: u32 = 5_000;
pub(crate) const CONSUME_RECORD_BYTE_ESTIMATE: usize = 1024;
/// Floor of the byte budget of one consume (`max(max_records x estimate, this)`).
pub(crate) const MIN_CONSUME_BYTES: usize = 64 * 1024;
/// The largest body of a commit request: 256 bytes per allowed entry
/// (1024 entries, 256 KiB). A compact entry is at most 56 bytes, so a valid
/// full body fits even with generous indentation.
pub(crate) const MAX_COMMIT_BODY_BYTES: usize =
    crate::bus::replication::commit_forward::MAX_COMMIT_OFFSETS * 256;

/// Matches the primary, path-scoped form `POST|GET
/// /v1/bus/instances/{instance_id}/topics/{topic}/records`
/// (plan-app-platform §3.2) and the legacy, instance-less form `POST|GET
/// /v1/bus/topics/{topic}/records`. Returns `(instance, topic)` - `instance`
/// is `Some` only for the new form; the legacy form resolves through
/// `app_gate::sole_enabled_instance` instead (§3.2's one permitted
/// compatibility affordance). Every other `/v1/bus/...` shape is unhandled
/// (falls through to the normal 404).
///
/// Neither segment is templating-crate material: topic names are
/// `^[a-z0-9]([a-z0-9.\-]{1,126})$` (PLAN §7.1) and instance ids are
/// `^tentabus-[0-9a-f]{8}$` (`BusInstanceId::parse`) - neither ever contains
/// `/`, so a bare split/strip is an exact match for both. An empty instance
/// segment (a doubled slash, e.g. `.../instances//topics/...`) and a topic
/// segment containing `/` (extra path segments) are both rejected here,
/// before `BusInstanceId::parse` ever runs - that parse is the shape's
/// SECOND check (§3.2: validated before any DB read), not its first.
pub fn parse_bus_records_path(path: &str) -> Option<(Option<&str>, &str)> {
    if let Some(rest) = path.strip_prefix("/v1/bus/instances/") {
        let (instance, after_instance) = rest.split_once("/topics/")?;
        let topic = after_instance.strip_suffix("/records")?;
        if instance.is_empty() || instance.contains('/') || topic.is_empty() || topic.contains('/')
        {
            return None;
        }
        return Some((Some(instance), topic));
    }
    let rest = path.strip_prefix("/v1/bus/topics/")?;
    let topic = rest.strip_suffix("/records")?;
    if topic.is_empty() || topic.contains('/') {
        None
    } else {
        Some((None, topic))
    }
}

/// Matches `POST /v1/bus/instances/{instance_id}/topics/{topic}/commit` and the
/// instance-less shortcut `POST /v1/bus/topics/{topic}/commit`: the commit of a
/// read made with `commit=manual`. Same shape rules as `parse_bus_records_path`.
pub fn parse_bus_commit_path(path: &str) -> Option<(Option<&str>, &str)> {
    if let Some(rest) = path.strip_prefix("/v1/bus/instances/") {
        let (instance, after_instance) = rest.split_once("/topics/")?;
        let topic = after_instance.strip_suffix("/commit")?;
        if instance.is_empty() || instance.contains('/') || topic.is_empty() || topic.contains('/')
        {
            return None;
        }
        return Some((Some(instance), topic));
    }
    let rest = path.strip_prefix("/v1/bus/topics/")?;
    let topic = rest.strip_suffix("/commit")?;
    if topic.is_empty() || topic.contains('/') {
        None
    } else {
        Some((None, topic))
    }
}

/// Matches `GET /v1/bus/instances/{instance_id}/topics/{topic}/schemas/{schema_id}`
/// (F4 B6): the schema a reader decodes a record of a binary topic with -
/// `schema_id` is the id the record carried (the `schema_id` of the records
/// JSON). Returns `(instance, topic, schema_id)`. No legacy instance-less form:
/// the route is new.
pub fn parse_bus_record_schema_path(path: &str) -> Option<(&str, &str, u32)> {
    let rest = path.strip_prefix("/v1/bus/instances/")?;
    let (instance, after_instance) = rest.split_once("/topics/")?;
    let (topic, id) = after_instance.split_once("/schemas/")?;
    if instance.is_empty()
        || instance.contains('/')
        || topic.is_empty()
        || topic.contains('/')
        || id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((instance, topic, id.parse().ok()?))
}

#[derive(Debug, Default)]
struct BusRecordsQuery {
    org_id: Option<String>,
    group: Option<String>,
    max_records: Option<u32>,
    wait_ms: Option<u32>,
    create_if_missing: Option<bool>,
    commit: Option<ReadCommit>,
}

/// Same strict-parse shape as `api::legal::parse_query`/`api::frames::parse_query`
/// (duplicate/unknown keys are errors, values are URL-decoded).
fn parse_query(raw: &str) -> std::result::Result<BusRecordsQuery, &'static str> {
    let mut q = BusRecordsQuery::default();
    if raw.is_empty() {
        return Ok(q);
    }
    for piece in raw.split('&') {
        if piece.is_empty() {
            continue;
        }
        let mut it = piece.splitn(2, '=');
        let k = it.next().unwrap_or("");
        let v = it.next().unwrap_or("");
        let decoded = urlencoding::decode(v)
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| v.to_string());
        match k {
            "org_id" => {
                if q.org_id.is_some() {
                    return Err("duplicate_org_id");
                }
                q.org_id = Some(decoded);
            }
            "group" => {
                if q.group.is_some() {
                    return Err("duplicate_group");
                }
                q.group = Some(decoded);
            }
            "max_records" => {
                if q.max_records.is_some() {
                    return Err("duplicate_max_records");
                }
                q.max_records = Some(decoded.parse().map_err(|_| "invalid_max_records")?);
            }
            "wait_ms" => {
                if q.wait_ms.is_some() {
                    return Err("duplicate_wait_ms");
                }
                q.wait_ms = Some(decoded.parse().map_err(|_| "invalid_wait_ms")?);
            }
            "create_if_missing" => {
                if q.create_if_missing.is_some() {
                    return Err("duplicate_create_if_missing");
                }
                q.create_if_missing = Some(decoded == "true" || decoded == "1");
            }
            "commit" => {
                if q.commit.is_some() {
                    return Err("duplicate_commit");
                }
                q.commit = Some(match decoded.as_str() {
                    "auto" => ReadCommit::Auto,
                    "manual" => ReadCommit::Manual,
                    _ => return Err("invalid_commit"),
                });
            }
            _ => return Err("unknown_query_key"),
        }
    }
    Ok(q)
}

pub(crate) fn json_response(status: StatusCode, body: Vec<u8>) -> Response<OpenAIBody> {
    let stream = futures::stream::once(async move { Ok(Frame::data(Bytes::from(body))) });
    let boxed_stream: Pin<
        Box<dyn futures::Stream<Item = std::result::Result<Frame<Bytes>, std::io::Error>> + Send>,
    > = Box::pin(stream);
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(StreamBody::new(boxed_stream))
        .unwrap()
}

pub(crate) fn error_response(
    status: StatusCode,
    error_type: &str,
    message: impl Into<String>,
) -> Response<OpenAIBody> {
    let body = serde_json::json!({
        "error": {
            "type": error_type,
            "message": message.into(),
            "code": error_type,
        }
    });
    json_response(status, serde_json::to_vec(&body).unwrap_or_default())
}

/// Same intent as `host_functions/bus.rs`'s `map_bus_error`, HTTP-flavored.
/// Shared with the schema registry REST (`api/bus_schema_rest.rs`), which
/// maps the same registry errors the WS surface does.
pub(crate) fn map_bus_error(e: &BusServiceError) -> Response<OpenAIBody> {
    match e {
        // Part of the batch is in the log, or may be, or went to the topic's
        // dead-letter topic. The answer is a 500 without `Retry-After`
        // whatever step failed: the client libraries of `clients/bus` already
        // deployed repeat a 429 or 503 by its status alone, and repeating the
        // whole batch stores the `acked` partitions again and writes a second
        // copy of each dead letter. The body says what failed (`cause` and the
        // status it has on its own, `cause_status`), which partitions hold
        // their records (`acked`) or may (`uncertain`), and for each record of
        // the request its partition (`record_partitions`, `null` when it was
        // not routed to one or was dropped as a duplicate) and what became of
        // it (`record_states`), so a client resends exactly the records no
        // node stored and that are no duplicates.
        BusServiceError::PartialPublish {
            acked,
            uncertain,
            records,
            source,
        } => {
            let cause = rest_error(source);
            let body = serde_json::json!({
                "error": {
                    "type": PARTIALLY_PUBLISHED,
                    "message": format!(
                        "publish partially applied before failing ({}); resend only the records \
                         whose state is not_stored",
                        cause.code
                    ),
                    "code": PARTIALLY_PUBLISHED,
                    "cause": cause.code,
                    "cause_status": cause.status.as_u16(),
                    "acked": acked
                        .iter()
                        .map(|a| serde_json::json!({
                            "partition": a.partition,
                            "base_offset": a.base_offset,
                            "accepted": a.accepted,
                        }))
                        .collect::<Vec<_>>(),
                    "uncertain": uncertain,
                    "record_partitions": records
                        .iter()
                        .map(|fate| match fate {
                            bus::RecordPlace::Partition(p) => Some(*p),
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                    "record_states": bus::record_states(acked, uncertain, records)
                        .into_iter()
                        .map(bus::RecordState::as_str)
                        .collect::<Vec<_>>(),
                }
            });
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::to_vec(&body).unwrap_or_default(),
            )
        }
        other => rest_error(other).into_response(),
    }
}

/// `error.code` of a publish that failed after part of its batch landed or
/// may have.
const PARTIALLY_PUBLISHED: &str = "bus_partially_published";

/// What a refusal of the bus answers over REST.
struct RestError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// Seconds of `Retry-After`: set only for a refusal that passes by itself.
    retry_after_secs: Option<u64>,
}

impl RestError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after_secs: None,
        }
    }

    fn into_response(self) -> Response<OpenAIBody> {
        let mut resp = error_response(self.status, self.code, self.message);
        if let Some(secs) = self.retry_after_secs {
            resp.headers_mut()
                .insert("Retry-After", secs.to_string().parse().unwrap());
        }
        resp
    }
}

fn rest_error(e: &BusServiceError) -> RestError {
    match e {
        BusServiceError::TopicNotFound { .. } => {
            RestError::new(StatusCode::NOT_FOUND, "not_found_error", e.to_string())
        }
        // PLAN §7.2: the org's `bus.autocreate` ceiling refused the
        // auto-creation this request opted into - a policy denial about the
        // org, the same class as an ACL one, not a malformed request.
        // Package K: data hiding with no topic-wide rule refuses a key.
        BusServiceError::PermissionDenied { .. }
        | BusServiceError::OrganizationDeleted { .. }
        | BusServiceError::AutocreateDisabled { .. }
        | BusServiceError::KeyNeedsTopicWideRule { .. } => {
            RestError::new(StatusCode::FORBIDDEN, "permission_error", e.to_string())
        }
        BusServiceError::QuotaExceeded { retry_after_ms }
        | BusServiceError::Throttled { retry_after_ms } => RestError {
            retry_after_secs: Some(u64::from(retry_after_ms / 1000).max(1)),
            ..RestError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_error",
                e.to_string(),
            )
        },
        BusServiceError::QuotaRequestTooLarge { .. }
        | BusServiceError::MaxTopicsExceeded { .. }
        | BusServiceError::MaxPartitionsExceeded { .. }
        | BusServiceError::MaxBytesTotalExceeded { .. } => RestError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "quota_exceeded",
            e.to_string(),
        ),
        BusServiceError::PayloadTooLarge { .. } => RestError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            e.to_string(),
        ),
        BusServiceError::TopicAlreadyExists { .. } | BusServiceError::OffsetRegression { .. } => {
            RestError::new(StatusCode::CONFLICT, "conflict_error", e.to_string())
        }
        // The group exists and is held by an operator: the read is refused
        // until it is resumed, which is neither a server fault nor a retry.
        BusServiceError::GroupPaused { .. } => {
            RestError::new(StatusCode::CONFLICT, "bus_group_paused", e.to_string())
        }
        // Nothing was written; a retry is refused the same way until the
        // node runs with a mesh (or the topic keeps one copy).
        BusServiceError::ReplicationNeedsMesh { .. } => RestError::new(
            StatusCode::CONFLICT,
            "bus_replication_needs_mesh",
            e.to_string(),
        ),
        BusServiceError::DlqGuaranteeFixed { .. } => RestError::new(
            StatusCode::CONFLICT,
            "bus_dlq_guarantee_fixed",
            e.to_string(),
        ),
        // Nothing was written or read. No `Retry-After`: only an operator
        // changes the environment of a node, and a topic keeps its own.
        BusServiceError::EnvironmentMismatch { .. } => RestError::new(
            StatusCode::CONFLICT,
            "bus_environment_mismatch",
            client_message(e),
        ),
        BusServiceError::InvalidTopicName { .. }
        | BusServiceError::InvalidTopicConfig { .. }
        | BusServiceError::InvalidArgument(_)
        | BusServiceError::SchemaInUse { .. }
        | BusServiceError::SchemaDropsRequiredField { .. }
        | BusServiceError::DedupKeyRequired { .. }
        | BusServiceError::NotSubscribed { .. } => RestError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            e.to_string(),
        ),
        // SUM/tentabus/POLITYKI-POL.md: a field policy rejected the
        // request/payload - same "bad request from this caller" shape as
        // the invalid-argument group above, not a server-side error.
        BusServiceError::FieldNotAllowed { .. }
        | BusServiceError::RequiredFieldMissing { .. }
        | BusServiceError::FieldPolicyPayloadMalformed { .. } => RestError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            e.to_string(),
        ),
        // SUM/tentabus/PLAN-F3.md: a bound schema subject/version vanished
        // out from under a topic - loud, not silently ignored.
        BusServiceError::SchemaNotFound { .. } | BusServiceError::SchemaVersionNotFound { .. } => {
            RestError::new(StatusCode::NOT_FOUND, "not_found_error", e.to_string())
        }
        // Same "bad request from this caller" shape as the field-policy
        // group above: a schema-registry write/publish was rejected by
        // caller-controlled input (a violating payload, an incompatible
        // schema change, an unsupported type/operation, or the ~1e-9
        // `schema_ref_id` collision PLAN-F3 §2.1 documents as a loud,
        // caller-visible failure).
        BusServiceError::SchemaViolation { .. }
        | BusServiceError::SchemaIncompatible { .. }
        | BusServiceError::SchemaCompareTooComplex { .. }
        | BusServiceError::SchemaRefIdCollision { .. } => RestError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            e.to_string(),
        ),
        // TB-04: the partition has no leader that can take the request right
        // now (election in progress, ISR too small, no assignment yet).
        // Nothing was written or consumed, so the client may retry shortly.
        BusServiceError::NotLeader { .. } => retryable_unavailable("bus_not_leader", e),
        BusServiceError::NotEnoughReplicas { .. } => {
            retryable_unavailable("bus_not_enough_replicas", e)
        }
        BusServiceError::PartitionUnavailable { .. } => {
            retryable_unavailable("bus_partition_unavailable", e)
        }
        // The write left this node for the partition leader and no answer
        // came back, or the replicas did not acknowledge in time: it may or
        // may not be in the log. No `Retry-After`: a plain retry can store
        // the records twice.
        BusServiceError::ForwardOutcomeUnknown { .. } => {
            outcome_unknown("bus_forward_outcome_unknown", e)
        }
        BusServiceError::AckTimeout { .. } => outcome_unknown("bus_ack_timeout", e),
        // The leader of the partition failed on its own side. Not a state
        // that passes, so no `Retry-After`; what failed stays in its log.
        BusServiceError::RemoteFailure => RestError::new(
            StatusCode::BAD_GATEWAY,
            "bus_leader_failure",
            client_message(e),
        ),
        _ => RestError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            e.to_string(),
        ),
    }
}

/// What a client is told of the errors that arise from how the cluster is
/// laid out: fixed text, with none of the node ids, epochs or reasons the
/// error carries. Those stay in the logs and the audit trail; a client has no
/// use for the topology and must not learn it. Any other error is its own
/// message.
fn client_message(e: &BusServiceError) -> String {
    match e {
        BusServiceError::NotLeader { .. } => {
            "no partition leader can take the request right now; retry shortly".to_string()
        }
        BusServiceError::NotEnoughReplicas { .. } => {
            "too few in-sync replicas to accept the write right now; retry shortly".to_string()
        }
        BusServiceError::PartitionUnavailable { .. } => {
            "the partition is unavailable right now; retry shortly".to_string()
        }
        BusServiceError::ForwardOutcomeUnknown { .. } => {
            "the request was handed to another node of the cluster and no answer came back. It \
             may or may not have taken effect"
                .to_string()
        }
        BusServiceError::AckTimeout { .. } => {
            "the replicas did not acknowledge the write in time. It may or may not have landed"
                .to_string()
        }
        BusServiceError::RemoteFailure => {
            "the node that owns the partition failed while serving the request".to_string()
        }
        BusServiceError::EnvironmentMismatch { .. } => {
            "the topic belongs to another environment than this node, so its messages cannot be \
             read or written here"
                .to_string()
        }
        other => other.to_string(),
    }
}

/// 503 with `Retry-After: 1` and the stable `code` of a refusal that wrote
/// nothing and is worth repeating in a moment.
fn retryable_unavailable(code: &'static str, e: &BusServiceError) -> RestError {
    RestError {
        retry_after_secs: Some(1),
        ..RestError::new(StatusCode::SERVICE_UNAVAILABLE, code, client_message(e))
    }
}

/// 504 for a request that may have taken effect. No `Retry-After`.
fn outcome_unknown(code: &'static str, e: &BusServiceError) -> RestError {
    RestError::new(
        StatusCode::GATEWAY_TIMEOUT,
        code,
        format!(
            "{}. A repeated write may be stored twice, even with an idempotency key",
            client_message(e)
        ),
    )
}

// ---- Caller resolution and key audit (package K) ---------------------------

/// Who the `/v1` gate authenticated behind a records REST call.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RestCaller {
    /// A user-bound key: the call acts as that user, who must belong to
    /// `?org_id=`, and meets the permission matrix + topic ACL like every
    /// dashboard call of that user.
    User { user_id: String },
    /// A general key: the call acts as the key itself and holds only the
    /// topic rights granted to it (`bus_authorizer::api_key_topic_allows`).
    ApiKey { uid: String },
}

/// The resolved caller plus the organisation the call is scoped to.
#[derive(Debug)]
struct RestActor {
    caller: RestCaller,
    org_id: String,
}

impl RestActor {
    fn call_context(
        &self,
        instance_id: BusInstanceId,
        correlation_id: Option<String>,
    ) -> BusCallContext {
        let (actor, actor_kind) = match &self.caller {
            RestCaller::User { user_id } => (user_id.clone(), ActorKind::User),
            RestCaller::ApiKey { uid } => (uid.clone(), ActorKind::ApiKey),
        };
        BusCallContext {
            instance_id,
            org_id: self.org_id.clone(),
            actor: Some(actor),
            actor_kind,
            correlation_id,
            origin: "v1.bus.rest".to_string(),
        }
    }
}

/// Resolves the caller and `?org_id=` into a `RestActor`, or an error
/// response - see this file's header doc for why `org_id` must be explicit.
/// A general key's uid and organisation are noted in `facts` as soon as they
/// are known, so even an early refusal is audited under the key.
fn resolve_actor(
    db: &crate::db::DbPool,
    principal: Option<&Principal>,
    query: &BusRecordsQuery,
    facts: &mut KeyAuditFacts,
) -> std::result::Result<RestActor, Response<OpenAIBody>> {
    let caller = match principal {
        Some(Principal::User { user_id, .. }) => RestCaller::User {
            user_id: user_id.clone(),
        },
        Some(Principal::ApiKey { uid }) => {
            facts.key_uid = Some(uid.clone());
            RestCaller::ApiKey { uid: uid.clone() }
        }
        Some(Principal::Group { .. }) => {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "TentaBus REST access requires a user-bound API key or a general API key with \
                 topic rights (a 'group' key has no organization or grant to act with)"
                    .to_string(),
            ))
        }
        None => {
            return Err(error_response(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "Brak Principal dla żądania /v1/bus".to_string(),
            ))
        }
    };
    let org_id = match &query.org_id {
        Some(o) if !o.is_empty() => o.clone(),
        _ => {
            facts.reason = Some("missing_org_id".to_string());
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "missing required query parameter 'org_id'".to_string(),
            ));
        }
    };
    match caller {
        RestCaller::User { user_id } => {
            match crate::services::org::repo::get_user_role_in_org(db, &user_id, &org_id) {
                Ok(Some(_)) => Ok(RestActor {
                    caller: RestCaller::User { user_id },
                    org_id,
                }),
                Ok(None) => Err(error_response(
                    StatusCode::FORBIDDEN,
                    "permission_error",
                    format!("user has no membership in org '{org_id}'"),
                )),
                Err(e) => Err(error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    format!("org membership lookup failed: {e}"),
                )),
            }
        }
        // A key belongs to no organisation: its grants do. Every topic right
        // is stored under `(instance, org, topic)`, so naming an organisation
        // the key holds nothing in finds no row and is refused by the topic
        // check - the same binding the schema registry REST gets from its
        // `(instance, org)` scope id.
        RestCaller::ApiKey { uid } => {
            if let Err(e) = crate::bus::topics::validate_org_id(&org_id) {
                facts.reason = Some("invalid_org_id".to_string());
                return Err(map_bus_error(&e));
            }
            facts.org_id = Some(org_id.clone());
            Ok(RestActor {
                caller: RestCaller::ApiKey { uid },
                org_id,
            })
        }
    }
}

/// A general key's right to `action` on `topic`, asked before the instance's
/// engine is looked up (same order as the schema registry REST), so a key
/// without a grant learns nothing about which instances or topics exist: the
/// answer is the same 403 whatever the path names. The engine's own
/// authorizer asks the same question again on the call itself. A no-op for a
/// user caller, whose request keeps its original order.
///
/// On the instance-less legacy path the instance is resolved only once the
/// key holds the right on this topic of this organisation in SOME instance -
/// before that, resolving it would tell the key how many instances exist and
/// (in the 409) their ids.
fn precheck_api_key(
    db: &crate::db::DbPool,
    actor: &RestActor,
    instance: Option<&str>,
    topic: &str,
    action: BusAction,
    facts: &mut KeyAuditFacts,
) -> std::result::Result<(), Response<OpenAIBody>> {
    let RestCaller::ApiKey { uid } = &actor.caller else {
        return Ok(());
    };
    let verb = match action {
        BusAction::Produce => "write",
        _ => "read",
    };
    let refuse = |facts: &mut KeyAuditFacts| {
        facts.reason = Some(format!("api_key_topic_denied:{verb}"));
        error_response(
            StatusCode::FORBIDDEN,
            "permission_error",
            format!(
                "this API key may not {verb} messages of this topic for organisation '{}'",
                actor.org_id
            ),
        )
    };
    let instance_id = match instance {
        Some(raw) => BusInstanceId::parse(raw).map_err(|e| {
            facts.reason = Some("invalid_instance_id".to_string());
            error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                e.to_string(),
            )
        })?,
        None => {
            if !api_key_topic_granted_anywhere(db, &actor.org_id, topic, uid, action) {
                return Err(refuse(facts));
            }
            resolve_instance(db, None).inspect_err(|_| {
                facts.reason = Some("instance_unavailable".to_string());
            })?
        }
    };
    if api_key_topic_allows(db, instance_id.as_str(), &actor.org_id, topic, uid, action) {
        Ok(())
    } else {
        Err(refuse(facts))
    }
}

/// What a general key's REST request is audited with, filled in as the
/// request is understood. `key_uid` being `Some` is what marks a key
/// request: a user-bound key's call is audited by the bus itself, as that
/// user, exactly as before package K.
#[derive(Default)]
struct KeyAuditFacts {
    key_uid: Option<String>,
    org_id: Option<String>,
    reason: Option<String>,
    records: Option<usize>,
}

/// Hands a general key's finished request to the windowed key audit
/// (`bus::key_audit`: the first request of each outcome at once, the rest
/// counted and flushed). Nothing for a user caller.
#[allow(clippy::too_many_arguments)]
fn audit_key_request(
    db: &crate::db::DbPool,
    action: &'static str,
    instance: Option<&str>,
    topic: &str,
    status: StatusCode,
    facts: KeyAuditFacts,
    peer_ip: Option<String>,
    user_agent: Option<String>,
) {
    let Some(key_uid) = facts.key_uid else {
        return;
    };
    // Path segments are caller-controlled; only well-formed ones are
    // written as they are.
    let topic = if crate::bus::topics::validate_user_topic_name(topic).is_ok() {
        topic.to_string()
    } else {
        "<invalid>".to_string()
    };
    let instance = match instance {
        Some(raw) if BusInstanceId::parse(raw).is_ok() => raw.to_string(),
        Some(_) => "<invalid>".to_string(),
        None => String::new(),
    };
    key_audit::record(
        db,
        key_audit::KeyRequest {
            key_uid,
            org_id: facts.org_id,
            instance,
            topic,
            action,
            http_status: status.as_u16(),
            reason: if status.is_success() {
                None
            } else {
                Some(
                    facts
                        .reason
                        .unwrap_or_else(|| format!("http_{}", status.as_u16())),
                )
            },
            records: facts.records.unwrap_or(0) as u64,
            peer_ip,
            user_agent,
        },
    );
}

/// Peer address and user agent of a request, for its audit row.
fn request_origin<B>(req: &Request<B>) -> (Option<String>, Option<String>) {
    let peer_ip = req.extensions().get::<V1PeerIp>().map(|p| p.0.clone());
    let user_agent = req
        .headers()
        .get(hyper::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(256).collect::<String>());
    (peer_ip, user_agent)
}

// ---- Instance resolution (plan-app-platform §3.2) --------------------------

/// The flat `{"error": "...", ["instances": [...]], ["message": "..."]}`
/// shape §3.2 specifies for instance-resolution failures - distinct from
/// `error_response`'s nested `{"error": {"type", "message", "code"}}` shape
/// (kept for `BusServiceError`s, unchanged): a caller distinguishing "no
/// instance" from "ambiguous, pick one of these" needs a short machine
/// code and, for the ambiguous case, the actual candidate list - not prose
/// wrapped in an object one level deeper.
fn instance_error_response(
    status: StatusCode,
    error: &str,
    instances: Option<&[String]>,
    message: Option<String>,
) -> Response<OpenAIBody> {
    let mut body = serde_json::json!({ "error": error });
    if let Some(instances) = instances {
        body["instances"] = serde_json::json!(instances);
    }
    if let Some(message) = message {
        body["message"] = serde_json::json!(message);
    }
    json_response(status, serde_json::to_vec(&body).unwrap_or_default())
}

/// Every currently ENABLED instance of the `tentabus` package, for the 409
/// `bus_instance_ambiguous` body's `instances` list. Best-effort: a lookup
/// failure here (vanishingly unlikely right after `sole_enabled_instance`
/// itself just succeeded at listing the same table) degrades to an empty
/// list rather than turning an already-decided 409 into a 500.
fn enabled_instance_ids(db: &crate::db::DbPool) -> Vec<String> {
    crate::db::repository::list_package_instances(db, BusInstanceId::PACKAGE_ID)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, enabled, _)| *enabled)
        .map(|(addon_id, _, _)| addon_id)
        .collect()
}

/// Resolves the REST caller's target `BusInstanceId` - from the new
/// path-scoped form (§3.2) when the caller named one, or (the one permitted
/// compatibility affordance, symmetric with the SDK's own default, §3.4)
/// through `app_gate::sole_enabled_instance` for the legacy form.
/// `BusInstanceId::parse` - shape only - runs BEFORE any DB read either way;
/// existence, package membership and enabled state are `app_gate`'s job
/// right after. A named instance that is disabled and one that was simply
/// never installed answer identically (`bus_instance_not_found`): a caller
/// gets no signal to distinguish "typo" from "turned off", the same
/// uniform-unavailable shape `dispatch::app_gate` uses elsewhere.
fn resolve_instance(
    db: &crate::db::DbPool,
    instance: Option<&str>,
) -> std::result::Result<BusInstanceId, Response<OpenAIBody>> {
    match instance {
        Some(raw) => {
            let id = BusInstanceId::parse(raw).map_err(|e| {
                error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    e.to_string(),
                )
            })?;
            if !app_gate::instance_enabled(db, BusInstanceId::PACKAGE_ID, id.as_str()) {
                return Err(instance_error_response(
                    StatusCode::NOT_FOUND,
                    "bus_instance_not_found",
                    None,
                    None,
                ));
            }
            Ok(id)
        }
        None => match app_gate::sole_enabled_instance(db, BusInstanceId::PACKAGE_ID) {
            Ok(addon_id) => BusInstanceId::parse(&addon_id).map_err(|e| {
                error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    e.to_string(),
                )
            }),
            Err(SoleInstanceError::None) | Err(SoleInstanceError::Disabled) => {
                Err(instance_error_response(
                    StatusCode::NOT_FOUND,
                    "bus_instance_not_found",
                    None,
                    None,
                ))
            }
            Err(SoleInstanceError::Ambiguous(_)) => {
                let instances = enabled_instance_ids(db);
                Err(instance_error_response(
                    StatusCode::CONFLICT,
                    "bus_instance_ambiguous",
                    Some(&instances),
                    Some(
                        "more than one TentaBus instance is enabled - address one explicitly: \
                         POST|GET /v1/bus/instances/{instance_id}/topics/{topic}/records"
                            .to_string(),
                    ),
                ))
            }
            Err(SoleInstanceError::Lookup) => Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "bus instance lookup failed".to_string(),
            )),
        },
    }
}

/// `resolve_instance` plus the running-engine lookup - replaces both
/// `bus::global()` call sites (`handle_publish`/`handle_consume`).
/// `bus::instance(&id)` returning `None` means the instance is enabled in
/// the DB but this node has no engine for it yet (a narrow boot/enable
/// race) - `SERVICE_UNAVAILABLE` naming that instance, never a silent
/// fallback to whichever OTHER instance happens to be running on this node:
/// that fallback is the exact cross-instance leak this endpoint must not
/// have.
pub(crate) fn resolve_engine(
    db: &crate::db::DbPool,
    instance: Option<&str>,
) -> std::result::Result<(BusInstanceId, Arc<bus::BusService>), Response<OpenAIBody>> {
    let id = resolve_instance(db, instance)?;
    match bus::instance(&id) {
        Some(svc) => Ok((id, svc)),
        None => Err(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            format!("bus instance '{}' is not running on this node", id.as_str()),
        )),
    }
}

// ---- POST /v1/bus/instances/{instance_id}/topics/{topic}/records -----------

/// One NDJSON line - mirrors `BusRecordIn`'s shape (key/headers/payload), but
/// JSON-safe: byte fields are base64. `key`/`headers` are optional (default
/// keyless, no headers); `payload_b64` is the only required field.
#[derive(serde::Deserialize)]
struct NdjsonRecord {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
    payload_b64: String,
}

/// HTTP request/response header carrying a correlation id (TB-02). Distinct
/// from the record-level `correlation-id` header.
const CORRELATION_ID_HTTP_HEADER: &str = "x-correlation-id";

/// The validated `X-Correlation-Id` request header: `Ok(None)` when absent,
/// `Err` when present but not a valid id.
fn request_correlation_id(headers: &hyper::HeaderMap) -> std::result::Result<Option<String>, ()> {
    let Some(raw) = headers.get(CORRELATION_ID_HTTP_HEADER) else {
        return Ok(None);
    };
    match raw.to_str() {
        Ok(id) if bus::correlation::validate(id) => Ok(Some(id.to_string())),
        _ => Err(()),
    }
}

fn decode_b64(s: &str) -> std::result::Result<Vec<u8>, &'static str> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|_| "invalid_base64")
}

fn parse_ndjson_records(body: &[u8]) -> std::result::Result<Vec<PublishRecord>, String> {
    let text = std::str::from_utf8(body).map_err(|_| "body is not valid UTF-8".to_string())?;
    let now = chrono::Utc::now().timestamp_millis();
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let rec: NdjsonRecord = serde_json::from_str(line)
            .map_err(|e| format!("line {}: invalid JSON record: {e}", i + 1))?;
        let key = match rec.key {
            Some(k) => Some(Bytes::from(
                decode_b64(&k).map_err(|e| format!("line {}: key: {e}", i + 1))?,
            )),
            None => None,
        };
        let payload = decode_b64(&rec.payload_b64)
            .map_err(|e| format!("line {}: payload_b64: {e}", i + 1))?;
        let headers = rec
            .headers
            .into_iter()
            .map(|(k, v)| -> std::result::Result<(String, Bytes), String> {
                Ok((
                    k,
                    Bytes::from(
                        decode_b64(&v).map_err(|e| format!("line {}: header value: {e}", i + 1))?,
                    ),
                ))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        out.push(PublishRecord {
            key,
            headers,
            payload: Bytes::from(payload),
            timestamp_ms: now,
            schema_id: 0,
            seq: None,
        });
    }
    Ok(out)
}

fn cbor_records_to_publish(records: Vec<BusRecordIn>) -> Vec<PublishRecord> {
    let now = chrono::Utc::now().timestamp_millis();
    records
        .into_iter()
        .map(|r| PublishRecord {
            key: r.key.map(Bytes::from),
            headers: r
                .headers
                .into_iter()
                .map(|h: CborBusHeader| (h.name, Bytes::from(h.value)))
                .collect(),
            payload: Bytes::from(r.payload),
            timestamp_ms: now,
            schema_id: 0,
            seq: None,
        })
        .collect()
}

pub async fn handle_publish(
    req: Request<Incoming>,
    router: Arc<Router>,
    instance: Option<String>,
    topic: String,
) -> std::result::Result<Response<OpenAIBody>, hyper::Error> {
    let Some(db) = router.db.clone() else {
        return Ok(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            "database unavailable".to_string(),
        ));
    };
    Ok(publish(req, &db, instance.as_deref(), &topic).await)
}

/// Serves one publish request and, for a general key, writes its audit row.
/// Generic over the body so tests drive the exact production path with
/// in-memory bodies.
pub(crate) async fn publish<B>(
    req: Request<B>,
    db: &crate::db::DbPool,
    instance: Option<&str>,
    topic: &str,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: std::fmt::Display,
{
    let (peer_ip, user_agent) = request_origin(&req);
    let mut facts = KeyAuditFacts::default();
    let echoed = request_correlation_id(req.headers()).ok().flatten();
    let mut response = serve_publish(req, db, instance, topic, &mut facts).await;
    if let Some(id) = echoed.and_then(|id| hyper::header::HeaderValue::from_str(&id).ok()) {
        response
            .headers_mut()
            .insert(CORRELATION_ID_HTTP_HEADER, id);
    }
    audit_key_request(
        db,
        "bus.rest.publish",
        instance,
        topic,
        response.status(),
        facts,
        peer_ip,
        user_agent,
    );
    response
}

async fn serve_publish<B>(
    req: Request<B>,
    db: &crate::db::DbPool,
    instance: Option<&str>,
    topic: &str,
    facts: &mut KeyAuditFacts,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: std::fmt::Display,
{
    let principal = req.extensions().get::<Principal>().cloned();
    let is_cbor = req
        .headers()
        .get(hyper::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.starts_with("application/cbor"))
        .unwrap_or(false);
    let query = match parse_query(req.uri().query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => {
            facts.reason = Some(e.to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                e.to_string(),
            );
        }
    };
    let actor = match resolve_actor(db, principal.as_ref(), &query, facts) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) = precheck_api_key(db, &actor, instance, topic, BusAction::Produce, facts) {
        return resp;
    }
    let header_correlation_id = match request_correlation_id(req.headers()) {
        Ok(id) => id,
        Err(()) => {
            facts.reason = Some("invalid_correlation_id".to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "invalid X-Correlation-Id header: expected 1-128 ASCII characters \
                 [A-Za-z0-9._:-] starting with a letter or digit",
            );
        }
    };
    // Resolved (and the running engine looked up) before touching the
    // request body - §3.2: a request addressed to instance B must never
    // fall back to A, and a malformed/unavailable instance should fail as
    // cheaply as possible.
    let (instance_id, svc) = match resolve_engine(db, instance) {
        Ok(v) => v,
        Err(resp) => {
            facts.reason = Some("instance_unavailable".to_string());
            return resp;
        }
    };

    let body_bytes = match req.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(e) => {
            facts.reason = Some("body_unreadable".to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("failed to read request body: {e}"),
            );
        }
    };

    let (mut records, create_if_missing) = if is_cbor {
        let input: BusPublishInput = match minicbor::decode(&body_bytes) {
            Ok(v) => v,
            Err(e) => {
                facts.reason = Some("invalid_cbor".to_string());
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    format!("invalid CBOR body: {e}"),
                );
            }
        };
        (
            cbor_records_to_publish(input.records),
            input.create_if_missing.unwrap_or(false),
        )
    } else {
        let records = match parse_ndjson_records(&body_bytes) {
            Ok(r) => r,
            Err(msg) => {
                facts.reason = Some("invalid_ndjson".to_string());
                return error_response(StatusCode::BAD_REQUEST, "invalid_request_error", msg);
            }
        };
        (records, query.create_if_missing.unwrap_or(false))
    };

    if records.is_empty() {
        facts.reason = Some("empty_batch".to_string());
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "publish batch has no records".to_string(),
        );
    }
    if records.len() > MAX_PUBLISH_RECORDS {
        facts.reason = Some("batch_too_large".to_string());
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            format!(
                "batch of {} records exceeds the {MAX_PUBLISH_RECORDS} limit",
                records.len()
            ),
        );
    }
    facts.records = Some(records.len());
    let record_correlation_ids =
        bus::correlation::settle_records(&mut records, header_correlation_id.as_deref());

    let ctx = actor.call_context(instance_id, header_correlation_id.clone());
    let batch = PublishBatch {
        partition: None,
        producer: None,
        records,
    };
    // Same create-if-missing retry shape as `host_functions/bus.rs`'s
    // `bus_publish_v1`: try the publish first, and only pay for a
    // `create_topic` round-trip on the (rare) miss. Auto-creation is an
    // administrative act (`BusAction::Admin`), which a general key never
    // holds (`bus_authorizer`'s `API KEY SUBJECTS` doc).
    //
    // Both `publish` and `create_topic` block the calling thread
    // (`Partition::append_batch` ends in `blocking_recv` on the writer
    // thread's channel), and `bus::mod`'s own doc requires every async
    // caller to hand that off - `block_in_place` here, the same way
    // `consume` below already does it for `ConsumerHandle::fetch`.
    // Called straight from this async fn it panicked ("Cannot block the
    // current thread from within a runtime") and the client saw an empty
    // reply on a killed connection, not an error: every REST publish failed
    // that way.
    let result = tokio::task::block_in_place(|| match svc.publish(&ctx, topic, batch.clone()) {
        Ok(r) => Ok(r),
        Err(BusServiceError::TopicNotFound { .. }) if create_if_missing => svc
            .autocreate_topic(&ctx, topic)
            .and_then(|_| svc.publish(&ctx, topic, batch)),
        Err(e) => Err(e),
    });

    match result {
        Ok(r) => {
            // `schema_rejected` (PLAN-F3 §4.5): records quarantined to the
            // DLQ under `validation = dlq`; `schema_dropped`: records that
            // failed validation and whose quarantine copy could not be
            // written - lost. Both additive, always present.
            let mut body = publish_response_json(&r);
            body["correlation_id"] = serde_json::json!(header_correlation_id);
            body["correlation_ids"] = serde_json::json!(record_correlation_ids);
            json_response(
                StatusCode::OK,
                serde_json::to_vec(&body).unwrap_or_default(),
            )
        }
        Err(e) => {
            facts.reason = Some(bus_error_reason(&e));
            map_bus_error(&e)
        }
    }
}

/// The reason an audit row gives for a refused bus call: the error's variant,
/// never its text - a field-policy or schema error can quote payload fields.
fn bus_error_reason(e: &BusServiceError) -> String {
    let debug = format!("{e:?}");
    let variant = debug
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    format!("bus:{variant}")
}

/// The body of a successful publish.
fn publish_response_json(r: &PublishResult) -> serde_json::Value {
    serde_json::json!({
        "published": r.accepted,
        "schema_rejected": r.schema_rejected,
        "schema_dropped": r.schema_dropped,
    })
}

// ---- GET /v1/bus/instances/{instance_id}/topics/{topic}/records ------------

fn record_to_json(r: FetchedRecordMeta) -> serde_json::Value {
    serde_json::json!({
        "topic": r.topic,
        "partition": r.partition,
        "offset": r.offset,
        "timestamp_ms": r.timestamp_ms,
        "key": r.key.map(|b| base64::engine::general_purpose::STANDARD.encode(b)),
        "headers": r
            .headers
            .into_iter()
            .map(|(k, v)| (
                String::from_utf8_lossy(&k).into_owned(),
                base64::engine::general_purpose::STANDARD.encode(v),
            ))
            .collect::<HashMap<String, String>>(),
        "payload": base64::engine::general_purpose::STANDARD.encode(r.payload),
        // The id of the schema the payload is written under (`0` = none). For
        // a binary topic read through a rule that hides fields it is the id of
        // the reader's sub-schema (`.../schemas/{schema_id}`); `0` with an
        // empty payload = the record was withheld.
        "schema_id": r.schema_id,
    })
}

pub async fn handle_record_schema(
    req: Request<Incoming>,
    router: Arc<Router>,
    instance: String,
    topic: String,
    schema_id: u32,
) -> std::result::Result<Response<OpenAIBody>, hyper::Error> {
    let Some(db) = router.db.clone() else {
        return Ok(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            "database unavailable".to_string(),
        ));
    };
    Ok(record_schema(req, &db, &instance, &topic, schema_id).await)
}

/// Serves one record-schema request and, for a general key, writes its audit row.
pub(crate) async fn record_schema<B>(
    req: Request<B>,
    db: &crate::db::DbPool,
    instance: &str,
    topic: &str,
    schema_id: u32,
) -> Response<OpenAIBody> {
    let (peer_ip, user_agent) = request_origin(&req);
    let mut facts = KeyAuditFacts::default();
    let response = serve_record_schema(&req, db, instance, topic, schema_id, &mut facts);
    audit_key_request(
        db,
        "bus.rest.consume",
        Some(instance),
        topic,
        response.status(),
        facts,
        peer_ip,
        user_agent,
    );
    response
}

/// The caller's schema for `schema_id` of `topic`: the sub-schema of what the
/// caller's rule shows when it hides fields, else the registered version. The
/// right is the right to consume the topic (`BusAction::Consume`), for a key
/// checked before the instance is looked up.
fn serve_record_schema<B>(
    req: &Request<B>,
    db: &crate::db::DbPool,
    instance: &str,
    topic: &str,
    schema_id: u32,
    facts: &mut KeyAuditFacts,
) -> Response<OpenAIBody> {
    let principal = req.extensions().get::<Principal>().cloned();
    let query = match parse_query(req.uri().query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => {
            facts.reason = Some(e.to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                e.to_string(),
            );
        }
    };
    let actor = match resolve_actor(db, principal.as_ref(), &query, facts) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Err(resp) =
        precheck_api_key(db, &actor, Some(instance), topic, BusAction::Consume, facts)
    {
        return resp;
    }
    let (instance_id, svc) = match resolve_engine(db, Some(instance)) {
        Ok(v) => v,
        Err(resp) => {
            facts.reason = Some("instance_unavailable".to_string());
            return resp;
        }
    };
    let ctx = actor.call_context(instance_id, None);
    let schema = match tokio::task::block_in_place(|| svc.schema_for_reader(&ctx, topic, schema_id))
    {
        Ok(schema) => schema,
        Err(e) => {
            facts.reason = Some(bus_error_reason(&e));
            return map_bus_error(&e);
        }
    };
    let body = serde_json::json!({
        "subject": schema.subject,
        "schema_type": schema.schema_type.as_str(),
        "version": schema.version,
        "schema_id": schema.schema_ref_id,
        "derived": schema.derived,
        "schema": schema.schema_text,
    });
    json_response(
        StatusCode::OK,
        serde_json::to_vec(&body).unwrap_or_default(),
    )
}

pub async fn handle_consume(
    req: Request<Incoming>,
    router: Arc<Router>,
    instance: Option<String>,
    topic: String,
) -> std::result::Result<Response<OpenAIBody>, hyper::Error> {
    let Some(db) = router.db.clone() else {
        return Ok(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            "database unavailable".to_string(),
        ));
    };
    Ok(consume(req, &db, instance.as_deref(), &topic).await)
}

/// Serves one consume request and, for a general key, writes its audit row.
pub(crate) async fn consume<B>(
    req: Request<B>,
    db: &crate::db::DbPool,
    instance: Option<&str>,
    topic: &str,
) -> Response<OpenAIBody> {
    let (peer_ip, user_agent) = request_origin(&req);
    let mut facts = KeyAuditFacts::default();
    let response = serve_consume(&req, db, instance, topic, &mut facts);
    audit_key_request(
        db,
        "bus.rest.consume",
        instance,
        topic,
        response.status(),
        facts,
        peer_ip,
        user_agent,
    );
    response
}

fn serve_consume<B>(
    req: &Request<B>,
    db: &crate::db::DbPool,
    instance: Option<&str>,
    topic: &str,
    facts: &mut KeyAuditFacts,
) -> Response<OpenAIBody> {
    let principal = req.extensions().get::<Principal>().cloned();
    let query = match parse_query(req.uri().query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => {
            facts.reason = Some(e.to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                e.to_string(),
            );
        }
    };
    let actor = match resolve_actor(db, principal.as_ref(), &query, facts) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(group) = query.group.clone().filter(|g| !g.is_empty()) else {
        facts.reason = Some("missing_group".to_string());
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "missing required query parameter 'group'".to_string(),
        );
    };
    if let RestCaller::ApiKey { uid } = &actor.caller {
        if !api_key_owns_group(uid, &group) {
            facts.reason = Some("api_key_group_not_owned".to_string());
            return error_response(
                StatusCode::FORBIDDEN,
                "permission_error",
                format!(
                    "a general API key consumes only under its own consumer groups: \
                     'k:{uid}' or 'k:{uid}.<name>'"
                ),
            );
        }
    }
    if let Err(resp) = precheck_api_key(db, &actor, instance, topic, BusAction::Consume, facts) {
        return resp;
    }
    // See `serve_publish`'s identical comment - an addressed-but-unavailable
    // instance never falls back.
    let (instance_id, svc) = match resolve_engine(db, instance) {
        Ok(v) => v,
        Err(resp) => {
            facts.reason = Some("instance_unavailable".to_string());
            return resp;
        }
    };
    let max_records = query
        .max_records
        .unwrap_or(DEFAULT_CONSUME_RECORDS)
        .clamp(1, MAX_CONSUME_RECORDS);
    let max_wait_ms = query
        .wait_ms
        .unwrap_or(DEFAULT_CONSUME_WAIT_MS)
        .min(MAX_CONSUME_WAIT_MS);
    let max_bytes = (max_records as usize)
        .saturating_mul(CONSUME_RECORD_BYTE_ESTIMATE)
        .max(MIN_CONSUME_BYTES);

    let commit = query.commit.unwrap_or(ReadCommit::Auto);
    let ctx = actor.call_context(instance_id, None);
    // Open, fetch and commit are one blocking call: `open_consumer` opens a
    // full `Partition` (writer thread and directory flock included) per
    // partition, `fetch` blocks for up to `max_wait_ms` (callers on a Tokio
    // executor MUST NOT call it directly from an async fn), and a node that
    // does not lead the topic waits for its leader's answer the same way.
    // `block_in_place` is the pattern `host_functions/bus.rs`'s
    // `bus_consume_next_v1` uses for this call. The records are already
    // projected through the caller's data-hiding rules - for a general key,
    // the topic-wide rule (`field_policies::resolve`).
    //
    // `commit=auto` (the default): the records are committed once fetched,
    // before the reply is written. Served on this node a failed commit lets
    // them be read again, but a reply that never reaches the caller leaves
    // them consumed and not delivered, on any node (at-most-once; a forwarded
    // read ends as 504, below). `commit=manual`: nothing is committed; the
    // position is the group's committed offset, moved only by the commit
    // route, so a lost reply just means the same records come back
    // (at-least-once). A caller that needs exactly-once should consume through
    // the mesh/addon path instead.
    let (consumed, work_us) = tokio::task::block_in_place(|| {
        crate::metrics::traffic::measure_pull(|| {
            svc.consume_once_with(
                &ctx,
                &group,
                topic,
                max_bytes,
                max_records as usize,
                max_wait_ms,
                commit,
            )
        })
    });
    crate::metrics::traffic::record_pull(
        ctx.instance_id.as_str(),
        &ctx.org_id,
        Some(topic),
        &group,
        work_us,
        consumed
            .as_ref()
            .map(|records| records.iter().map(|r| r.payload.len() as u64)),
    );
    let records = match consumed {
        Ok(records) => records,
        Err(BusServiceError::ForwardOutcomeUnknown { leader_node_id }) => {
            // The read went to the leader and no answer came back: it may
            // have fetched and committed records this caller never saw, so
            // this is neither an empty read nor a plain timeout. The leader
            // is named in the log only.
            tracing::warn!(
                leader = %leader_node_id, topic, group = %group,
                "bus read: a forwarded read got no answer"
            );
            facts.reason = Some("bus:ForwardOutcomeUnknown".to_string());
            let message = match commit {
                ReadCommit::Auto => format!(
                    "the read was handed to another node of the cluster and no answer came \
                     back; it may have consumed and committed records for group '{group}' \
                     that were not delivered. Check the group's offsets before relying on \
                     the next read"
                ),
                ReadCommit::Manual => "the read was handed to another node of the cluster and \
                     no answer came back. Nothing was committed; repeat the read"
                    .to_string(),
            };
            return error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "bus_forward_outcome_unknown",
                message,
            );
        }
        Err(e) => {
            facts.reason = Some(bus_error_reason(&e));
            return map_bus_error(&e);
        }
    };
    facts.records = Some(records.len());

    let records_json: Vec<serde_json::Value> = records.into_iter().map(record_to_json).collect();
    let body = serde_json::json!({ "records": records_json });
    json_response(
        StatusCode::OK,
        serde_json::to_vec(&body).unwrap_or_default(),
    )
}

// ---- POST /v1/bus/instances/{instance_id}/topics/{topic}/commit -----------

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitBody {
    offsets: Vec<CommitEntry>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitEntry {
    partition: u32,
    offset: u64,
}

pub async fn handle_commit(
    req: Request<Incoming>,
    router: Arc<Router>,
    instance: Option<String>,
    topic: String,
) -> std::result::Result<Response<OpenAIBody>, hyper::Error> {
    let Some(db) = router.db.clone() else {
        return Ok(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            "database unavailable".to_string(),
        ));
    };
    Ok(commit(req, &db, instance.as_deref(), &topic).await)
}

/// Serves one commit request (the second half of a `commit=manual` read) and,
/// for a general key, writes its audit row. Generic over the body so tests
/// drive the production path with in-memory bodies.
pub(crate) async fn commit<B>(
    req: Request<B>,
    db: &crate::db::DbPool,
    instance: Option<&str>,
    topic: &str,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (peer_ip, user_agent) = request_origin(&req);
    let mut facts = KeyAuditFacts::default();
    let response = serve_commit(req, db, instance, topic, &mut facts).await;
    audit_key_request(
        db,
        "bus.rest.commit",
        instance,
        topic,
        response.status(),
        facts,
        peer_ip,
        user_agent,
    );
    response
}

async fn serve_commit<B>(
    req: Request<B>,
    db: &crate::db::DbPool,
    instance: Option<&str>,
    topic: &str,
    facts: &mut KeyAuditFacts,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let principal = req.extensions().get::<Principal>().cloned();
    let query = match parse_query(req.uri().query().unwrap_or("")) {
        Ok(q) => q,
        Err(e) => {
            facts.reason = Some(e.to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                e.to_string(),
            );
        }
    };
    if query.max_records.is_some()
        || query.wait_ms.is_some()
        || query.create_if_missing.is_some()
        || query.commit.is_some()
    {
        facts.reason = Some("query_not_applicable".to_string());
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "a commit takes only 'org_id' and 'group'".to_string(),
        );
    }
    let actor = match resolve_actor(db, principal.as_ref(), &query, facts) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(group) = query.group.clone().filter(|g| !g.is_empty()) else {
        facts.reason = Some("missing_group".to_string());
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "missing required query parameter 'group'".to_string(),
        );
    };
    if let RestCaller::ApiKey { uid } = &actor.caller {
        if !api_key_owns_group(uid, &group) {
            facts.reason = Some("api_key_group_not_owned".to_string());
            return error_response(
                StatusCode::FORBIDDEN,
                "permission_error",
                format!(
                    "a general API key commits only under its own consumer groups: \
                     'k:{uid}' or 'k:{uid}.<name>'"
                ),
            );
        }
    }
    // Committing needs exactly the right a read needs.
    if let Err(resp) = precheck_api_key(db, &actor, instance, topic, BusAction::Consume, facts) {
        return resp;
    }
    let (instance_id, svc) = match resolve_engine(db, instance) {
        Ok(v) => v,
        Err(resp) => {
            facts.reason = Some("instance_unavailable".to_string());
            return resp;
        }
    };
    let body = match crate::api::bus_schema_rest::read_body_capped(req, MAX_COMMIT_BODY_BYTES).await
    {
        Ok(bytes) => bytes,
        Err(crate::api::bus_schema_rest::BodyError::TooLarge) => {
            facts.reason = Some("body_too_large".to_string());
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("request body exceeds the {MAX_COMMIT_BODY_BYTES}-byte limit"),
            );
        }
        Err(crate::api::bus_schema_rest::BodyError::Unreadable(message)) => {
            facts.reason = Some("body_unreadable".to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("failed to read request body: {message}"),
            );
        }
    };
    let parsed: CommitBody = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            facts.reason = Some("invalid_json".to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                format!("invalid JSON body: {e}"),
            );
        }
    };
    let offsets: Vec<(u32, u64)> = parsed
        .offsets
        .iter()
        .map(|e| (e.partition, e.offset))
        .collect();
    let ctx = actor.call_context(instance_id, None);
    let outcome =
        tokio::task::block_in_place(|| svc.commit_offsets_progress(&ctx, &group, topic, &offsets));
    // The audit counts the partitions actually committed, not those
    // submitted: a topic split between leaders is committed leg by leg and
    // a failing leg leaves the earlier ones applied (a 503/504 may therefore
    // have applied part of the commit; repeating the same body is safe).
    facts.records = Some(outcome.committed.len());
    let committed = match outcome.error {
        None => Ok(outcome.committed),
        Some(e) => Err(e),
    };
    match committed {
        Ok(done) => {
            let body = serde_json::json!({
                "committed": done
                    .into_iter()
                    .map(|(partition, offset)| serde_json::json!({
                        "partition": partition,
                        "offset": offset,
                    }))
                    .collect::<Vec<_>>(),
            });
            json_response(
                StatusCode::OK,
                serde_json::to_vec(&body).unwrap_or_default(),
            )
        }
        Err(BusServiceError::ForwardOutcomeUnknown { leader_node_id }) => {
            tracing::warn!(
                leader = %leader_node_id, topic, group = %group,
                "bus commit: a forwarded commit got no answer"
            );
            facts.reason = Some("bus:ForwardOutcomeUnknown".to_string());
            error_response(
                StatusCode::GATEWAY_TIMEOUT,
                "bus_forward_outcome_unknown",
                "the commit was handed to another node of the cluster and no answer came back. \
                 A commit is idempotent: repeat it with the same offsets"
                    .to_string(),
            )
        }
        Err(e) => {
            facts.reason = Some(bus_error_reason(&e));
            map_bus_error(&e)
        }
    }
}

/// Fixtures shared by the records REST tests below and the schema registry
/// REST tests (`api/bus_schema_rest.rs`): both need a real, registry-visible
/// engine behind an installed-and-enabled instance.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Local double of the process-wide test authorizer every `bus::mod`
    /// test module keeps its own copy of (`AllowAllAuthorizer`'s doc there
    /// notes it is intentionally not shared: it is a private `#[cfg(test)]`
    /// item). The suites using it test instance ROUTING and the schema
    /// registry REST gate, not topic RBAC, so an always-allow authorizer keeps
    /// the fixtures focused.
    struct AllowAllAuthorizer;
    impl bus::BusAuthorizer for AllowAllAuthorizer {
        fn authorize(
            &self,
            _ctx: &BusCallContext,
            _action: bus::BusAction,
            _topic: &str,
        ) -> std::result::Result<(), BusServiceError> {
            Ok(())
        }
        fn authorize_group(
            &self,
            _ctx: &BusCallContext,
            _action: bus::BusAction,
            _topic: &str,
            _group: &str,
        ) -> std::result::Result<(), BusServiceError> {
            Ok(())
        }
        fn generation(&self) -> u64 {
            0
        }
    }

    /// Installs an ENABLED `tentabus` instance (`suffix` must be 8 lowercase
    /// hex chars - `BusInstanceId::parse`'s shape) and starts a real,
    /// registry-visible engine for it (`bus::init_instance`, exactly what
    /// `resolve_engine`'s `bus::instance` lookup reads from). The returned
    /// `TempDir` must outlive every use of the engine.
    pub(crate) fn start_test_instance(
        state: &Arc<crate::dispatch::state::AppState>,
        suffix: &str,
    ) -> (tempfile::TempDir, BusInstanceId, Arc<bus::BusService>) {
        start_test_instance_with(state, suffix, |_| Arc::new(AllowAllAuthorizer))
    }

    /// `start_test_instance` with the authorizer `authorizer` builds for the
    /// new instance's id - the production `InstanceBusAuthorizer` for the
    /// suites that test who may publish and consume.
    pub(crate) fn start_test_instance_with(
        state: &Arc<crate::dispatch::state::AppState>,
        suffix: &str,
        authorizer: impl FnOnce(&BusInstanceId) -> Arc<dyn bus::BusAuthorizer>,
    ) -> (tempfile::TempDir, BusInstanceId, Arc<bus::BusService>) {
        let addon_id = app_gate::test_support::install_app_instance(
            state,
            BusInstanceId::PACKAGE_ID,
            suffix,
            &[],
        );
        let id = BusInstanceId::parse(&addon_id).expect("test suffix produces a valid instance id");
        let dir = tempfile::tempdir().expect("bus dir");
        let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
        crate::bus::db::migrate(&local_conn).expect("migrate local db");
        let local_db: crate::db::DbPool = Arc::new(crate::db::Db::from_connection(local_conn));
        let svc = bus::init_instance(bus::BusInitConfig {
            instance_id: id.clone(),
            local_db,
            bus_dir: dir.path().to_path_buf(),
            db: state.db.clone(),
            authorizer: authorizer(&id),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: bus::DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("bus init_instance");
        (dir, id, svc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Only the tests still provision topics explicitly; the handler's own
    // auto-create path goes through `BusService::autocreate_topic`, which
    // picks the options itself.
    use crate::bus::topics::TopicOptions;
    use test_support::start_test_instance_with;

    // ---- Instance resolution / cross-instance isolation (plan-app-platform §3.2) ----

    fn test_state() -> Arc<crate::dispatch::state::AppState> {
        crate::dispatch::state::AppState::for_test()
    }

    // ---- General API keys (package K, owner decision P5) --------------------

    use crate::addon::permissions::PermissionChecker;
    use crate::db::models::AuditLogFilters;
    use crate::services::bus_authorizer::{topic_acl_resource_id, InstanceBusAuthorizer};
    use http_body_util::Full;

    const ORG: &str = "org-1";
    const TOPIC: &str = "orders";

    /// A real engine behind the production `InstanceBusAuthorizer`, with one
    /// JSON topic `orders` in `org-1`, created by a matrix admin.
    struct KeyFixture {
        state: Arc<crate::dispatch::state::AppState>,
        _dir: tempfile::TempDir,
        instance: BusInstanceId,
        svc: Arc<bus::BusService>,
        checker: Arc<PermissionChecker>,
    }

    fn key_fixture(suffix: &str) -> KeyFixture {
        let state = test_state();
        let checker = Arc::new(PermissionChecker::new(state.db.clone()));
        let (db, auth_checker) = (state.db.clone(), checker.clone());
        let (dir, instance, svc) = start_test_instance_with(&state, suffix, move |id| {
            Arc::new(InstanceBusAuthorizer::new(db, id.clone(), auth_checker))
        });
        let fx = KeyFixture {
            state,
            _dir: dir,
            instance,
            svc,
            checker,
        };
        fx.state
            .db
            .write()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, status, created_at) \
                 VALUES (?1, ?1, ?1, 'active', '2026-09-29T00:00:00Z')",
                rusqlite::params![ORG],
            )
            .unwrap();
        fx.grant("u-admin", "bus.admin");
        fx.grant("u-admin", "bus.write");
        fx.svc
            .create_topic(
                &fx.user_ctx("u-admin"),
                TOPIC,
                TopicOptions {
                    partitions: Some(1),
                    content_type: Some("application/json".to_string()),
                    ..TopicOptions::default()
                },
            )
            .expect("create topic");
        fx
    }

    impl KeyFixture {
        fn db(&self) -> crate::db::DbPool {
            self.state.db.clone()
        }

        fn grant(&self, user_id: &str, perm: &str) {
            crate::db::repository::upsert_permission(
                &self.state.db,
                self.instance.as_str(),
                "user",
                user_id,
                perm,
                "allow",
                None,
            )
            .unwrap();
            self.checker.refresh_addon(self.instance.as_str());
            // The dashboard gate reads the node's own checker.
            if let Some(checker) = self.state.permission_checker.as_ref() {
                checker.refresh_addon(self.instance.as_str());
            }
        }

        fn user_ctx(&self, user_id: &str) -> BusCallContext {
            BusCallContext {
                instance_id: self.instance.clone(),
                org_id: ORG.to_string(),
                actor: Some(user_id.to_string()),
                actor_kind: ActorKind::User,
                correlation_id: None,
                origin: "test".to_string(),
            }
        }

        /// A general key holding exactly `actions` on `orders` in `org-1`.
        fn key(&self, actions: &[&str]) -> String {
            self.key_on(TOPIC, actions)
        }

        /// A general key holding exactly `actions` on `topic` in `org-1`.
        fn key_on(&self, topic: &str, actions: &[&str]) -> String {
            let (_, uid) = crate::db::repository::create_api_key(
                &self.state.db,
                &format!("verifier-{}", uuid::Uuid::new_v4()),
                "sk-...abcdef",
                "Laboratorium LIS",
                "general",
                None,
                60,
            )
            .unwrap();
            let resource_id = topic_acl_resource_id(self.instance.as_str(), ORG, topic);
            for action in actions {
                crate::db::repository::resource_permissions::set_with_action(
                    &self.state.db,
                    "topic",
                    &resource_id,
                    "api_key",
                    &uid,
                    action,
                    "allow",
                )
                .unwrap();
            }
            uid
        }

        fn publish_as(&self, principal: Option<Principal>, query: &str, body: &str) -> Reply {
            self.send_to(
                self.instance.as_str(),
                TOPIC,
                "POST",
                principal,
                query,
                body,
            )
        }

        fn consume_as(&self, principal: Option<Principal>, query: &str) -> Reply {
            self.send_to(self.instance.as_str(), TOPIC, "GET", principal, query, "")
        }

        /// Sends one request through `publish`/`consume` exactly as the
        /// router does, on a multi-threaded runtime (both block in place).
        fn send_to(
            &self,
            instance: &str,
            topic: &str,
            method: &str,
            principal: Option<Principal>,
            query: &str,
            body: &str,
        ) -> Reply {
            self.send_with_headers(instance, topic, method, principal, query, body, &[])
        }

        /// `send_to` with extra request headers.
        #[allow(clippy::too_many_arguments)]
        fn send_with_headers(
            &self,
            instance: &str,
            topic: &str,
            method: &str,
            principal: Option<Principal>,
            query: &str,
            body: &str,
            headers: &[(&str, &str)],
        ) -> Reply {
            let mut builder = Request::builder().method(method).uri(format!(
                "/v1/bus/instances/{instance}/topics/{topic}/records?{query}"
            ));
            for (name, value) in headers {
                builder = builder.header(*name, *value);
            }
            if let Some(p) = principal {
                builder = builder.extension(p);
            }
            let req = builder
                .extension(V1PeerIp("203.0.113.9".to_string()))
                .body(Full::new(Bytes::from(body.to_string())))
                .unwrap();
            let (db, instance, topic) = (self.db(), instance.to_string(), topic.to_string());
            let is_post = method == "POST";
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let resp = tokio::spawn(async move {
                    if is_post {
                        publish(req, &db, Some(&instance), &topic).await
                    } else {
                        consume(req, &db, Some(&instance), &topic).await
                    }
                })
                .await
                .expect("request task");
                let status = resp.status();
                let retry_after = resp
                    .headers()
                    .get("Retry-After")
                    .map(|v| v.to_str().unwrap().to_string());
                let bytes = resp
                    .into_body()
                    .collect()
                    .await
                    .expect("collect body")
                    .to_bytes();
                Reply {
                    status,
                    retry_after,
                    json: serde_json::from_slice(&bytes).expect("json body"),
                }
            })
        }

        /// One commit request through `commit` exactly as the router sends it.
        /// `instance` is `None` for the instance-less shortcut.
        fn send_commit(
            &self,
            instance: Option<&str>,
            principal: Option<Principal>,
            query: &str,
            body: &str,
        ) -> Reply {
            let uri = match instance {
                Some(i) => format!("/v1/bus/instances/{i}/topics/{TOPIC}/commit?{query}"),
                None => format!("/v1/bus/topics/{TOPIC}/commit?{query}"),
            };
            let mut builder = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-length", body.len().to_string());
            if let Some(p) = principal {
                builder = builder.extension(p);
            }
            let req = builder
                .extension(V1PeerIp("203.0.113.9".to_string()))
                .body(Full::new(Bytes::from(body.to_string())))
                .unwrap();
            let (db, instance) = (self.db(), instance.map(str::to_string));
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let resp =
                    tokio::spawn(async move { commit(req, &db, instance.as_deref(), TOPIC).await })
                        .await
                        .expect("request task");
                let status = resp.status();
                let retry_after = resp
                    .headers()
                    .get("Retry-After")
                    .map(|v| v.to_str().unwrap().to_string());
                let bytes = resp
                    .into_body()
                    .collect()
                    .await
                    .expect("collect body")
                    .to_bytes();
                Reply {
                    status,
                    retry_after,
                    json: serde_json::from_slice(&bytes).expect("json body"),
                }
            })
        }

        fn commit_as(&self, principal: Option<Principal>, query: &str, body: &str) -> Reply {
            self.send_commit(Some(self.instance.as_str()), principal, query, body)
        }

        fn audit_rows(&self, action: &str) -> Vec<crate::db::models::AuditLogEntry> {
            crate::db::repository::list_audit_logs(
                &self.state.db,
                &AuditLogFilters {
                    action: Some(action.to_string()),
                    ..Default::default()
                },
                0,
                100,
            )
            .expect("list audit")
        }
    }

    struct Reply {
        status: StatusCode,
        retry_after: Option<String>,
        json: serde_json::Value,
    }

    fn key_principal(uid: &str) -> Option<Principal> {
        Some(Principal::ApiKey {
            uid: uid.to_string(),
        })
    }

    fn ndjson(payload: &str) -> String {
        let b64 = base64::engine::general_purpose::STANDARD.encode(payload);
        format!(r#"{{"payload_b64":"{b64}"}}"#)
    }

    fn payloads(reply: &Reply) -> Vec<serde_json::Value> {
        reply.json["records"]
            .as_array()
            .expect("records array")
            .iter()
            .map(|r| {
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(r["payload"].as_str().unwrap())
                    .unwrap();
                serde_json::from_slice(&raw).expect("json payload")
            })
            .collect()
    }

    fn org_query() -> String {
        format!("org_id={ORG}")
    }

    /// The query of a commit: `org_id` and `group` only.
    fn commit_query(group: &str) -> String {
        format!("org_id={ORG}&group={group}")
    }

    fn group_query(group: &str) -> String {
        format!("org_id={ORG}&group={group}&wait_ms=0")
    }

    /// The query of a key consuming under its own group `k:<uid>`.
    fn own_group_query(key_uid: &str) -> String {
        group_query(&format!("k:{key_uid}"))
    }

    /// Default DENY, refused before the instance is looked up: a key with no
    /// grant gets the same 403 for a real instance and for one that was never
    /// installed, and every refusal is audited under the key's id and name.
    #[test]
    fn key_without_a_grant_is_refused_and_learns_nothing() {
        let fx = key_fixture("cccc3001");
        let key = fx.key(&[]);
        let publish = fx.publish_as(key_principal(&key), &org_query(), &ndjson(r#"{"id":1}"#));
        assert_eq!(publish.status, StatusCode::FORBIDDEN);
        let consume = fx.consume_as(key_principal(&key), &own_group_query(&key));
        assert_eq!(consume.status, StatusCode::FORBIDDEN);
        let unknown = fx.send_to(
            "tentabus-deadbeef",
            TOPIC,
            "POST",
            key_principal(&key),
            &org_query(),
            &ndjson(r#"{"id":1}"#),
        );
        assert_eq!(unknown.status, StatusCode::FORBIDDEN);

        // Both refusals share one bucket (same key, action and reason): the
        // first is written at once, the second with the flush.
        assert_eq!(fx.audit_rows("bus.rest.publish").len(), 1);
        crate::bus::key_audit::flush_for(&fx.db());
        let rows = fx.audit_rows("bus.rest.publish");
        assert_eq!(rows.len(), 2);
        for row in &rows {
            let details: serde_json::Value =
                serde_json::from_str(row.details.as_deref().unwrap()).unwrap();
            assert_eq!(details["api_key_uid"], key.as_str());
            assert_eq!(details["api_key_name"], "Laboratorium LIS");
            assert_eq!(details["reason"], "api_key_topic_denied:write");
            assert_eq!(
                row.user_id.as_deref(),
                Some(format!("api_key:{key}").as_str())
            );
        }
        assert_eq!(fx.audit_rows("bus.rest.consume").len(), 1);
    }

    /// A grant belongs to one organisation; the call must name one.
    #[test]
    fn key_grant_does_not_reach_another_organisation() {
        let fx = key_fixture("cccc3003");
        let reader = fx.key(&["read"]);
        let other_org = fx.consume_as(
            key_principal(&reader),
            &format!("org_id=org-2&group=k:{reader}&wait_ms=0"),
        );
        assert_eq!(other_org.status, StatusCode::FORBIDDEN);
        let no_org = fx.consume_as(key_principal(&reader), &format!("group=k:{reader}"));
        assert_eq!(no_org.status, StatusCode::BAD_REQUEST);
    }

    // ---- Issuing topic rights to a key from the dashboard (binary protocol) --

    // ---- Forwarding to the partition leader (TB-04 K3) ----------------------

    // ---- Manual commit (O1b) --------------------------------------------------

    fn publish_ids(fx: &KeyFixture, writer: &str, ids: std::ops::RangeInclusive<u32>) {
        let body = ids
            .map(|n| ndjson(&format!(r#"{{"id":{n}}}"#)))
            .collect::<Vec<_>>()
            .join("\n");
        let published = fx.publish_as(key_principal(writer), &org_query(), &body);
        assert_eq!(published.status, StatusCode::OK, "{}", published.json);
    }

    fn ids(reply: &Reply) -> Vec<u64> {
        payloads(reply)
            .iter()
            .map(|p| p["id"].as_u64().expect("id"))
            .collect()
    }

    fn manual_query(group: &str, extra: &str) -> String {
        format!("{}&commit=manual{extra}", group_query(group))
    }

    fn commit_body(offsets: &[(u32, u64)]) -> String {
        let entries: Vec<String> = offsets
            .iter()
            .map(|(p, o)| format!(r#"{{"partition":{p},"offset":{o}}}"#))
            .collect();
        format!(r#"{{"offsets":[{}]}}"#, entries.join(","))
    }

    fn committed(reply: &Reply) -> Vec<(u64, u64)> {
        reply.json["committed"]
            .as_array()
            .unwrap_or_else(|| panic!("no committed array: {}", reply.json))
            .iter()
            .map(|c| {
                (
                    c["partition"].as_u64().unwrap(),
                    c["offset"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    /// The group's committed offset as `engine` stores it (read straight from
    /// the offset store, so the check does not depend on any caller's rights).
    fn stored_offset(
        engine: &Arc<bus::BusService>,
        group: &str,
        topic: &str,
        partition: u32,
    ) -> u64 {
        engine
            .group_committed_offset(ORG, group, topic, partition)
            .unwrap()
    }

    /// A commit is idempotent: an offset at or below the committed one is a
    /// no-op answered with the real offset, one past what can be read is
    /// refused and writes nothing.
    #[test]
    fn a_commit_is_idempotent_and_never_moves_a_group_back_or_past_the_end() {
        let fx = key_fixture("cccc5003");
        let writer = fx.key(&["write"]);
        let reader = fx.key(&["read"]);
        let group = format!("k:{reader}");
        let q = commit_query(&group);
        publish_ids(&fx, &writer, 1..=3);

        let commit =
            |offset: u64| fx.commit_as(key_principal(&reader), &q, &commit_body(&[(0, offset)]));
        assert_eq!(committed(&commit(2)), vec![(0, 2)]);
        assert_eq!(committed(&commit(2)), vec![(0, 2)], "the same commit again");
        let stale = commit(1);
        assert_eq!(stale.status, StatusCode::OK, "{}", stale.json);
        assert_eq!(
            committed(&stale),
            vec![(0, 2)],
            "a stale commit changes nothing"
        );
        assert_eq!(committed(&commit(0)), vec![(0, 2)]);

        let past = commit(4);
        assert_eq!(past.status, StatusCode::BAD_REQUEST, "{}", past.json);
        assert_eq!(past.json["error"]["code"], "invalid_request_error");
        let after = fx.consume_as(key_principal(&reader), &manual_query(&group, ""));
        assert_eq!(ids(&after), vec![3], "the refused commit wrote nothing");

        assert_eq!(
            committed(&commit(3)),
            vec![(0, 3)],
            "the end itself is a valid commit"
        );
        assert_eq!(stored_offset(&fx.svc, &group, TOPIC, 0), 3);
    }

    /// A publish refused after one partition landed is a 500 without
    /// `Retry-After`, which no client of `clients/bus` repeats: they repeat a
    /// 429 or 503 by its status alone and would store the landed partition
    /// again. The refusal's own status is in the body, with what landed and
    /// where each record went. The same refusals before anything was written
    /// keep their status and `Retry-After` (TB-05 O-5).
    #[test]
    fn a_publish_refused_after_a_partition_landed_is_a_500_no_client_repeats() {
        let topic = "orders.split";
        let not_leader = BusServiceError::NotLeader {
            leader_node_id: Some("node-b".to_string()),
            leader_epoch: 1,
        };
        let throttled = BusServiceError::Throttled {
            retry_after_ms: 2000,
        };
        // The replicas of node-b's partition did not confirm it in time.
        let in_doubt = BusServiceError::PartialPublish {
            acked: Vec::new(),
            uncertain: vec![1],
            records: Vec::new(),
            source: Box::new(BusServiceError::AckTimeout {
                acked: 1,
                required: 2,
            }),
        };
        struct Case<'a> {
            /// Partitions led by `node-b`, which answers with `answer`.
            remote: &'a [u32],
            answer: &'a BusServiceError,
            /// Partitions this node takes writes for; the others refuse them
            /// as a leader handing them over does (`NotLeader`).
            open: &'a [u32],
            status: StatusCode,
            retry_after: Option<&'a str>,
            /// `cause` and `cause_status` of a partly applied publish.
            cause: Option<(&'a str, u16)>,
            uncertain: &'a [u32],
            states: &'a [&'a str],
            /// The answer as recorded in `clients/bus/test/answers`, which
            /// the client tests parse and `test/fake_node.py` replays.
            recorded: Option<&'a str>,
        }
        let cases = [
            Case {
                remote: &[],
                answer: &not_leader,
                open: &[0],
                status: StatusCode::INTERNAL_SERVER_ERROR,
                retry_after: None,
                cause: Some(("bus_not_leader", 503)),
                uncertain: &[],
                states: &["stored", "not_stored", "stored"],
                recorded: Some(include_str!("../../../clients/bus/test/answers/split.json")),
            },
            Case {
                remote: &[1],
                answer: &throttled,
                open: &[0],
                status: StatusCode::INTERNAL_SERVER_ERROR,
                retry_after: None,
                cause: Some(("rate_limit_error", 429)),
                uncertain: &[],
                states: &["stored", "not_stored", "stored"],
                recorded: None,
            },
            Case {
                remote: &[1],
                answer: &in_doubt,
                open: &[0],
                status: StatusCode::INTERNAL_SERVER_ERROR,
                retry_after: None,
                cause: Some(("bus_ack_timeout", 504)),
                uncertain: &[1],
                states: &["stored", "uncertain", "stored"],
                recorded: Some(include_str!(
                    "../../../clients/bus/test/answers/uncertain.json"
                )),
            },
            Case {
                remote: &[],
                answer: &not_leader,
                open: &[],
                status: StatusCode::SERVICE_UNAVAILABLE,
                retry_after: Some("1"),
                cause: None,
                uncertain: &[],
                states: &[],
                recorded: None,
            },
            Case {
                remote: &[0, 1],
                answer: &throttled,
                open: &[],
                status: StatusCode::TOO_MANY_REQUESTS,
                retry_after: Some("2"),
                cause: None,
                uncertain: &[],
                states: &[],
                recorded: None,
            },
        ];
        for (n, case) in cases.iter().enumerate() {
            let fx = key_fixture(&format!("cccc700{n}"));
            let admin = fx.user_ctx("u-admin");
            fx.svc
                .create_topic(
                    &admin,
                    topic,
                    TopicOptions {
                        partitions: Some(2),
                        content_type: Some("application/json".to_string()),
                        ..TopicOptions::default()
                    },
                )
                .expect("create topic");
            // A partition handle is opened with the right to read the topic.
            fx.grant("u-admin", "bus.read");
            for partition in case.open {
                fx.svc
                    .local_partition(&admin, topic, *partition)
                    .expect("partition")
                    .open_leader_writes();
            }
            fx.svc.set_replication(bus::tests::rest_publish_coordinator(
                case.remote,
                case.answer,
            ));
            let writer = fx.key_on(topic, &["write"]);
            // Keyless records take turns: partitions 0, 1, 0.
            let body = [1, 2, 3]
                .map(|id| ndjson(&format!(r#"{{"id":{id}}}"#)))
                .join("\n");

            let reply = fx.send_to(
                fx.instance.as_str(),
                topic,
                "POST",
                key_principal(&writer),
                &format!("org_id={ORG}"),
                &body,
            );
            assert_eq!(reply.status, case.status, "case {n}: {}", reply.json);
            assert_eq!(reply.retry_after.as_deref(), case.retry_after, "case {n}");
            let error = &reply.json["error"];
            match case.cause {
                Some((cause, cause_status)) => {
                    assert_eq!(error["code"], PARTIALLY_PUBLISHED, "case {n}");
                    assert_eq!(error["cause"], cause, "case {n}");
                    assert_eq!(error["cause_status"], cause_status, "case {n}");
                    assert_eq!(
                        error["acked"],
                        serde_json::json!([{"partition": 0, "base_offset": 0, "accepted": 2}]),
                        "case {n}"
                    );
                    assert_eq!(
                        error["uncertain"],
                        serde_json::json!(case.uncertain),
                        "case {n}"
                    );
                    assert_eq!(
                        error["record_partitions"],
                        serde_json::json!([0, 1, 0]),
                        "case {n}"
                    );
                    assert_eq!(
                        error["record_states"],
                        serde_json::json!(case.states),
                        "case {n}"
                    );
                    if let Some(recorded) = case.recorded {
                        let recorded: serde_json::Value = serde_json::from_str(recorded).unwrap();
                        assert_eq!(
                            reply.json, recorded,
                            "case {n}: the answer differs from the one recorded in \
                             clients/bus/test/answers"
                        );
                    }
                    assert!(
                        !reply.json.to_string().contains("node-b"),
                        "case {n}: no topology in the answer: {}",
                        reply.json
                    );
                }
                None => assert_ne!(error["code"], PARTIALLY_PUBLISHED, "case {n}"),
            }
        }
    }

    /// A topic of another environment than the node's refuses a write, a read
    /// and a commit the same way: 409 `bus_environment_mismatch`, no
    /// `Retry-After`, no environment names. That holds when another node leads
    /// the topic too: its refusal of a forwarded read or commit would be a 503
    /// that clients repeat in vain. A key without a right to the topic is told nothing of
    /// it, and nothing of the topic changes: back in its environment the group
    /// reads the record from the start, with the headers it was stored with.
    #[test]
    fn a_topic_of_another_environment_is_refused_alike_on_write_read_and_commit() {
        use tentaflow_protocol::environment::NodeEnvironment;

        let fx = key_fixture("cccc7300");
        let writer = fx.key(&["write"]);
        let reader = fx.key(&["read"]);
        let stranger = fx.key(&[]);
        let group = format!("k:{reader}");
        publish_ids(&fx, &writer, 1..=1);

        let own = fx.svc.node_environment();
        let other = match own {
            NodeEnvironment::Test => NodeEnvironment::Prod,
            _ => NodeEnvironment::Test,
        };
        let switch_to = |environment| {
            crate::services::environment::set_node_environment(&fx.db(), environment).unwrap();
            fx.svc.invalidate_environment_cache();
        };
        let refused_alike = |case: &str| {
            let calls = [
                fx.publish_as(key_principal(&writer), &org_query(), &ndjson(r#"{"id":2}"#)),
                fx.consume_as(key_principal(&reader), &group_query(&group)),
                fx.consume_as(key_principal(&reader), &manual_query(&group, "")),
                fx.commit_as(
                    key_principal(&reader),
                    &commit_query(&group),
                    &commit_body(&[(0, 1)]),
                ),
            ];
            for (n, reply) in calls.iter().enumerate() {
                assert_eq!(
                    reply.status,
                    StatusCode::CONFLICT,
                    "{case}, call {n}: {}",
                    reply.json
                );
                assert_eq!(reply.retry_after, None, "{case}, call {n}");
                let error = &reply.json["error"];
                assert_eq!(
                    error["code"], "bus_environment_mismatch",
                    "{case}, call {n}"
                );
                let message = error["message"].as_str().expect("message");
                for hidden in ["PLAN", own.as_str(), other.as_str()] {
                    assert!(!message.contains(hidden), "{case}, call {n}: {message}");
                }
            }
            let denied = fx.consume_as(key_principal(&stranger), &own_group_query(&stranger));
            assert_eq!(denied.status, StatusCode::FORBIDDEN, "{case}");
        };

        switch_to(other);
        refused_alike("led by this node");
        assert_eq!(stored_offset(&fx.svc, &group, TOPIC, 0), 0);

        switch_to(own);
        let kept = fx.consume_as(key_principal(&reader), &manual_query(&group, ""));
        assert_eq!(ids(&kept), vec![1], "{}", kept.json);
        let stamped = base64::engine::general_purpose::STANDARD
            .decode(
                kept.json["records"][0]["headers"]["tf.env"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(stamped, own.as_str().as_bytes());

        switch_to(other);
        fx.svc.set_replication(bus::tests::rest_publish_coordinator(
            &[0],
            &BusServiceError::RemoteFailure,
        ));
        refused_alike("led by another node");
    }

    /// A batch of a topic that drops a record whose `payload.id` it has seen:
    /// two identical records X and then Y, which take turns on partitions 0,
    /// 1 and 2. This node writes the first X and drops the second as its
    /// duplicate; node-b, the leader of partition 2, throttles Y. The second
    /// X is `duplicate`, not `not_stored`: a client sending it again could
    /// reach a leader whose dedup store does not know its key and store it
    /// twice (TB-05 O-5).
    #[test]
    fn a_duplicate_in_a_partly_applied_publish_is_never_reported_as_not_stored() {
        let topic = "orders.dedup";
        let fx = key_fixture("cccc7200");
        let admin = fx.user_ctx("u-admin");
        fx.svc
            .create_topic(
                &admin,
                topic,
                TopicOptions {
                    partitions: Some(3),
                    content_type: Some("application/json".to_string()),
                    idempotency_key: Some("payload.id".to_string()),
                    ..TopicOptions::default()
                },
            )
            .expect("create topic");
        fx.grant("u-admin", "bus.read");
        for partition in [0, 1] {
            fx.svc
                .local_partition(&admin, topic, partition)
                .expect("partition")
                .open_leader_writes();
        }
        fx.svc.set_replication(bus::tests::rest_publish_coordinator(
            &[2],
            &BusServiceError::Throttled {
                retry_after_ms: 2000,
            },
        ));
        let writer = fx.key_on(topic, &["write"]);
        let body = [r#"{"id":"x"}"#, r#"{"id":"x"}"#, r#"{"id":"y"}"#]
            .map(ndjson)
            .join("\n");

        let reply = fx.send_to(
            fx.instance.as_str(),
            topic,
            "POST",
            key_principal(&writer),
            &format!("org_id={ORG}"),
            &body,
        );
        assert_eq!(
            reply.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{}",
            reply.json
        );
        assert_eq!(reply.retry_after, None);
        let error = &reply.json["error"];
        assert_eq!(error["code"], PARTIALLY_PUBLISHED);
        assert_eq!(error["cause"], "rate_limit_error");
        assert_eq!(error["cause_status"], 429);
        assert_eq!(
            error["acked"],
            serde_json::json!([{"partition": 0, "base_offset": 0, "accepted": 1}])
        );
        assert_eq!(error["record_partitions"], serde_json::json!([0, null, 2]));
        assert_eq!(
            error["record_states"],
            serde_json::json!(["stored", "duplicate", "not_stored"])
        );
        let recorded: serde_json::Value =
            serde_json::from_str(include_str!("../../../clients/bus/test/answers/dedup.json"))
                .unwrap();
        assert_eq!(
            reply.json, recorded,
            "the answer differs from the one recorded in clients/bus/test/answers"
        );
        let stored: Vec<u64> = (0..3)
            .map(|p| {
                fx.svc
                    .local_partition(&admin, topic, p)
                    .unwrap()
                    .log_end_offset()
            })
            .collect();
        assert_eq!(stored, vec![1, 0, 0], "one X, on partition 0");
    }

    /// A batch of a `validation = dlq` topic: its second record breaks the
    /// schema and is written to the dead-letter topic, then the topic itself
    /// refuses partition 1 (`open: [0]`), or every partition (`open: []`).
    /// Whatever the topic stored, the call is a 500 that no client repeats:
    /// repeating it writes a second copy to the DLQ. The record in the DLQ
    /// is `dlq`, the refused ones `not_stored`.
    #[test]
    fn a_publish_refused_after_a_quarantine_copy_is_a_500_naming_the_dlq_record() {
        let topic = "orders.checked";
        let dlq_topic = bus::dlq::dlq_topic_name(topic);
        let not_leader = BusServiceError::NotLeader {
            leader_node_id: Some("node-b".to_string()),
            leader_epoch: 1,
        };
        let cases: [(&[u32], &[&str], u64, Option<&str>); 2] = [
            (
                &[0],
                &["stored", "dlq", "not_stored"],
                1,
                Some(include_str!("../../../clients/bus/test/answers/dlq.json")),
            ),
            (&[], &["not_stored", "dlq", "not_stored"], 0, None),
        ];
        for (n, (open, states, stored, recorded)) in cases.into_iter().enumerate() {
            let fx = key_fixture(&format!("cccc710{n}"));
            let admin = fx.user_ctx("u-admin");
            fx.grant("u-admin", "bus.read");
            bus::schema_registry::registry::register(
                &fx.state.db,
                fx.instance.as_str(),
                ORG,
                "orders-checked",
                bus::schema_registry::SchemaType::JsonSchema,
                r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}"#,
                None,
                None,
            )
            .expect("register schema");
            fx.svc
                .create_topic(
                    &admin,
                    topic,
                    TopicOptions {
                        partitions: Some(2),
                        content_type: Some("application/json".to_string()),
                        ..TopicOptions::default()
                    },
                )
                .expect("create topic");
            fx.svc
                .update_topic(
                    &admin,
                    topic,
                    TopicOptions {
                        schema_id: Some("orders-checked".to_string()),
                        validation: Some(bus::topics::ValidationMode::Dlq),
                        ..TopicOptions::default()
                    },
                )
                .expect("bind schema");
            let cfg = bus::topics::get_topic(&fx.state.db, fx.svc.instance_id(), ORG, topic)
                .expect("topic row")
                .expect("topic");
            fx.svc
                .ensure_dlq_topic(&admin, topic, &cfg)
                .expect("dead-letter topic");
            let system = BusCallContext {
                actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
                actor_kind: ActorKind::System,
                ..admin.clone()
            };
            for partition in 0..2 {
                fx.svc
                    .local_partition(&system, &dlq_topic, partition)
                    .expect("DLQ partition")
                    .open_leader_writes();
            }
            for partition in open {
                fx.svc
                    .local_partition(&admin, topic, *partition)
                    .expect("partition")
                    .open_leader_writes();
            }
            fx.svc
                .set_replication(bus::tests::rest_publish_coordinator(&[], &not_leader));
            let writer = fx.key_on(topic, &["write"]);
            // The records kept take turns: partitions 0 and 1.
            let body = [r#"{"id":"a"}"#, r#"{"status":"no id"}"#, r#"{"id":"c"}"#]
                .map(ndjson)
                .join("\n");

            let reply = fx.send_to(
                fx.instance.as_str(),
                topic,
                "POST",
                key_principal(&writer),
                &format!("org_id={ORG}"),
                &body,
            );
            assert_eq!(
                reply.status,
                StatusCode::INTERNAL_SERVER_ERROR,
                "case {n}: {}",
                reply.json
            );
            assert_eq!(reply.retry_after, None, "case {n}");
            let error = &reply.json["error"];
            assert_eq!(error["code"], PARTIALLY_PUBLISHED, "case {n}");
            assert_eq!(error["cause"], "bus_not_leader", "case {n}");
            assert_eq!(error["cause_status"], 503, "case {n}");
            assert_eq!(error["uncertain"], serde_json::json!([]), "case {n}");
            assert_eq!(
                error["record_partitions"],
                serde_json::json!([0, null, 1]),
                "case {n}"
            );
            assert_eq!(
                error["record_states"],
                serde_json::json!(states),
                "case {n}"
            );
            if let Some(recorded) = recorded {
                let recorded: serde_json::Value = serde_json::from_str(recorded).unwrap();
                assert_eq!(
                    reply.json, recorded,
                    "case {n}: the answer differs from the one recorded in \
                     clients/bus/test/answers"
                );
            }
            let copies: u64 = (0..2)
                .map(|p| {
                    fx.svc
                        .local_partition(&system, &dlq_topic, p)
                        .unwrap()
                        .log_end_offset()
                })
                .sum();
            assert_eq!(copies, 1, "case {n}: one quarantine copy");
            let in_topic: u64 = (0..2)
                .map(|p| {
                    fx.svc
                        .local_partition(&admin, topic, p)
                        .unwrap()
                        .log_end_offset()
                })
                .sum();
            assert_eq!(in_topic, stored, "case {n}");
        }
    }
}
