// ===== File: api/flow_service.rs - a published flow as a REST service with an address of its own =====
//
// `POST /v1/flows/{name}` gives the flow a JSON document and answers with its
// result; `GET /v1/flows/{name}/openapi.json` describes the service. `name` is
// the one the flow is published under and the run is that of
// `/v1/chat/completions` with this name, so a key needs the same right and the
// same limits and records apply. The declaration in the flow
// (`FlowRestService`) adds the address and the check of the data.

use hyper::body::Bytes;
use hyper::header::{HeaderValue, CONTENT_DISPOSITION, CONTENT_TYPE};
use hyper::{Request, Response, StatusCode};
use serde_json::{json, Value};

use super::bus_rest::{error_response, json_response};
use super::bus_schema_rest::{read_body_capped, BodyError};
use super::openai::server::{
    core_error_to_response, v1_actor, v1_authorize_public, OpenAIBody, MAX_JSON_BODY_BYTES,
};
use crate::auth::acl::{Principal, UserContext};
use crate::bus::schema_registry::{CompiledSchema, SchemaError, SchemaType};
use crate::db::models::DbFlow;
use crate::db::repository;
use crate::flow_engine::blob_store::BlobRef;
use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::types::{FlowDefinition, FlowRestService};
use crate::routing::Router;
use crate::services::catalog::CatalogEntryKind;

const PATH: &str = "/v1/flows/";
const DESCRIPTION: &str = "/openapi.json";

#[derive(Debug, PartialEq, Eq)]
pub enum FlowRoute {
    Run(String),
    Describe(String),
}

/// What a request under `/v1/flows/` asks for, `None` for any other request.
pub fn flow_route(method: &str, path: &str) -> Option<FlowRoute> {
    let rest = path.strip_prefix(PATH)?;
    let (route, name): (fn(String) -> FlowRoute, _) = match (method, rest.strip_suffix(DESCRIPTION))
    {
        ("GET", Some(name)) => (FlowRoute::Describe, name),
        ("POST", None) => (FlowRoute::Run, rest),
        _ => return None,
    };
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some(route(urlencoding::decode(name).ok()?.into_owned()))
}

/// Why a declaration cannot be saved.
pub fn check(service: &FlowRestService) -> Result<(), SchemaError> {
    compile(service).map(|_| ())
}

fn compile(service: &FlowRestService) -> Result<Option<CompiledSchema>, SchemaError> {
    let schema = service.input_schema.as_ref();
    schema
        .map(|schema| SchemaType::JsonSchema.ops().compile(&schema.to_string()))
        .transpose()
}

pub async fn handle<B>(req: Request<B>, router: &Router, route: FlowRoute) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (FlowRoute::Run(name) | FlowRoute::Describe(name)) = &route;
    let principal = req.extensions().get::<Principal>().cloned();
    let Some((flow, service)) = offered(router, principal.as_ref(), name) else {
        // The same for a flow that does not exist, one that is no service and
        // one the key may not use: which of them it is, is not theirs to know.
        return error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "there is no such service, or this API key has no right to it",
        );
    };
    if matches!(route, FlowRoute::Describe(_)) {
        let description = describe(name, &flow, service);
        return json_response(StatusCode::OK, description.to_string().into_bytes());
    }
    let user = req.extensions().get::<UserContext>().cloned();
    let actor = v1_actor(&req);
    let input = match read_input(req, &service).await {
        Ok(input) => input,
        Err(refusal) => return refusal,
    };
    match router.route_flow_service(name, input, user, actor).await {
        Ok(result) => answer(router, result).await,
        Err(error) => core_error_to_response(&error),
    }
}

