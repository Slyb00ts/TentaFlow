// ===== File: api/soap_service.rs - a published flow as a SOAP service =====
//
// `POST /v1/flows/{name}/soap` takes a SOAP 1.1 or 1.2 question and answers
// with the result of the flow; `GET` of the same address (people write it with
// `?wsdl`) gives the WSDL. It is the REST service of the flow
// (`flow_service.rs`) in another dress: the same key, right, limits, records
// and check of the data, and the same run. The WSDL is made from the two
// descriptions in the declaration by `tentaflow_soap::service`; a login inside
// the message (WS-Security) is not taken, the key goes in `Authorization`.

use std::sync::Arc;

use hyper::body::Bytes;
use hyper::header::{HeaderValue, CONTENT_TYPE, HOST};
use hyper::{Request, Response, StatusCode};
use serde_json::{json, Value};
use tentaflow_soap::message::Version;
use tentaflow_soap::read::ReadError;
use tentaflow_soap::service::{Answer, Failure, Offer, OfferError, Refusal, Refused, Service};

use super::bus_rest::{error_response, json_response};
use super::bus_schema_rest::{read_body_capped, BodyError};
use super::flow_service::{compile, PATH};
use super::openai::server::{core_error_told, v1_actor, with_retry_after, OpenAIBody};
use crate::auth::acl::UserContext;
use crate::bus::schema_registry::{SchemaError, SchemaType};
use crate::db::models::DbFlow;
use crate::db::repository;
use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::types::FlowRestService;
use crate::routing::Router;

/// The largest question taken, the limit of a message of `tentaflow_soap`.
const MAX_BYTES: usize = tentaflow_soap::read::MESSAGE.bytes;

/// Why a declaration cannot be saved as a SOAP service.
pub(super) fn check(service: &FlowRestService) -> Result<(), String> {
    made(
        service,
        "check",
        "https://localhost/v1/flows/check/soap",
        "",
        "",
    )
    .map(|_| ())
    .map_err(|error| error.to_string())
}

/// What a SOAP service of a flow needs besides REST: both descriptions.
fn made(
    service: &FlowRestService,
    name: &str,
    address: &str,
    title: &str,
    doc: &str,
) -> Result<Service, OfferError> {
    let (Some(input), Some(output)) = (&service.input_schema, &service.output_schema) else {
        return Err(OfferError::NotFields(match service.input_schema {
            None => tentaflow_soap::service::Side::Input,
            Some(_) => tentaflow_soap::service::Side::Result,
        }));
    };
    Service::new(&Offer {
        name,
        title,
        doc,
        address,
        input,
        output,
    })
}

/// The service of a flow at the address this caller reaches it by.
fn of_flow<B>(
    req: &Request<B>,
    router: &Router,
    name: &str,
    flow: &DbFlow,
    service: &FlowRestService,
) -> Result<Service, Response<OpenAIBody>> {
    let address = address(router, req, name);
    let doc = flow.description.as_deref().unwrap_or_default();
    made(service, name, &address, &flow.name, doc).map_err(|error| {
        // Saving refuses such a declaration; one from another server may still
        // arrive, and then nothing can be offered.
        tracing::warn!(flow = %name, "a SOAP service cannot be described: {error}");
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "service_misconfigured",
            "the data description of this service cannot be used; its author has to correct it",
        )
    })
}

/// The address of the service: the one people sign in through, which other
/// systems reach, else the one in this very request.
fn address<B>(router: &Router, req: &Request<B>, name: &str) -> String {
    let usable = |base: &str| {
        url::Url::parse(base).is_ok_and(|url| {
            url.host_str().is_some_and(|host| host != "localhost")
                && url.path() == "/"
                && url.query().is_none()
        })
    };
    let configured = router
        .db
        .as_ref()
        .and_then(|db| {
            repository::get_setting(db, "oauth_redirect_base_url")
                .ok()
                .flatten()
        })
        .map(|base| base.trim().trim_end_matches('/').to_string())
        .filter(|base| usable(&format!("{base}/")));
    let asked = req
        .headers()
        .get(HOST)
        .and_then(|host| host.to_str().ok())
        .map(|host| format!("https://{}", host.trim()))
        .filter(|base| usable(&format!("{base}/")));
    let base = configured
        .or(asked)
        .unwrap_or_else(|| "https://localhost".to_string());
    format!("{base}{PATH}{}/soap", urlencoding::encode(name))
}

