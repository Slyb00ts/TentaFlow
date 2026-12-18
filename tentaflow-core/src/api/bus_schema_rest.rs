// =============================================================================
// File: api/bus_schema_rest.rs - REST surface of the TentaBus schema registry
//       for external producers (F3-REST)
// =============================================================================
//
// SUM/tentabus/PLAN-F4-REST.md §A. Seven routes under
// `/v1/bus/instances/{instance_id}/schemas/subjects...`, each with a mandatory
// `?org_id=`, all thin wrappers over `bus::schema_registry::registry` - the same
// functions the dashboard's WS handlers (`dispatch/bus.rs`) call, so a REST
// registration and a dashboard one are indistinguishable afterwards.
//
// Who may call it. Only a GENERAL API key (`Principal::ApiKey`) with an explicit
// `resource_permissions` allow row on
// `('bus_schema_registry', composite_resource_id([instance_id, org_id]))` for
// the route's action. Read (the four GETs) and write (register, compatibility,
// delete) are separate rows and neither implies the other - a key that may
// publish schemas cannot read them back unless it was also given `read`
// (owner decision 23.09). A user- or group-bound key is refused outright: the
// registry is org-wide configuration, and such a key would otherwise act with
// a person's whole role instead of a scope an admin chose for this purpose.
//
// Order of checks, cheapest and least revealing first: principal → query →
// instance id SHAPE → scope → instance availability (`bus_rest::
// resolve_engine`, so a disabled or unknown instance answers exactly as the
// records REST does) → body → registry. The scope is checked before the
// instance is looked up, so a key without a grant learns nothing about which
// instances exist.
//
// Field policies and the subschemas derived from them are deliberately absent
// here - they are dashboard-only (owner decision F3-REST).
//
// Audit: every write request leaves one `audit_log` row whatever its outcome,
// under the action names the WS handlers already use (`bus.schema.register`,
// `bus.schema.compatibility.set`, `bus.schema.deprecate`, `bus.schema.delete`).
// A read leaves a row only when it was refused (`bus.schema.read`) - reading a
// schema is routine traffic, a refused read is a signal. Schema text is never
// logged.
//
// Rate limiting happens in the `/v1` gate (`api/unified_server.rs`, per key)
// before any of this runs.

use std::sync::Arc;

use http_body_util::{BodyExt, Limited};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};

use crate::api::bus_rest::{error_response, json_response, map_bus_error, resolve_engine};
use crate::api::openai::server::{OpenAIBody, V1PeerIp};
use crate::auth::acl::Principal;
use crate::bus::instance::BusInstanceId;
use crate::bus::schema_registry::{registry, Compatibility, SchemaType};
use crate::bus::BusServiceError;
use crate::db::DbPool;
use crate::routing::router::Router;

/// ACL resource type carrying API-key schema registry scopes in
/// `resource_permissions`.
pub const BUS_SCHEMA_REGISTRY_RESOURCE_TYPE: &str = "bus_schema_registry";

/// Largest request body accepted by the two body-carrying routes. The schema
/// text itself is capped at `MAX_SCHEMA_TEXT_BYTES` (256 KiB) by the registry;
/// the extra 64 KiB covers JSON string escaping of that text.
pub const MAX_SCHEMA_REGISTER_BODY_BYTES: usize = 320 * 1024;

/// What a route needs from the key's scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaAccess {
    Read,
    Write,
}

impl SchemaAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// One of the seven routes, with its path segments. `version` stays raw here
/// (`"latest"` or a number) so a malformed one is a 400 from the handler, not
/// an unmatched path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaRoute {
    ListSubjects,
    ListVersions { subject: String },
    GetVersion { subject: String, version: String },
    GetRefId { subject: String, version: String },
    Register { subject: String },
    SetCompatibility { subject: String },
    Delete { subject: String },
}