/// The flow published as `name`, if it is a service this caller may use.
fn offered(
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

/// The result of the flow: a document as it is, a text under `text`, a file as
/// its bytes.
async fn answer(router: &Router, result: FlowValue) -> Response<OpenAIBody> {
    let document = match result {
        FlowValue::Empty => {
            let mut response = json_response(StatusCode::NO_CONTENT, Vec::new());
            response.headers_mut().remove(CONTENT_TYPE);
            return response;
        }
        FlowValue::Json(document) => document,
        FlowValue::Text(text) => json!({ "text": text }),
        FlowValue::Embedding(vector) => json!(vector),
        FlowValue::Audio { blob_ref, mime, .. }
        | FlowValue::Image { blob_ref, mime, .. }
        | FlowValue::Video { blob_ref, mime, .. } => {
            return file(router, &blob_ref, &mime, None).await
        }
        FlowValue::Other {
            blob_ref,
            mime,
            filename,
        } => return file(router, &blob_ref, &mime, filename).await,
    };
    json_response(StatusCode::OK, document.to_string().into_bytes())
}

async fn file(
    router: &Router,
    blob: &BlobRef,
    mime: &str,
    name: Option<String>,
) -> Response<OpenAIBody> {
    let bytes = match router.flow_dispatcher() {
        Some(flows) => flows.blobs().get(blob).await,
        None => Err(anyhow::anyhow!("no flow engine")),
    };
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::error!("the file a flow service made could not be read: {error:#}");
            return core_error_to_response(&error);
        }
    };
    let mut response = json_response(StatusCode::OK, bytes);
    let name = name.map_or(String::new(), |name| {
        format!("; filename*=UTF-8''{}", urlencoding::encode(&name))
    });
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(mime).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    // Never shown in place: the file would run as a page of this server.
    if let Ok(value) = HeaderValue::from_str(&format!("attachment{name}")) {
        headers.insert(CONTENT_DISPOSITION, value);
    }
    response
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
        "paths": {path: {"post": {
            "operationId": "run",
            "summary": flow.name,
            "requestBody": {
                "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Input"}}}
            },
            "responses": {
                "200": {
                    "description": "The result of the flow: a JSON document as the flow made it, \
                        a text as {\"text\": \"...\"}, a file as its bytes.",
                    "content": {"application/json": {"schema": {}}}
                },
                "204": {"description": "The flow ended without a result."},
                "400": failure("The body is not JSON or does not match the description of the data. The flow did not run."),
                "401": failure("The API key is missing or not valid."),
                "404": failure("There is no such service, or the API key has no right to it."),
                "413": failure("The body is too large."),
                "429": failure("Too many requests; repeat after the time in Retry-After."),
                "500": failure("The flow did not complete."),
                "503": failure("The server is busy; repeat after the time in Retry-After."),
                "504": failure("The flow took too long.")
            }
        }}},
        "components": {
            "securitySchemes": {"apiKey": {"type": "http", "scheme": "bearer"}},
            "schemas": {
                "Input": input,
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
mod tests {
    use http_body_util::{BodyExt, Full};

    use super::*;
    use crate::db::models::FlowParams;
    use crate::processes::runtime::test_support::Fixture;
    use crate::services::mesh_registry::MeshServicesRegistry;

    const KEY: &str = "key-of-the-lab";

    /// Publishes a flow that gives back what it got; `service` is its declaration.
    fn publish(fixture: &Fixture, name: &str, service: Option<Value>) {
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

    fn grant(fixture: &Fixture, name: &str) {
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

    fn runs(fixture: &Fixture) -> i64 {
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
        let response = answer(&fixture.router, result).await;
        assert_eq!(response.headers()[CONTENT_TYPE], "text/html");
        assert_eq!(
            response.headers()[CONTENT_DISPOSITION],
            "attachment; filename*=UTF-8''wynik%20%C4%85.html"
        );
    }

    #[test]
    fn only_the_two_addresses_of_a_service_are_taken() {
        let run = |name: &str| Some(FlowRoute::Run(name.into()));
        assert_eq!(flow_route("POST", "/v1/flows/a"), run("a"));
        assert_eq!(flow_route("POST", "/v1/flows/a%2Fb"), run("a/b"));
        assert_eq!(
            flow_route("GET", "/v1/flows/a/openapi.json"),
            Some(FlowRoute::Describe("a".into()))
        );
        for (method, path) in [
            ("GET", "/v1/flows/a"),
            ("POST", "/v1/flows/a/openapi.json"),
            ("POST", "/v1/flows/"),
            ("POST", "/v1/flows/a/b"),
            ("GET", "/v1/flows//openapi.json"),
            ("POST", "/v1/flow/a"),
        ] {
            assert_eq!(flow_route(method, path), None, "{method} {path}");
        }
    }
}