/// `GET /v1/flows/{name}/soap`: the WSDL.
pub(super) fn wsdl<B>(
    req: &Request<B>,
    router: &Router,
    name: &str,
    flow: &DbFlow,
    service: &FlowRestService,
) -> Response<OpenAIBody> {
    match of_flow(req, router, name, flow, service) {
        Ok(soap) => with_type(
            json_response(StatusCode::OK, soap.wsdl().as_bytes().to_vec()),
            "text/xml; charset=utf-8",
        ),
        Err(refusal) => refusal,
    }
}

/// `POST /v1/flows/{name}/soap`: a question, the run, the answer.
pub(super) async fn run<B>(
    req: Request<B>,
    router: &Arc<Router>,
    name: &str,
    flow: &DbFlow,
    service: &FlowRestService,
) -> Response<OpenAIBody>
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let soap = match of_flow(&req, router, name, flow, service) {
        Ok(soap) => soap,
        Err(refusal) => return refusal,
    };
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    let content_type = header(CONTENT_TYPE.as_str()).unwrap_or_default();
    let soap_action = header("soapaction");
    let user = req.extensions().get::<UserContext>().cloned();
    let actor = v1_actor(&req);
    let bytes = match read_body_capped(req, MAX_BYTES).await {
        Ok(bytes) => bytes,
        Err(error) => {
            let refusal = match error {
                BodyError::TooLarge => Refusal::Read(ReadError::TooLarge),
                BodyError::Unreadable(_) => Refusal::Read(ReadError::Malformed),
            };
            let version = if content_type
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("application/soap+xml")
            {
                Version::Soap12
            } else {
                Version::Soap11
            };
            let refused = Refused {
                version,
                message_id: None,
                refusal,
            };
            return respond(soap.refused(&refused), None);
        }
    };
    let asked = match soap.question(&content_type, soap_action.as_deref(), &bytes) {
        Ok(asked) => asked,
        Err(refused) => return respond(soap.refused(&refused), None),
    };
    // The same check of the data as over REST, before the flow runs.
    let checked = serde_json::to_vec(&asked.input)
        .map_err(|error| SchemaError::Violation(error.to_string()))
        .and_then(|document| {
            compile(service).and_then(|schema| match schema {
                Some(schema) => SchemaType::JsonSchema.ops().validate(&schema, &document),
                None => Ok(()),
            })
        });
    match checked {
        Ok(()) => {}
        Err(SchemaError::Invalid(reason) | SchemaError::Incompatible(reason)) => {
            let event = event();
            tracing::warn!(event = %event, flow = %name, "the data description of a SOAP service cannot be used: {reason}");
            let failure = Failure {
                about_request: false,
                reason: "the data description of this service cannot be used; its author has to correct it",
                event: Some(event.as_str()),
            };
            return respond(soap.failed(&asked, &failure), None);
        }
        Err(refused) => {
            let reason = format!("the data do not match the description of the service: {refused}");
            let failure = Failure {
                about_request: true,
                reason: &reason,
                event: None,
            };
            return respond(soap.failed(&asked, &failure), None);
        }
    }
    let result = router
        .route_flow_service(name, asked.input.clone(), user, actor)
        .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            let told = core_error_told(&error);
            let event = event();
            tracing::warn!(event = %event, flow = %name, "a SOAP service did not complete: {error:#}");
            let failure = Failure {
                about_request: told.status.is_client_error(),
                reason: &told.message,
                event: Some(event.as_str()),
            };
            return respond(soap.failed(&asked, &failure), told.retry_after_secs);
        }
    };
    let document = match result {
        FlowValue::Empty => Value::Null,
        FlowValue::Json(document) => document,
        FlowValue::Text(text) => json!({ "text": text }),
        other => {
            let event = event();
            tracing::warn!(event = %event, flow = %name, "a SOAP service made a {} result, which SOAP does not return", kind_of(&other));
            let failure = Failure {
                about_request: false,
                reason: "the flow made a file or a vector, which this SOAP service does not return",
                event: Some(event.as_str()),
            };
            return respond(soap.failed(&asked, &failure), None);
        }
    };
    match soap.answer(&asked, &document) {
        Ok(answer) => respond(answer, None),
        Err(error) => {
            let event = event();
            tracing::warn!(event = %event, flow = %name, "a SOAP service made a result that does not fit its description: {error}");
            let failure = Failure {
                about_request: false,
                reason: "the flow made a result that does not fit the description of the service",
                event: Some(event.as_str()),
            };
            respond(soap.failed(&asked, &failure), None)
        }
    }
}