impl SchemaRoute {
    pub fn access(&self) -> SchemaAccess {
        match self {
            Self::ListSubjects
            | Self::ListVersions { .. }
            | Self::GetVersion { .. }
            | Self::GetRefId { .. } => SchemaAccess::Read,
            Self::Register { .. } | Self::SetCompatibility { .. } | Self::Delete { .. } => {
                SchemaAccess::Write
            }
        }
    }

    fn subject(&self) -> Option<&str> {
        match self {
            Self::ListSubjects => None,
            Self::ListVersions { subject }
            | Self::GetVersion { subject, .. }
            | Self::GetRefId { subject, .. }
            | Self::Register { subject }
            | Self::SetCompatibility { subject }
            | Self::Delete { subject } => Some(subject),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::ListSubjects => "list_subjects",
            Self::ListVersions { .. } => "list_versions",
            Self::GetVersion { .. } => "get_version",
            Self::GetRefId { .. } => "get_schema_ref_id",
            Self::Register { .. } => "register",
            Self::SetCompatibility { .. } => "set_compatibility",
            Self::Delete { .. } => "delete",
        }
    }

    /// Audit action - the WS handlers' names for the writes. `deprecate_only`
    /// is only known once the query parsed; a delete refused before that is
    /// recorded as the delete it asked to be.
    fn audit_action(&self, deprecate_only: bool) -> &'static str {
        match self {
            Self::Register { .. } => "bus.schema.register",
            Self::SetCompatibility { .. } => "bus.schema.compatibility.set",
            Self::Delete { .. } if deprecate_only => "bus.schema.deprecate",
            Self::Delete { .. } => "bus.schema.delete",
            _ => "bus.schema.read",
        }
    }
}

/// Matches `(method, path)` against the seven routes and returns the raw
/// instance segment with the route. Every other shape (including a known path
/// under the wrong method) is unmatched and falls through to the normal 404.
/// Instance ids (`tentabus-<8 hex>`) and subject names (`[A-Za-z0-9._-]`) never
/// contain `/`, so plain splitting is exact; an empty segment (a doubled slash)
/// never matches.
pub fn parse_bus_schema_route(method: &str, path: &str) -> Option<(String, SchemaRoute)> {
    let rest = path.strip_prefix("/v1/bus/instances/")?;
    let (instance, tail) = rest.split_once("/schemas/subjects")?;
    if instance.is_empty() || instance.contains('/') {
        return None;
    }
    let route = if tail.is_empty() {
        (method == "GET").then_some(SchemaRoute::ListSubjects)?
    } else {
        let segments: Vec<&str> = tail.strip_prefix('/')?.split('/').collect();
        if segments.iter().any(|s| s.is_empty()) {
            return None;
        }
        let subject = segments[0].to_string();
        match (method, &segments[1..]) {
            ("DELETE", []) => SchemaRoute::Delete { subject },
            ("GET", ["versions"]) => SchemaRoute::ListVersions { subject },
            ("POST", ["versions"]) => SchemaRoute::Register { subject },
            ("GET", ["versions", version]) => SchemaRoute::GetVersion {
                subject,
                version: (*version).to_string(),
            },
            ("GET", ["versions", version, "id"]) => SchemaRoute::GetRefId {
                subject,
                version: (*version).to_string(),
            },
            ("PUT", ["compatibility"]) => SchemaRoute::SetCompatibility { subject },
            _ => return None,
        }
    };
    Some((instance.to_string(), route))
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SchemaQuery {
    org_id: Option<String>,
    version: Option<String>,
    deprecate_only: Option<bool>,
}

/// Strict query parse (same shape as `bus_rest::parse_query`): unknown or
/// duplicate keys are errors, values are URL-decoded. `version` and
/// `deprecate_only` exist only on DELETE.
fn parse_query(raw: &str, is_delete: bool) -> Result<SchemaQuery, &'static str> {
    let mut q = SchemaQuery::default();
    for piece in raw.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = piece.split_once('=').unwrap_or((piece, ""));
        let decoded = urlencoding::decode(v).map_err(|_| "invalid_query_encoding")?;
        match k {
            "org_id" => {
                if q.org_id.replace(decoded.into_owned()).is_some() {
                    return Err("duplicate_org_id");
                }
            }
            "version" if is_delete => {
                if q.version.replace(decoded.into_owned()).is_some() {
                    return Err("duplicate_version");
                }
            }
            "deprecate_only" if is_delete => {
                let value = match decoded.as_ref() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => return Err("invalid_deprecate_only"),
                };
                if q.deprecate_only.replace(value).is_some() {
                    return Err("duplicate_deprecate_only");
                }
            }
            _ => return Err("unknown_query_key"),
        }
    }
    Ok(q)
}

