// ===== File: api/flow_service.rs - a published flow as a REST service with an address of its own =====
//
// `POST /v1/flows/{name}` gives the flow a JSON document and answers with its
// result; `GET /v1/flows/{name}/openapi.json` describes the service. `name` is
// the one the flow is published under and the run is that of
// `/v1/chat/completions` with this name, so a key needs the same right and the
// same limits and records apply. The declaration in the flow
// (`FlowRestService`) adds the address and the check of the data. What takes too
// long to wait for is sent as a job, to `/v1/flows/{name}/jobs` (`flow_jobs.rs`).
// A declaration with `soap` is also a SOAP service at `/v1/flows/{name}/soap`
// (`soap_service.rs`).

use std::sync::Arc;

use anyhow::Context;
use hyper::body::Bytes;
use hyper::header::{HeaderValue, CONTENT_DISPOSITION, CONTENT_TYPE};
use hyper::{Request, Response, StatusCode};
use serde_json::{json, Value};
use tentaflow_soap::service::Entry;

use super::bus_rest::{error_response, json_response};
use super::bus_schema_rest::{read_body_capped, BodyError};
use super::flow_jobs::{self, Ask, Jobs, Order, Work};
use super::openai::server::{
    core_error_to_response, v1_actor, v1_authorize_public, OpenAIBody, MAX_JSON_BODY_BYTES,
};
use super::soap_service::SignInByMessage;
use crate::auth::acl::{Principal, UserContext};
use crate::bus::schema_registry::{CompiledSchema, SchemaError, SchemaType};
use crate::db::models::DbFlow;
use crate::db::repository;
use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::types::{FlowDefinition, FlowRestService};
use crate::routing::Router;
use crate::services::catalog::CatalogEntryKind;

pub(super) const PATH: &str = "/v1/flows/";

/// A request under `/v1/flows/`: the service, and what is asked of it.
#[derive(Debug, PartialEq, Eq)]
pub struct FlowRoute {
    name: String,
    what: What,
}

#[derive(Debug, PartialEq, Eq)]
enum What {
    Run,
    Describe,
    Send,
    /// A SOAP question.
    Soap,
    /// The WSDL of the SOAP service.
    Wsdl,
    /// The number of a job.
    Job(String, Ask),
}

impl FlowRoute {
    /// A SOAP question, which may bring its login inside the message.
    pub(super) fn is_soap_question(&self) -> bool {
        self.what == What::Soap
    }
}

/// What a request under `/v1/flows/` asks for, `None` for any other request.
pub fn flow_route(method: &str, path: &str) -> Option<FlowRoute> {
    let parts: Vec<&str> = path.strip_prefix(PATH)?.split('/').collect();
    let what = match (method, &parts[1..]) {
        ("POST", []) => What::Run,
        ("GET", ["openapi.json"]) => What::Describe,
        ("POST", ["jobs"]) => What::Send,
        ("POST", ["soap"]) => What::Soap,
        ("GET", ["soap"]) => What::Wsdl,
        ("GET", ["jobs", id]) => What::Job(id.to_string(), Ask::State),
        ("GET", ["jobs", id, "result"]) => What::Job(id.to_string(), Ask::Result),
        ("DELETE", ["jobs", id]) => What::Job(id.to_string(), Ask::Stop),
        _ => return None,
    };
    let name = urlencoding::decode(parts[0]).ok()?.into_owned();
    (!name.is_empty()).then_some(FlowRoute { name, what })
}

/// Why a declaration cannot be saved.
pub fn check(service: &FlowRestService) -> Result<(), SchemaError> {
    compile(service)?;
    if let Some(output) = &service.output_schema {
        SchemaType::JsonSchema.ops().compile(&output.to_string())?;
    }
    if service.soap {
        super::soap_service::check(service).map_err(SchemaError::Invalid)?;
    }
    Ok(())
}

pub(super) fn compile(service: &FlowRestService) -> Result<Option<CompiledSchema>, SchemaError> {
    let schema = service.input_schema.as_ref();
    schema
        .map(|schema| SchemaType::JsonSchema.ops().compile(&schema.to_string()))
        .transpose()
}