fn kind_of(value: &FlowValue) -> &'static str {
    match value {
        FlowValue::Embedding(_) => "vector",
        FlowValue::Audio { .. } => "sound",
        FlowValue::Image { .. } => "picture",
        FlowValue::Video { .. } => "film",
        _ => "file",
    }
}

/// The number under which a failure is in the records; the asker gets only it.
fn event() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn respond(answer: Answer, retry_after: Option<u64>) -> Response<OpenAIBody> {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let response = with_type(
        json_response(status, answer.body.into_bytes()),
        &answer.content_type,
    );
    match retry_after {
        Some(secs) => with_retry_after(response, secs),
        None => response,
    }
}

fn with_type(mut response: Response<OpenAIBody>, mime: &str) -> Response<OpenAIBody> {
    if let Ok(value) = HeaderValue::from_str(mime) {
        response.headers_mut().insert(CONTENT_TYPE, value);
    }
    response
}

#[cfg(test)]
mod tests {
    use http_body_util::{BodyExt, Full};
    use tentaflow_soap::files::File;
    use tentaflow_soap::message::{self, Options, Question, Reply};
    use tentaflow_soap::wsdl::Description;

    use super::super::flow_service::tests::{grant, publish, runs, KEY};
    use super::super::flow_service::{check, flow_route, handle};
    use super::*;
    use crate::auth::acl::Principal;
    use crate::processes::runtime::test_support::Fixture;

    const HOST_NAME: &str = "tentaflow.szpital.example";

    fn declaration() -> Value {
        let fields = json!({
            "type": "object",
            "properties": {"pesel": {"type": "string", "minLength": 11}, "nr": {"type": "integer"}},
            "required": ["pesel"]
        });
        json!({"input_schema": fields, "output_schema": fields, "soap": true})
    }