/// `"latest"` → `None`, a positive integer → `Some`. Versions start at 1.
fn parse_version(raw: &str) -> Result<Option<u32>, String> {
    if raw == "latest" {
        return Ok(None);
    }
    match raw.parse::<u32>() {
        Ok(v) if v >= 1 => Ok(Some(v)),
        _ => Err(format!(
            "version must be 'latest' or a positive integer, got '{raw}'"
        )),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterBody {
    schema_type: String,
    schema_text: String,
    #[serde(default)]
    compatibility: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CompatibilityBody {
    compatibility: String,
}

/// Everything the audit row needs, filled in as the request is understood. A
/// request refused early carries only what was known by then.
#[derive(Default)]
struct AuditFacts {
    org_id: Option<String>,
    key_uid: Option<String>,
    deprecate_only: bool,
    reason: Option<String>,
    outcome: Option<serde_json::Value>,
}

/// Router entry point: resolves the database and hands off to `handle`.
pub async fn handle_request(
    req: Request<hyper::body::Incoming>,
    router: Arc<Router>,
    instance: String,
    route: SchemaRoute,
) -> Result<Response<OpenAIBody>, hyper::Error> {
    let Some(db) = router.db.clone() else {
        return Ok(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            "database unavailable",
        ));
    };
    Ok(handle(req, db, &instance, route).await)
}

/// Serves one schema registry REST request and writes its audit row (always
/// for a write, only on refusal for a read). Generic over the body so tests
/// drive the exact production path with in-memory bodies.
pub async fn handle<B>(
    req: Request<B>,
    db: DbPool,
    instance: &str,
    route: SchemaRoute,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let peer_ip = req.extensions().get::<V1PeerIp>().map(|p| p.0.clone());
    let user_agent = req
        .headers()
        .get(hyper::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(256).collect::<String>());
    let mut facts = AuditFacts::default();
    let response = serve(req, &db, instance, &route, &mut facts).await;

    let status = response.status();
    let refused = matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
    if route.access() == SchemaAccess::Write || refused {
        audit(
            &db,
            &route,
            instance,
            status,
            &facts,
            peer_ip.as_deref(),
            user_agent.as_deref(),
        );
    }
    response
}

async fn serve<B>(
    req: Request<B>,
    db: &DbPool,
    instance: &str,
    route: &SchemaRoute,
    facts: &mut AuditFacts,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let key_uid = match req.extensions().get::<Principal>() {
        Some(Principal::ApiKey { uid }) => uid.clone(),
        Some(_) => {
            facts.reason = Some("principal_not_general_api_key".to_string());
            return error_response(
                StatusCode::FORBIDDEN,
                "permission_error",
                "the schema registry REST API accepts only a general API key with a \
                 bus_schema_registry scope",
            );
        }
        None => {
            facts.reason = Some("no_principal".to_string());
            return error_response(
                StatusCode::UNAUTHORIZED,
                "authentication_error",
                "missing API key",
            );
        }
    };
    facts.key_uid = Some(key_uid.clone());

    let is_delete = matches!(route, SchemaRoute::Delete { .. });
    let query = match parse_query(req.uri().query().unwrap_or(""), is_delete) {
        Ok(q) => q,
        Err(e) => {
            facts.reason = Some(e.to_string());
            return error_response(StatusCode::BAD_REQUEST, "invalid_request_error", e);
        }
    };
    facts.deprecate_only = query.deprecate_only.unwrap_or(false);
    let org_id = match query.org_id.as_deref() {
        Some(o) if !o.is_empty() => o.to_string(),
        _ => {
            facts.reason = Some("missing_org_id".to_string());
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                "missing required query parameter 'org_id'",
            );
        }
    };
    facts.org_id = Some(org_id.clone());

    // Shape only - no DB read - so the scope check below runs on an id that
    // could name a real instance.
    if let Err(e) = BusInstanceId::parse(instance) {
        facts.reason = Some("invalid_instance_id".to_string());
        return error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            e.to_string(),
        );
    }

    let access = route.access();
    let scope_id = crate::sync::resource_id::composite_resource_id(&[instance, &org_id]);
    if !crate::auth::acl::check_v1_access(
        db,
        BUS_SCHEMA_REGISTRY_RESOURCE_TYPE,
        &scope_id,
        access.as_str(),
        &Principal::ApiKey {
            uid: key_uid.clone(),
        },
    ) {
        facts.reason = Some(format!("api_key_scope_denied:{}", access.as_str()));
        return error_response(
            StatusCode::FORBIDDEN,
            "permission_error",
            format!(
                "this API key may not {} schemas of this instance for organisation '{org_id}'",
                access.as_str()
            ),
        );
    }

    // Registry rows live in the platform DB, but they are only this node's to
    // serve while it runs the instance - the same availability rule, and the
    // same 404/503 answers, as the records REST.
    let (instance_id, svc) = match resolve_engine(db, Some(instance)) {
        Ok((id, svc)) => (id, svc),
        Err(resp) => {
            facts.reason = Some("instance_unavailable".to_string());
            return resp;
        }
    };

    let body = match route {
        SchemaRoute::Register { .. } | SchemaRoute::SetCompatibility { .. } => {
            match read_capped_body(req).await {
                Ok(bytes) => Some(bytes),
                Err(BodyError::TooLarge) => {
                    facts.reason = Some("body_too_large".to_string());
                    return error_response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "payload_too_large",
                        format!(
                            "request body exceeds the {MAX_SCHEMA_REGISTER_BODY_BYTES}-byte limit"
                        ),
                    );
                }
                Err(BodyError::Unreadable(message)) => {
                    facts.reason = Some("body_unreadable".to_string());
                    return error_response(
                        StatusCode::BAD_REQUEST,
                        "invalid_request_error",
                        format!("failed to read request body: {message}"),
                    );
                }
            }
        }
        _ => None,
    };

    let ctx = RegistryCall {
        db: db.clone(),
        bus_ctx: crate::bus::BusCallContext {
            instance_id: instance_id.clone(),
            org_id: org_id.clone(),
            actor: Some(key_uid.clone()),
            actor_kind: crate::auth::actor::ActorKind::ApiKey,
            correlation_id: None,
            origin: "v1.bus.schema.rest".to_string(),
        },
        svc,
        instance_id: instance_id.as_str().to_string(),
        org_id,
        created_by: format!("api_key:{key_uid}"),
    };
    match run_route(ctx, route, body, &query).await {
        Ok((status, json, outcome)) => {
            facts.outcome = outcome;
            json_response(status, serde_json::to_vec(&json).unwrap_or_default())
        }
        Err(RouteError::BadRequest(message)) => {
            facts.reason = Some(message.clone());
            error_response(StatusCode::BAD_REQUEST, "invalid_request_error", message)
        }
        Err(RouteError::Registry(e)) => {
            facts.reason = Some(e.to_string());
            map_bus_error(&e)
        }
        Err(RouteError::Internal(message)) => {
            facts.reason = Some(message.clone());
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
        }
    }
}