pub async fn handle<B>(
    req: Request<B>,
    router: &Arc<Router>,
    route: FlowRoute,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    handle_with(flow_jobs::jobs(), req, router, route).await
}

async fn handle_with<B>(
    jobs: Option<&Arc<Jobs>>,
    req: Request<B>,
    router: &Arc<Router>,
    FlowRoute { name, what }: FlowRoute,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let principal = req.extensions().get::<Principal>().cloned();
    if what == What::Soap && principal.is_none() {
        // No API key: the gate let the question on to sign in by the login
        // inside it, before anything about the service is told.
        if let Some(entry) = req.extensions().get::<SignInByMessage>().cloned() {
            return super::soap_service::signed_in(req, router, &name, entry).await;
        }
    }
    let is_soap = matches!(what, What::Soap | What::Wsdl);
    let found =
        offered(router, principal.as_ref(), &name).filter(|(_, service)| service.soap || !is_soap);
    let Some((flow, service)) = found else {
        return not_offered();
    };
    // A job belongs to whoever sent it.
    let of_jobs = || {
        jobs.zip(principal.as_ref().map(flow_jobs::owner_of))
            .ok_or_else(|| {
                error_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "no_jobs",
                    "this server takes no jobs now",
                )
            })
    };
    let is_sent = match what {
        What::Describe => {
            let description = describe(&name, &flow, service);
            return json_response(StatusCode::OK, description.to_string().into_bytes());
        }
        What::Job(id, ask) => {
            return match of_jobs() {
                Ok((jobs, owner)) => flow_jobs::asked(jobs, &name, &owner, &id, &ask).await,
                Err(refusal) => refusal,
            }
        }
        What::Wsdl => return super::soap_service::wsdl(&req, router, &name, &flow, &service),
        What::Soap => {
            return super::soap_service::run(req, router, &name, &flow, &service, Entry::Outside)
                .await;
        }
        What::Send => true,
        What::Run => false,
    };
    let user = req.extensions().get::<UserContext>().cloned();
    let actor = v1_actor(&req);
    let input = match read_input(req, &service).await {
        Ok(input) => input,
        Err(refusal) => return refusal,
    };
    if is_sent {
        return match of_jobs() {
            Ok((jobs, owner)) => {
                let work = Work::Service { name, user, actor };
                let order = Order { work, owner, input };
                flow_jobs::send(jobs, router, order)
            }
            Err(refusal) => refusal,
        };
    }
    let result = match router.route_flow_service(&name, input, user, actor).await {
        Ok(result) => made(router, result).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(made) => made.respond(),
        Err(error) => core_error_to_response(&error),
    }
}

/// The same for a flow that does not exist, one that is no service and one
/// the key may not use: which of them it is, is not theirs to know.
pub(super) fn not_offered() -> Response<OpenAIBody> {
    error_response(
        StatusCode::NOT_FOUND,
        "not_found",
        "there is no such service, or this API key has no right to it",
    )
}

/// The flow published as `name`, if it is a service this caller may use.
pub(super) fn offered(
    router: &Router,
    principal: Option<&Principal>,
    name: &str,
) -> Option<(DbFlow, FlowRestService)> {
    v1_authorize_public(router, principal, name).ok()?;
    // The right was given for what the catalogue shows under the name, which
    // may also be a model or an alias.
    let is_flow = router
        .catalog_snapshot()
        .advertised_entries()
        .any(|entry| entry.id == name && matches!(entry.kind, CatalogEntryKind::Flow { .. }));
    if !is_flow {
        return None;
    }
    let flow = repository::get_flow_by_published_model_name(router.db.as_ref()?, name)
        .inspect_err(|error| tracing::warn!("a flow service could not be read: {error:#}"))
        .ok()??;
    let definition: FlowDefinition = serde_json::from_str(&flow.flow_json).ok()?;
    Some((flow, definition.rest_service?))
}