    async fn ask(
        fixture: &Fixture,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StatusCode, String, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, HOST_NAME);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request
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
            .map_or(String::new(), |value| value.to_str().unwrap().to_string());
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, mime, String::from_utf8(body.to_vec()).unwrap())
    }

    /// The WSDL as another system reads it from the address of the service.
    async fn described(fixture: &Fixture, path: &str) -> Description {
        let (status, mime, wsdl) = ask(fixture, "GET", path, &[], "").await;
        assert_eq!(
            (status, mime.as_str()),
            (StatusCode::OK, "text/xml; charset=utf-8"),
            "{wsdl}"
        );
        let location = url::Url::parse(&format!("https://{HOST_NAME}{path}")).unwrap();
        Description::read(&[File {
            location,
            text: wsdl,
        }])
        .unwrap()
    }

    fn question(described: &Description, value: &Value) -> message::Request {
        let endpoint = described.endpoint("FlowSoap11").unwrap();
        let to = url::Url::parse(&endpoint.address).unwrap();
        let options = Options {
            to: &to,
            credentials: None,
            timestamp: false,
            message_id: Some("urn:uuid:pytanie-z-izby"),
            reply_to: None,
            now: chrono::Utc::now(),
        };
        let operation = endpoint.operation("Run").unwrap();
        message::request(&described.types, endpoint, operation, value, &options).unwrap()
    }

    async fn call(
        fixture: &Fixture,
        path: &str,
        request: &message::Request,
    ) -> (StatusCode, String) {
        let action = request.soap_action.clone().unwrap_or_default();
        let headers = [
            ("content-type", request.content_type.as_str()),
            ("soapaction", action.as_str()),
        ];
        let (status, _, body) = ask(fixture, "POST", path, &headers, &request.body).await;
        (status, body)
    }

    fn read(described: &Description, body: &str) -> Reply {
        let operation = described
            .endpoint("FlowSoap11")
            .unwrap()
            .operation("Run")
            .unwrap();
        message::reply(
            &described.types,
            operation,
            "text/xml; charset=utf-8",
            body.as_bytes(),
            Question::Known(Some("urn:uuid:pytanie-z-izby")),
            chrono::Utc::now(),
        )
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_flow_offered_over_soap_describes_itself_and_answers_a_question() {
        let fixture = Fixture::new();
        publish(&fixture, "przyjęcie", Some(declaration()));
        grant(&fixture, "przyjęcie");
        let path = "/v1/flows/przyj%C4%99cie/soap";
        let described = described(&fixture, path).await;
        let endpoint = described.endpoint("FlowSoap11").unwrap();
        assert_eq!(endpoint.address, format!("https://{HOST_NAME}{path}"));
        assert_eq!(
            endpoint.operation("Run").unwrap().doc,
            "Rejestracja próbki: Przyjmuje próbkę."
        );

        let value = json!({"pesel": "85010100000", "nr": 7});
        let (status, body) = call(&fixture, path, &question(&described, &value)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(read(&described, &body), Reply::Answer(value));
        assert!(
            body.contains("RelatesTo>urn:uuid:pytanie-z-izby<"),
            "{body}"
        );
        assert_eq!(runs(&fixture), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_soap_question_is_refused_where_a_rest_one_would_be_and_the_flow_does_not_run() {
        let fixture = Fixture::new();
        publish(&fixture, "tylko-rest", Some(json!({})));
        grant(&fixture, "tylko-rest");
        publish(&fixture, "bez-prawa", Some(declaration()));
        publish(&fixture, "przyjecie", Some(declaration()));
        grant(&fixture, "przyjecie");
        let unknown = ask(&fixture, "GET", "/v1/flows/nie-ma/soap", &[], "").await;
        assert_eq!(unknown.0, StatusCode::NOT_FOUND);
        for path in ["/v1/flows/tylko-rest/soap", "/v1/flows/bez-prawa/soap"] {
            assert_eq!(ask(&fixture, "GET", path, &[], "").await, unknown, "{path}");
            let posted = ask(
                &fixture,
                "POST",
                path,
                &[("content-type", "text/xml")],
                "<x/>",
            )
            .await;
            assert_eq!(posted.0, StatusCode::NOT_FOUND, "{path}");
        }

        let path = "/v1/flows/przyjecie/soap";
        let described = described(&fixture, path).await;
        // The description of the data is checked as over REST, also where the
        // WSDL cannot say it: a PESEL has 11 characters.
        let short = json!({"pesel": "8501", "nr": 7});
        let (status, body) = call(&fixture, path, &question(&described, &short)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let Reply::Fault(fault) = read(&described, &body) else {
            panic!("{body}")
        };
        assert!(
            fault.about_request && fault.reason.contains("pesel"),
            "{fault:?}"
        );
        assert!(!fault.reason.contains("8501"), "{fault:?}");

        let entity = "<?xml version=\"1.0\"?><!DOCTYPE x [<!ENTITY e SYSTEM \"file:///etc/passwd\">]>\
                      <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body>&e;</s:Body></s:Envelope>";
        let (status, _, body) = ask(
            &fixture,
            "POST",
            path,
            &[("content-type", "text/xml")],
            entity,
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            body.contains("<faultcode>soap:Client</faultcode>") && body.contains("DTD"),
            "{body}"
        );
        assert!(!body.contains("root:"), "{body}");
        assert_eq!(runs(&fixture), 0);
    }

    #[test]
    fn a_soap_service_needs_both_descriptions_and_names_xml_can_hold() {
        let declared = |value: Value| serde_json::from_value::<FlowRestService>(value).unwrap();
        let mut both = declaration();
        assert!(check(&declared(both.clone())).is_ok());
        both["output_schema"] = Value::Null;
        let refused = check(&declared(both)).unwrap_err().to_string();
        assert!(refused.contains("result"), "{refused}");
        let mut named = declaration();
        named["input_schema"]["properties"]["kod badania"] = json!({"type": "string"});
        let refused = check(&declared(named)).unwrap_err().to_string();
        assert!(refused.contains("kod badania"), "{refused}");
        // Without `soap` the same declaration is a REST service as before.
        let mut rest = declaration();
        rest["soap"] = json!(false);
        rest["input_schema"]["properties"]["kod badania"] = json!({"type": "string"});
        assert!(check(&declared(rest)).is_ok());
    }
}