pub(crate) enum BodyError {
    TooLarge,
    Unreadable(String),
}

/// `read_body_capped` at the schema registry's own cap.
async fn read_capped_body<B>(req: Request<B>) -> Result<Bytes, BodyError>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    read_body_capped(req, MAX_SCHEMA_REGISTER_BODY_BYTES).await
}

/// Refuses an over-cap body twice: from `Content-Length` before a byte is
/// read, and - for a body that declared no length or a false one - while
/// collecting, via `Limited`, which stops at the cap instead of buffering an
/// unbounded stream and measuring it afterwards.
pub(crate) async fn read_body_capped<B>(req: Request<B>, cap: usize) -> Result<Bytes, BodyError>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let declared = req
        .headers()
        .get(hyper::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|len| len > cap as u64) {
        return Err(BodyError::TooLarge);
    }
    match Limited::new(req.into_body(), cap).collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(e) if e.is::<http_body_util::LengthLimitError>() => Err(BodyError::TooLarge),
        Err(e) => Err(BodyError::Unreadable(e.to_string())),
    }
}

struct RegistryCall {
    db: DbPool,
    svc: Arc<crate::bus::BusService>,
    bus_ctx: crate::bus::BusCallContext,
    instance_id: String,
    org_id: String,
    created_by: String,
}