/// The document of the request, once it passed the check of the service.
async fn read_input<B>(
    req: Request<B>,
    service: &FlowRestService,
) -> Result<Value, Response<OpenAIBody>>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let refuse =
        |code: &str, message: String| Err(error_response(StatusCode::BAD_REQUEST, code, message));
    let body = match read_body_capped(req, MAX_JSON_BODY_BYTES as usize).await {
        // A service that needs no data may be called with nothing.
        Ok(body) if body.is_empty() => Bytes::from_static(b"null"),
        Ok(body) => body,
        Err(BodyError::TooLarge) => {
            return Err(error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request_too_large",
                format!("the limit for this address is {MAX_JSON_BODY_BYTES} bytes"),
            ))
        }
        Err(BodyError::Unreadable(_)) => {
            return refuse(
                "invalid_request",
                "the request body could not be read".into(),
            )
        }
    };
    let input: Value = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(error) => return refuse("invalid_json", format!("the body is not JSON: {error}")),
    };
    let checked = compile(service).and_then(|schema| match schema {
        Some(schema) => SchemaType::JsonSchema.ops().validate(&schema, &body),
        None => Ok(()),
    });
    match checked {
        Ok(()) => Ok(input),
        Err(SchemaError::Invalid(reason) | SchemaError::Incompatible(reason)) => {
            // Saving refuses such a schema; one from another server may still
            // arrive, and then nothing can be checked.
            tracing::warn!("the data description of a flow service cannot be used: {reason}");
            Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "service_misconfigured",
                "the data description of this service cannot be used; its author has to correct it",
            ))
        }
        Err(refused) => refuse("invalid_input", refused.to_string()),
    }
}

/// The result of a flow the way a caller gets it: a document as it is, a text
/// under `text`, a file as its bytes.
#[derive(Debug, Default)]
pub struct Made {
    /// `None`: the flow ended without a result.
    pub mime: Option<String>,
    /// Set for a file, empty for one without a name.
    pub name: Option<String>,
    pub bytes: Vec<u8>,
}

impl Made {
    pub fn nothing() -> Self {
        Self::default()
    }

    fn document(document: &Value) -> Self {
        Self {
            mime: Some("application/json".into()),
            name: None,
            bytes: document.to_string().into_bytes(),
        }
    }

    pub fn respond(self) -> Response<OpenAIBody> {
        let Some(mime) = self.mime else {
            let mut response = json_response(StatusCode::NO_CONTENT, Vec::new());
            response.headers_mut().remove(CONTENT_TYPE);
            return response;
        };
        let mut response = json_response(StatusCode::OK, self.bytes);
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_str(&mime)
                .unwrap_or(HeaderValue::from_static("application/octet-stream")),
        );
        // Never shown in place: the file would run as a page of this server.
        let disposition = self.name.map(|name| match name.as_str() {
            "" => "attachment".to_string(),
            name => format!("attachment; filename*=UTF-8''{}", urlencoding::encode(name)),
        });
        if let Some(Ok(value)) = disposition.as_deref().map(HeaderValue::from_str) {
            headers.insert(CONTENT_DISPOSITION, value);
        }
        response
    }
}

pub async fn made(router: &Router, result: FlowValue) -> anyhow::Result<Made> {
    let (blob, mime, name) = match result {
        FlowValue::Empty => return Ok(Made::nothing()),
        FlowValue::Json(document) => return Ok(Made::document(&document)),
        FlowValue::Text(text) => return Ok(Made::document(&json!({ "text": text }))),
        FlowValue::Embedding(vector) => return Ok(Made::document(&json!(vector))),
        FlowValue::Audio { blob_ref, mime, .. }
        | FlowValue::Image { blob_ref, mime, .. }
        | FlowValue::Video { blob_ref, mime, .. } => (blob_ref, mime, None),
        FlowValue::Other {
            blob_ref,
            mime,
            filename,
        } => (blob_ref, mime, filename),
    };
    let flows = router
        .flow_dispatcher()
        .ok_or_else(|| anyhow::anyhow!("no flow engine"))?;
    let bytes = flows
        .blobs()
        .get(&blob)
        .await
        .context("the file a flow service made could not be read")?;
    Ok(Made {
        mime: Some(mime),
        name: Some(name.unwrap_or_default()),
        bytes,
    })
}

/// The OpenAPI document of one service.
fn describe(name: &str, flow: &DbFlow, service: FlowRestService) -> Value {
    let mut input = service.input_schema.unwrap_or_else(|| json!({}));
    rebase(&mut input);
    let failure = |text: &str| {
        json!({
            "description": text,
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}
        })
    };
    let input_body = json!({
        "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Input"}}}
    });
    let job = |text: &str| {
        json!({
            "description": text,
            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Job"}}}
        })
    };
    let result = json!({
        "description": "The result of the flow: a JSON document as the flow made it, \
            a text as {\"text\": \"...\"}, a file as its bytes.",
        "content": {"application/json": {"schema": {}}}
    });
    let nothing = json!({"description": "The flow ended without a result."});
    let no_data = failure(
        "The body is not JSON or does not match the description of the data. The flow did not run.",
    );
    let no_key = failure("The API key is missing or not valid.");
    let no_service = failure("There is no such service, or the API key has no right to it.");
    let no_job = failure("There is no such job, or it was sent with another API key.");
    let too_large = failure("The body is too large.");
    let id = json!([{
        "name": "id", "in": "path", "required": true, "schema": {"type": "string"}
    }]);
    let path = format!("{PATH}{}", urlencoding::encode(name));
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": flow.name,
            "description": flow.description.as_deref().unwrap_or_default(),
            "version": flow.version.to_string()
        },
        "servers": [{"url": "/"}],
        "security": [{"apiKey": []}],
        "paths": {
            path.as_str(): {"post": {
                "operationId": "run",
                "summary": flow.name,
                "requestBody": input_body,
                "responses": {
                    "200": result,
                    "204": nothing,
                    "400": no_data,
                    "401": no_key,
                    "404": no_service,
                    "413": too_large,
                    "429": failure("Too many requests; repeat after the time in Retry-After."),
                    "500": failure("The flow did not complete."),
                    "503": failure("The server is busy; repeat after the time in Retry-After."),
                    "504": failure("The flow took too long.")
                }
            }},
            format!("{path}/jobs"): {"post": {
                "operationId": "send",
                "summary": "Send the same data as a job and collect the result later",
                "requestBody": input_body,
                "responses": {
                    "202": job("The job was taken. Its address is in Location."),
                    "400": no_data,
                    "401": no_key,
                    "404": no_service,
                    "413": too_large,
                    "503": failure("Too many jobs wait; repeat after the time in Retry-After.")
                }
            }},
            format!("{path}/jobs/{{id}}"): {
                "parameters": id,
                "get": {
                    "operationId": "state",
                    "summary": "The state of a job",
                    "responses": {"200": job("The job."), "401": no_key, "404": no_job}
                },
                "delete": {
                    "operationId": "stop",
                    "summary": "Stop a job, or delete one that has ended",
                    "responses": {
                        "204": {"description": "The job was stopped or deleted."},
                        "401": no_key,
                        "404": no_job
                    }
                }
            },
            format!("{path}/jobs/{{id}}/result"): {
                "parameters": id,
                "get": {
                    "operationId": "result",
                    "summary": "The result of a job, kept for 7 days",
                    "responses": {
                        "200": result,
                        "204": nothing,
                        "401": no_key,
                        "404": no_job,
                        "409": failure("The job has not ended yet (not_ready), did not succeed, or was stopped.")
                    }
                }
            }
        },
        "components": {
            "securitySchemes": {"apiKey": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "Input": input,
                "Job": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "state": {
                            "type": "string",
                            "enum": ["waiting", "running", "done", "failed", "cancelled"]
                        },
                        "created_at": {"type": "string", "format": "date-time"},
                        "started_at": {"type": ["string", "null"], "format": "date-time"},
                        "ended_at": {"type": ["string", "null"], "format": "date-time"},
                        "error": {
                            "type": ["object", "null"],
                            "properties": {
                                "code": {"type": "string"},
                                "message": {"type": "string"}
                            }
                        },
                        "status_url": {"type": "string"},
                        "result_url": {"type": "string"}
                    }
                },
                "Error": {
                    "type": "object",
                    "properties": {"error": {
                        "type": "object",
                        "properties": {
                            "type": {"type": "string"},
                            "message": {"type": "string"},
                            "code": {"type": "string"}
                        }
                    }}
                }
            }
        }
    })
}