enum RouteError {
    BadRequest(String),
    Registry(BusServiceError),
    Internal(String),
}

impl From<BusServiceError> for RouteError {
    fn from(e: BusServiceError) -> Self {
        Self::Registry(e)
    }
}

type RouteOk = (StatusCode, serde_json::Value, Option<serde_json::Value>);

fn parse_json<T: serde::de::DeserializeOwned>(body: Option<Bytes>) -> Result<T, RouteError> {
    serde_json::from_slice(body.as_deref().unwrap_or_default())
        .map_err(|e| RouteError::BadRequest(format!("invalid JSON body: {e}")))
}

fn parse_compatibility(raw: &str) -> Result<Compatibility, RouteError> {
    Compatibility::parse(raw).ok_or_else(|| {
        RouteError::BadRequest(
            "compatibility must be one of none|backward|forward|full".to_string(),
        )
    })
}

/// Runs the registry call on the blocking pool (SQLite I/O) and shapes the
/// JSON answer. The third element is the audit summary of a successful write.
async fn run_route(
    call: RegistryCall,
    route: &SchemaRoute,
    body: Option<Bytes>,
    query: &SchemaQuery,
) -> Result<RouteOk, RouteError> {
    // Everything request-derived is validated here, before the blocking hop,
    // so a malformed request never occupies a blocking thread.
    enum Op {
        ListSubjects,
        ListVersions(String),
        Get(String, Option<u32>, bool),
        Register(String, SchemaType, String, Option<Compatibility>),
        SetCompatibility(String, Compatibility),
        Delete(String, Option<u32>, bool),
    }
    let op = match route {
        SchemaRoute::ListSubjects => Op::ListSubjects,
        SchemaRoute::ListVersions { subject } => Op::ListVersions(subject.clone()),
        SchemaRoute::GetVersion { subject, version } => Op::Get(
            subject.clone(),
            parse_version(version).map_err(RouteError::BadRequest)?,
            false,
        ),
        SchemaRoute::GetRefId { subject, version } => Op::Get(
            subject.clone(),
            parse_version(version).map_err(RouteError::BadRequest)?,
            true,
        ),
        SchemaRoute::Register { subject } => {
            let parsed: RegisterBody = parse_json(body)?;
            let kind = SchemaType::parse(&parsed.schema_type).ok_or_else(|| {
                RouteError::BadRequest(format!(
                    "schema_type must be one of {}",
                    SchemaType::accepted_list()
                ))
            })?;
            let compatibility = parsed
                .compatibility
                .as_deref()
                .map(parse_compatibility)
                .transpose()?;
            Op::Register(subject.clone(), kind, parsed.schema_text, compatibility)
        }
        SchemaRoute::SetCompatibility { subject } => {
            let parsed: CompatibilityBody = parse_json(body)?;
            Op::SetCompatibility(subject.clone(), parse_compatibility(&parsed.compatibility)?)
        }
        SchemaRoute::Delete { subject } => {
            let version = match query.version.as_deref() {
                None => None,
                Some("latest") => {
                    return Err(RouteError::BadRequest(
                        "delete needs an explicit version number, not 'latest'".to_string(),
                    ))
                }
                Some(raw) => parse_version(raw).map_err(RouteError::BadRequest)?,
            };
            Op::Delete(
                subject.clone(),
                version,
                query.deprecate_only.unwrap_or(false),
            )
        }
    };

    let RegistryCall {
        db,
        svc,
        bus_ctx,
        instance_id,
        org_id,
        created_by,
    } = call;
    let joined = tokio::task::spawn_blocking(move || -> Result<RouteOk, RouteError> {
        let (db, inst, org) = (&db, instance_id.as_str(), org_id.as_str());
        // A refusal names only the topics the key may read; a key has no
        // topic-admin exemption.
        let known = |topic: &str| svc.topic_access(&bus_ctx, topic).0;
        Ok(match op {
            Op::ListSubjects => {
                let subjects: Vec<_> = registry::list_subjects(db, inst, org)?
                    .into_iter()
                    .map(|s| {
                        serde_json::json!({
                            "subject": s.subject,
                            "schema_type": s.schema_type.as_str(),
                            "compatibility": s.compatibility.as_str(),
                            "deprecated_at_ms": s.deprecated_at_ms,
                            "latest_version": s.latest_version,
                            "created_at_ms": s.created_at_ms,
                            "updated_at_ms": s.updated_at_ms,
                        })
                    })
                    .collect();
                (
                    StatusCode::OK,
                    serde_json::json!({ "subjects": subjects }),
                    None,
                )
            }
            Op::ListVersions(subject) => {
                let versions: Vec<_> = registry::list_versions(db, inst, org, &subject)?
                    .into_iter()
                    .map(|v| {
                        serde_json::json!({
                            "version": v.version,
                            "schema_ref_id": v.schema_ref_id,
                            "content_hash": v.content_hash,
                            "created_at_ms": v.created_at_ms,
                            "deprecated_at_ms": v.deprecated_at_ms,
                        })
                    })
                    .collect();
                (
                    StatusCode::OK,
                    serde_json::json!({ "subject": subject, "versions": versions }),
                    None,
                )
            }
            Op::Get(subject, version, id_only) => {
                // A key whose read rule restricts a topic checked with this
                // Avro/Protobuf/Thrift pattern gets the pattern through the
                // records it reads, not whole: the text names the fields the
                // rule hides. A key has no topic-admin exemption.
                if !id_only {
                    if let Some(topic) = svc
                        .topics_hiding_pattern_from(&bus_ctx, &subject)?
                        .into_iter()
                        .next()
                    {
                        return Err(BusServiceError::PermissionDenied {
                            action: "read_schema",
                            topic: if known(&topic) { topic } else { subject },
                        }
                        .into());
                    }
                }
                let (info, schema_text) = registry::get(db, inst, org, &subject, version)?;
                let json = if id_only {
                    serde_json::json!({
                        "subject": info.subject,
                        "version": info.version,
                        "schema_ref_id": info.schema_ref_id,
                    })
                } else {
                    serde_json::json!({
                        "subject": info.subject,
                        "version": info.version,
                        "schema_ref_id": info.schema_ref_id,
                        "content_hash": info.content_hash,
                        "created_at_ms": info.created_at_ms,
                        "schema_text": schema_text,
                    })
                };
                (StatusCode::OK, json, None)
            }
            Op::Register(subject, kind, text, compatibility) => {
                let out = registry::register(
                    db,
                    inst,
                    org,
                    &subject,
                    kind,
                    &text,
                    compatibility,
                    Some(&created_by),
                )
                .map_err(|e| e.naming_only(known))?;
                let summary = serde_json::json!({
                    "schema_type": kind.as_str(),
                    "version": out.version,
                    "deduplicated": out.deduplicated,
                });
                // 201 only when a version was actually created; an identical
                // re-registration answers with the version that already exists.
                let status = if out.deduplicated {
                    StatusCode::OK
                } else {
                    StatusCode::CREATED
                };
                (
                    status,
                    {
                        let mut body = serde_json::json!({
                            "subject": subject,
                            "version": out.version,
                            "schema_ref_id": out.schema_ref_id,
                            "deduplicated": out.deduplicated,
                        });
                        if !out.old_spelling_kept.shown.is_empty() {
                            body["old_spelling_kept"] = out.old_spelling_kept.shown.into();
                            body["old_spelling_kept_total"] = out.old_spelling_kept.total.into();
                        }
                        body
                    },
                    Some(summary),
                )
            }
            Op::SetCompatibility(subject, compatibility) => {
                registry::set_compatibility(db, inst, org, &subject, compatibility)?;
                (
                    StatusCode::OK,
                    serde_json::json!({
                        "subject": subject,
                        "compatibility": compatibility.as_str(),
                    }),
                    Some(serde_json::json!({ "compatibility": compatibility.as_str() })),
                )
            }
            Op::Delete(subject, version, deprecate_only) => {
                let removed = registry::delete(db, inst, org, &subject, version, deprecate_only)
                    .map_err(|e| e.naming_only(known))?;
                (
                    StatusCode::OK,
                    serde_json::json!({
                        "subject": subject,
                        "removed_versions": removed,
                        "deprecated": deprecate_only,
                    }),
                    Some(if deprecate_only {
                        serde_json::json!({ "version": version })
                    } else {
                        serde_json::json!({ "versions": removed })
                    }),
                )
            }
        })
    })
    .await;
    joined.map_err(|e| RouteError::Internal(format!("schema registry task failed: {e}")))?
}