/// A schema refers to its own parts from its root, which in the document is no
/// longer the root.
fn rebase(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            if let Some(Value::String(target)) = fields.get_mut("$ref") {
                if let Some(part) = target.strip_prefix("#/") {
                    *target = format!("#/components/schemas/Input/{part}");
                }
            }
            fields.values_mut().for_each(rebase);
        }
        Value::Array(items) => items.iter_mut().for_each(rebase),
        _ => {}
    }
}

#[cfg(test)]
pub(super) mod tests {
    use http_body_util::{BodyExt, Full};

    use super::*;
    use crate::db::models::FlowParams;
    use crate::processes::runtime::test_support::Fixture;
    use crate::services::mesh_registry::MeshServicesRegistry;

    pub(in crate::api) const KEY: &str = "key-of-the-lab";

    /// Publishes a flow that gives back what it got; `service` is its declaration.
    pub(in crate::api) fn publish(fixture: &Fixture, name: &str, service: Option<Value>) {
        let mut graph = json!({
            "nodes": [
                {"id": "t", "type": "trigger", "config": {}},
                {"id": "r", "type": "flow_result", "config": {}}
            ],
            "edges": [{"from": "t", "to": "r", "from_port": "text", "to_port": "in"}]
        });
        if let Some(service) = service {
            graph["rest_service"] = service;
        }
        repository::create_flow(
            &fixture.db,
            &FlowParams {
                name: "Rejestracja próbki",
                description: Some("Przyjmuje próbkę."),
                is_default: false,
                service_type: None,
                flow_json: &graph.to_string(),
                status: "active",
                published_model_name: Some(name),
                actor_user_id: Some(&fixture.owner.user_id),
            },
        )
        .unwrap();
        fixture
            .router
            .catalog_provider()
            .rebuild(&MeshServicesRegistry::new(), &fixture.db)
            .unwrap();
    }

    pub(in crate::api) fn grant(fixture: &Fixture, name: &str) {
        repository::resource_permissions::set(&fixture.db, "flow", name, "api_key", KEY, "allow")
            .unwrap();
    }

    async fn ask(
        fixture: &Fixture,
        method: &str,
        path: &str,
        body: &str,
    ) -> (StatusCode, Option<String>, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap();
        request
            .extensions_mut()
            .insert(Principal::ApiKey { uid: KEY.into() });
        let route = flow_route(method, path).expect("an address of a flow service");
        let response = handle(request, &fixture.router, route).await;
        let status = response.status();
        let mime = response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| value.to_str().unwrap().to_string());
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, mime, String::from_utf8(body.to_vec()).unwrap())
    }

    pub(in crate::api) fn runs(fixture: &Fixture) -> i64 {
        let conn = fixture.db.read().unwrap();
        conn.query_row("SELECT COUNT(*) FROM flow_executions", [], |row| row.get(0))
            .unwrap()
    }

    /// Whoever holds a key without the right must not learn what services exist.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_key_without_the_right_gets_the_same_answer_as_for_no_service() {
        let fixture = Fixture::new();
        publish(&fixture, "probka", Some(json!({})));
        publish(&fixture, "sam-model", None);
        grant(&fixture, "sam-model");
        let unknown = ask(&fixture, "POST", "/v1/flows/nie-ma", "{}").await;
        assert_eq!(unknown.0, StatusCode::NOT_FOUND);
        for path in ["/v1/flows/probka", "/v1/flows/sam-model"] {
            assert_eq!(ask(&fixture, "POST", path, "{}").await, unknown, "{path}");
            let described = format!("{path}/openapi.json");
            assert_eq!(ask(&fixture, "GET", &described, "").await, unknown);
        }
        assert_eq!(runs(&fixture), 0);

        grant(&fixture, "probka");
        let (status, _, body) = ask(&fixture, "POST", "/v1/flows/probka", r#"{"nr":7}"#).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, r#"{"nr":7}"#));
        assert_eq!(runs(&fixture), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn data_that_does_not_match_stops_before_the_flow() {
        let fixture = Fixture::new();
        let schema = json!({
            "type": "object", "required": ["nr"],
            "properties": {"nr": {"$ref": "#/$defs/numer"}},
            "$defs": {"numer": {"type": "integer", "minimum": 1}}
        });
        publish(
            &fixture,
            "próbka/nowa",
            Some(json!({ "input_schema": schema })),
        );
        grant(&fixture, "próbka/nowa");
        let path = "/v1/flows/pr%C3%B3bka%2Fnowa";
        for (body, code, named) in [
            ("{", "invalid_json", ""),
            ("", "invalid_input", ""),
            ("{}", "invalid_input", "nr"),
            (r#"{"nr":"tajna wartość"}"#, "invalid_input", "nr"),
        ] {
            let (status, _, answer) = ask(&fixture, "POST", path, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(answer.contains(code) && answer.contains(named), "{answer}");
            assert!(!answer.contains("tajna"), "{answer}");
        }
        assert_eq!(runs(&fixture), 0);
        assert_eq!(
            ask(&fixture, "POST", path, r#"{"nr":7}"#).await.0,
            StatusCode::OK
        );

        let (status, _, document) = ask(&fixture, "GET", &format!("{path}/openapi.json"), "").await;
        let document: Value = serde_json::from_str(&document).unwrap();
        assert_eq!(status, StatusCode::OK);
        assert!(document["paths"][path]["post"].is_object(), "{document}");
        let input = &document["components"]["schemas"]["Input"];
        assert_eq!(
            input["properties"]["nr"]["$ref"],
            "#/components/schemas/Input/$defs/numer"
        );
        assert_eq!(input["$defs"]["numer"]["minimum"], 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_answer_follows_the_kind_of_the_result() {
        let fixture = Fixture::new();
        publish(&fixture, "echo", Some(json!({})));
        grant(&fixture, "echo");
        for (sent, status, answer) in [
            (r#"[1,"a"]"#, StatusCode::OK, r#"[1,"a"]"#),
            (r#""zażółć""#, StatusCode::OK, r#"{"text":"zażółć"}"#),
            ("", StatusCode::NO_CONTENT, ""),
        ] {
            let got = ask(&fixture, "POST", "/v1/flows/echo", sent).await;
            assert_eq!((got.0, got.2.as_str()), (status, answer));
        }
        let blobs = fixture.router.flow_dispatcher().unwrap().blobs();
        let blob_ref = blobs.put(b"<b>x</b>".to_vec(), "text/html").await.unwrap();
        let result = FlowValue::Other {
            blob_ref,
            mime: "text/html".into(),
            filename: Some("wynik ą.html".into()),
        };
        let response = made(&fixture.router, result).await.unwrap().respond();
        assert_eq!(response.headers()[CONTENT_TYPE], "text/html");
        assert_eq!(
            response.headers()[CONTENT_DISPOSITION],
            "attachment; filename*=UTF-8''wynik%20%C4%85.html"
        );
    }

    /// Sends a request as `key` to the jobs of `jobs`.
    async fn ask_jobs(
        (fixture, jobs): (&Fixture, &Arc<Jobs>),
        key: &str,
        method: &str,
        path: &str,
        body: &str,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap();
        request
            .extensions_mut()
            .insert(Principal::ApiKey { uid: key.into() });
        let route = flow_route(method, path).expect("an address of a flow service");
        let response = handle_with(Some(jobs), request, &fixture.router, route).await;
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_is_sent_followed_and_collected_by_whoever_sent_it() {
        let fixture = Fixture::new();
        let dir = tempfile::tempdir().unwrap();
        let jobs = flow_jobs::tests::jobs_in(dir.path(), 1);
        let here = (&fixture, &jobs);
        let schema = json!({ "type": "object", "required": ["nr"] });
        publish(&fixture, "opis", Some(json!({ "input_schema": schema })));
        let sent = "/v1/flows/opis/jobs";
        let (status, _) = ask_jobs(here, KEY, "POST", sent, r#"{"nr":7}"#).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        grant(&fixture, "opis");
        let (status, _) = ask_jobs(here, KEY, "POST", sent, "{}").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(runs(&fixture), 0);

        let (status, job) = ask_jobs(here, KEY, "POST", sent, r#"{"nr":7}"#).await;
        assert_eq!(
            (status, &job["state"]),
            (StatusCode::ACCEPTED, &json!("waiting"))
        );
        let at = job["status_url"].as_str().unwrap();
        let mut job = job.clone();
        for _ in 0..200 {
            job = ask_jobs(here, KEY, "GET", at, "").await.1;
            if job["state"] == "done" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(job["state"], "done", "{job}");
        assert!(
            job["ended_at"].is_string() && job["error"].is_null(),
            "{job}"
        );
        let result = job["result_url"].as_str().unwrap();
        assert_eq!(
            ask_jobs(here, KEY, "GET", result, "").await,
            (StatusCode::OK, json!({ "nr": 7 }))
        );

        repository::resource_permissions::set(
            &fixture.db,
            "flow",
            "opis",
            "api_key",
            "another-key",
            "allow",
        )
        .unwrap();
        let (status, answer) = ask_jobs(here, "another-key", "GET", result, "").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(answer["error"]["type"], "job_not_found");

        assert_eq!(
            ask_jobs(here, KEY, "DELETE", at, "").await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            ask_jobs(here, KEY, "GET", at, "").await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_job_that_waits_can_be_stopped() {
        let fixture = Fixture::new();
        let dir = tempfile::tempdir().unwrap();
        // Nothing is ever worked on.
        let jobs = flow_jobs::tests::jobs_in(dir.path(), 0);
        let here = (&fixture, &jobs);
        publish(&fixture, "echo", Some(json!({})));
        grant(&fixture, "echo");
        let (_, job) = ask_jobs(here, KEY, "POST", "/v1/flows/echo/jobs", "1").await;
        let at = job["status_url"].as_str().unwrap();
        let result = job["result_url"].as_str().unwrap();
        let code = |answer: (StatusCode, Value)| (answer.0, answer.1["error"]["type"].clone());
        assert_eq!(
            code(ask_jobs(here, KEY, "GET", result, "").await),
            (StatusCode::CONFLICT, json!("not_ready"))
        );
        ask_jobs(here, KEY, "DELETE", at, "").await;
        assert_eq!(
            ask_jobs(here, KEY, "GET", at, "").await.1["state"],
            "cancelled"
        );
        assert_eq!(
            code(ask_jobs(here, KEY, "GET", result, "").await),
            (StatusCode::CONFLICT, json!("cancelled"))
        );
        assert_eq!(runs(&fixture), 0);
    }

    #[test]
    fn only_the_addresses_of_a_service_are_taken() {
        let route = |name: &str, what| {
            Some(FlowRoute {
                name: name.into(),
                what,
            })
        };
        let job = |ask| route("a", What::Job("7".into(), ask));
        for (method, path, taken) in [
            ("POST", "/v1/flows/a", route("a", What::Run)),
            ("POST", "/v1/flows/a%2Fb", route("a/b", What::Run)),
            (
                "GET",
                "/v1/flows/a/openapi.json",
                route("a", What::Describe),
            ),
            ("POST", "/v1/flows/a/jobs", route("a", What::Send)),
            ("POST", "/v1/flows/a/soap", route("a", What::Soap)),
            ("GET", "/v1/flows/a/soap", route("a", What::Wsdl)),
            ("GET", "/v1/flows/a/jobs/7", job(Ask::State)),
            ("GET", "/v1/flows/a/jobs/7/result", job(Ask::Result)),
            ("DELETE", "/v1/flows/a/jobs/7", job(Ask::Stop)),
            ("GET", "/v1/flows/a", None),
            ("POST", "/v1/flows/a/openapi.json", None),
            ("POST", "/v1/flows/", None),
            ("POST", "/v1/flows/a/b", None),
            ("GET", "/v1/flows//openapi.json", None),
            ("GET", "/v1/flows/a/jobs", None),
            ("POST", "/v1/flow/a", None),
        ] {
            assert_eq!(flow_route(method, path), taken, "{method} {path}");
        }
    }
}