fn audit(
    db: &DbPool,
    route: &SchemaRoute,
    instance: &str,
    status: StatusCode,
    facts: &AuditFacts,
    peer_ip: Option<&str>,
    user_agent: Option<&str>,
) {
    let (result, severity) = match status.as_u16() {
        200..=299 => ("ok", "info"),
        401 | 403 => ("denied", "warn"),
        400..=499 => ("rejected", "warn"),
        _ => ("error", "error"),
    };
    let risk_class = match route.access() {
        SchemaAccess::Write => "B",
        SchemaAccess::Read => "C",
    };
    let details = serde_json::json!({
        "surface": "v1.bus.schema.rest",
        "route": route.name(),
        "instance_id": instance,
        "auth": "api_key",
        "api_key_uid": facts.key_uid,
        "http_status": status.as_u16(),
        "reason": facts.reason,
        "outcome": facts.outcome,
        "user_agent": user_agent.unwrap_or_default(),
    })
    .to_string();
    if let Err(e) = crate::db::repository::log_audit_full(
        db,
        None,
        None,
        route.audit_action(facts.deprecate_only),
        Some("bus_schema_subject"),
        Some(route.subject().unwrap_or("*")),
        Some(&details),
        severity,
        risk_class,
        Some(result),
        facts.org_id.as_deref(),
        peer_ip,
        None,
    ) {
        tracing::warn!(error = %e, route = route.name(), "schema registry REST: audit write failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::bus_rest::test_support::start_test_instance;
    use crate::dispatch::state::AppState;
    use http_body_util::Full;

    const ORG: &str = "org-rest";

    // ---- path parsing ------------------------------------------------------

    // ---- handler fixtures --------------------------------------------------

    struct Fixture {
        state: Arc<AppState>,
        _dir: tempfile::TempDir,
        instance: BusInstanceId,
        _svc: Arc<crate::bus::BusService>,
    }

    fn fixture(suffix: &str) -> Fixture {
        let state = AppState::for_test();
        let (dir, instance, svc) = start_test_instance(&state, suffix);
        Fixture {
            state,
            _dir: dir,
            instance,
            _svc: svc,
        }
    }

    impl Fixture {
        fn db(&self) -> DbPool {
            self.state.db.clone()
        }

        /// A general key with exactly `actions` on this instance + `org`.
        fn key(&self, org: &str, actions: &[&str]) -> String {
            let scope_id =
                crate::sync::resource_id::composite_resource_id(&[self.instance.as_str(), org]);
            let scopes: Vec<(String, String, String)> = actions
                .iter()
                .map(|a| {
                    (
                        BUS_SCHEMA_REGISTRY_RESOURCE_TYPE.to_string(),
                        scope_id.clone(),
                        (*a).to_string(),
                    )
                })
                .collect();
            let (_id, uid) = crate::db::repository::create_api_key_with_scopes(
                &self.state.db,
                &format!("verifier-{}", uuid::Uuid::new_v4()),
                "sk-...test",
                "schema-producer",
                "general",
                None,
                60,
                &scopes,
                None,
                None,
            )
            .expect("create key");
            uid
        }

        fn path(&self, tail: &str) -> String {
            format!(
                "/v1/bus/instances/{}/schemas/subjects{tail}",
                self.instance.as_str()
            )
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// Sends one request through `handle` exactly as the router would, with
    /// `principal` in the extensions and `Content-Length` declared.
    fn send(
        fx: &Fixture,
        method: &str,
        path_and_query: &str,
        principal: Option<Principal>,
        body: &str,
    ) -> Response<OpenAIBody> {
        let path = path_and_query.split('?').next().unwrap();
        let (instance, route) =
            parse_bus_schema_route(method, path).expect("test path must be a schema route");
        let mut builder = Request::builder()
            .method(method)
            .uri(path_and_query)
            .header(hyper::header::CONTENT_LENGTH, body.len().to_string());
        if let Some(p) = principal {
            builder = builder.extension(p);
        }
        let req = builder
            .extension(V1PeerIp("203.0.113.9".to_string()))
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap();
        rt().block_on(handle(req, fx.db(), &instance, route))
    }

    fn api_key(uid: &str) -> Option<Principal> {
        Some(Principal::ApiKey {
            uid: uid.to_string(),
        })
    }

    // ---- auth matrix -------------------------------------------------------

    #[test]
    fn scope_is_bound_to_instance_and_org() {
        let fx = fixture("cc000006");
        let other_org_key = fx.key("org-other", &["read", "write"]);
        let resp = send(
            &fx,
            "GET",
            &format!("{}?org_id={ORG}", fx.path("")),
            api_key(&other_org_key),
            "",
        );
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // A key for this org on ANOTHER instance id never reaches this one,
        // and an unknown instance is not revealed to it.
        let resp = send(
            &fx,
            "GET",
            &format!("/v1/bus/instances/tentabus-deadbeef/schemas/subjects?org_id={ORG}"),
            api_key(&fx.key(ORG, &["read"])),
            "",
        );
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn deny_row_overrides_allow() {
        let fx = fixture("cc000007");
        let uid = fx.key(ORG, &["read"]);
        let scope_id =
            crate::sync::resource_id::composite_resource_id(&[fx.instance.as_str(), ORG]);
        crate::db::repository::resource_permissions::set_with_action(
            &fx.state.db,
            BUS_SCHEMA_REGISTRY_RESOURCE_TYPE,
            &scope_id,
            "api_key",
            &uid,
            "read",
            "deny",
        )
        .unwrap();
        let resp = send(
            &fx,
            "GET",
            &format!("{}?org_id={ORG}", fx.path("")),
            api_key(&uid),
            "",
        );
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // ---- instance availability --------------------------------------------

    // ---- body cap ------------------------------------------------------------

    // ---- full round trip ---------------------------------------------------

    // ---- issuing the scope from the dashboard (binary protocol) -------------
}
