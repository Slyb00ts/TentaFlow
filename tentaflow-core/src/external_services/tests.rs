// ===== File: external_services/tests.rs - calls, logins, rights and waits against a stand-in foreign system =====

use std::sync::Arc;
use std::time::Duration;

use reqwest::header::HeaderMap;
use reqwest::Method;
use serde_json::{json, Value};
use tentaflow_protocol::environment::NodeEnvironment;
use tentaflow_protocol::ExternalServiceLogin;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::client::{join, Answer, Call, CallError, Fault};
use super::openapi::OperationsError;
use super::testing::{add, allow, consent, form, over, released, services, withdraw, ORG};
use super::waits::CALLBACK_PATH;
use super::{ExternalServices, OpenError, SaveError};
use crate::auth::acl::Principal;
use crate::db::{self, models::FlowParams, repository};
use crate::flow_engine::dispatcher::{FlowActor, FlowDispatcher, FlowOrigin, FlowRequestMeta};
use crate::flow_engine::envelope::{FlowEnvelope, FlowExecutionOutcome, FlowValue};
use crate::flow_engine::node_adapters::data_protection::Release;
use crate::flow_engine::step_trial::{self, Command};
use crate::routing::Router;
use crate::services::environment::set_node_environment;

async fn call(
    services: &ExternalServices,
    service_id: &str,
    method: Method,
    path: &str,
) -> Result<Answer, CallError> {
    let service = services.load(ORG, service_id).expect("service");
    let url = join(&service.form.base_url, path, &[]).expect("address");
    let call = Call {
        method,
        url,
        headers: HeaderMap::new(),
        body: None,
        timeout: Duration::from_secs(5),
    };
    services.call(&service, &call).await
}

fn fault(result: Result<Answer, CallError>) -> Option<Fault> {
    result.err().map(|error| error.fault)
}

/// A server on this machine whose certificate comes from an authority of its
/// own; gives its port and that authority.
async fn https_server() -> (u16, String) {
    use rcgen::{BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, KeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let year = chrono::Datelike::year(&chrono::Utc::now());
    let valid = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let mut params = CertificateParams::new(names).unwrap();
        params.not_before = rcgen::date_time_ymd(year, 1, 1);
        params.not_after = rcgen::date_time_ymd(year + 1, 12, 31);
        params
    };
    let mut authority = valid(&[]);
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority_key = KeyPair::generate().unwrap();
    let authority_pem = authority.self_signed(&authority_key).unwrap().pem();
    let issuer = rcgen::Issuer::new(authority, authority_key);
    let mut server = valid(&["127.0.0.1"]);
    server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let key = KeyPair::generate().unwrap();
    let certificate = server.signed_by(&key, &issuer).unwrap();

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            if let Ok(mut stream) = acceptor.accept(socket).await {
                let _ = stream.read(&mut [0u8; 4096]).await;
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";
                let _ = stream.write_all(answer).await;
                let _ = stream.shutdown().await;
            }
        }
    });
    (port, authority_pem)
}

#[tokio::test]
async fn an_unknown_authority_is_named_as_the_reason_until_its_file_is_added() {
    let (port, authority) = https_server().await;
    let services = services();
    let mut unknown = form(&format!("https://127.0.0.1:{port}"));
    let id = add(&services, unknown.clone(), None, None);
    let refused = CallError {
        fault: Fault::Certificate,
        sent: false,
    };
    let answer = call(&services, &id, Method::GET, "").await;
    assert_eq!(answer.err(), Some(refused));

    unknown.name = "Own authority".into();
    unknown.ca_pem = authority;
    let id = add(&services, unknown, None, None);
    let answer = call(&services, &id, Method::GET, "").await.unwrap();
    assert_eq!(answer.status, 200);
}

#[tokio::test]
async fn an_internal_address_needs_the_consent_of_the_administrator() {
    let services = services();
    let mut outside = form("https://127.0.0.1:9");
    outside.internal_network = false;
    let id = add(&services, outside, None, None);
    assert_eq!(
        fault(call(&services, &id, Method::GET, "").await),
        Some(Fault::Address)
    );

    // With the consent the connection is tried; outside development this very
    // machine stays out of reach, by its address and by its name.
    let mut inside = form("https://localhost:9");
    inside.name = "Inside".into();
    let id = add(&services, inside, None, None);
    assert_eq!(
        fault(call(&services, &id, Method::GET, "").await),
        Some(Fault::Network)
    );
    set_node_environment(services.db(), NodeEnvironment::Prod).unwrap();
    assert_eq!(
        fault(call(&services, &id, Method::GET, "").await),
        Some(Fault::Address)
    );
}

#[tokio::test]
async fn a_redirect_is_followed_only_for_a_read_and_only_inside_the_service() {
    let (server, stranger) = (MockServer::start().await, MockServer::start().await);
    let to = |target: String| ResponseTemplate::new(302).insert_header("Location", target);
    for (from, target) in [
        ("/api/old", "/api/new".to_string()),
        ("/api/out", format!("{}/api/new", stranger.uri())),
        ("/api/up", "/secret".to_string()),
    ] {
        Mock::given(path(from))
            .respond_with(to(target))
            .mount(&server)
            .await;
    }
    Mock::given(path("/api/new"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&stranger)
        .await;
    let services = services();
    let id = add(
        &services,
        form(&format!("{}/api", server.uri())),
        None,
        None,
    );

    assert!(call(&services, &id, Method::GET, "/old").await.is_ok());
    assert_eq!(
        fault(call(&services, &id, Method::POST, "/old").await),
        Some(Fault::Redirect)
    );
    assert_eq!(
        fault(call(&services, &id, Method::GET, "/out").await),
        Some(Fault::Redirect)
    );
    assert_eq!(
        fault(call(&services, &id, Method::GET, "/up").await),
        Some(Fault::Redirect)
    );
}

#[tokio::test]
async fn an_answer_over_the_limit_is_refused() {
    let server = MockServer::start().await;
    for (at, size) in [("/fits", 1024), ("/large", 1025)] {
        Mock::given(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; size]))
            .mount(&server)
            .await;
    }
    let services = services();
    let limited = tentaflow_protocol::ExternalServiceForm {
        max_response_kib: 1,
        ..form(&server.uri())
    };
    let id = add(&services, limited, None, None);
    assert!(call(&services, &id, Method::GET, "/fits").await.is_ok());
    assert_eq!(
        fault(call(&services, &id, Method::GET, "/large").await),
        Some(Fault::TooLarge)
    );
}

#[tokio::test]
async fn a_token_is_reused_and_replaced_once_after_a_refusal() {
    let server = MockServer::start().await;
    let issued = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = issued.clone();
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=client_credentials"))
        .respond_with(move |_: &Request| {
            let number = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            ResponseTemplate::new(200).set_body_json(json!({
                "access_token": format!("token-number-{number}"), "token_type": "Bearer", "expires_in": 3600
            }))
        })
        .mount(&server)
        .await;
    Mock::given(path("/api/first"))
        .and(header("Authorization", "Bearer token-number-1"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(path("/api/second"))
        .and(header("Authorization", "Bearer token-number-2"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(path("/api/second"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(path("/api/never"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let services = services();
    let mut oauth = form(&format!("{}/api", server.uri()));
    oauth.login = ExternalServiceLogin::ClientCredentials {
        token_url: format!("{}/token", server.uri()),
        client_id: "tentaflow".into(),
        scope: String::new(),
        secret_in_form: false,
    };
    let id = add(&services, oauth, Some("client-secret-1"), None);
    let status =
        |result: Result<Answer, CallError>| result.map(|answer| answer.status.as_u16()).unwrap();
    let count = || issued.load(std::sync::atomic::Ordering::SeqCst);

    for _ in 0..2 {
        assert_eq!(
            status(call(&services, &id, Method::GET, "/first").await),
            200
        );
    }
    assert_eq!(count(), 1, "one token for both calls");
    assert_eq!(
        status(call(&services, &id, Method::GET, "/second").await),
        200
    );
    assert_eq!(count(), 2, "a refused token is replaced");
    assert_eq!(
        status(call(&services, &id, Method::GET, "/never").await),
        401
    );
    assert_eq!(count(), 3, "and only once for a call");
}

/// Token servers differ in how they say when a token ends; none of the ways may
/// stop the login.
#[tokio::test]
async fn an_odd_lifetime_of_a_token_does_not_stop_the_login() {
    for (lifetime, fetches) in [
        (json!(u64::MAX), 1),
        (json!("3599"), 1),
        (json!("0"), 2),
        (json!(3599.5), 1),
        (json!(-1), 1),
        (json!("soon"), 1),
        (Value::Null, 1),
    ] {
        let server = MockServer::start().await;
        Mock::given(path("/token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"access_token": "token-number-1", "expires_in": lifetime}),
                ),
            )
            .expect(fetches)
            .mount(&server)
            .await;
        Mock::given(path("/api"))
            .and(header("Authorization", "Bearer token-number-1"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let services = services();
        let mut oauth = form(&format!("{}/api", server.uri()));
        oauth.login = ExternalServiceLogin::ClientCredentials {
            token_url: format!("{}/token", server.uri()),
            client_id: "tentaflow".into(),
            scope: String::new(),
            secret_in_form: false,
        };
        let id = add(&services, oauth, Some("client-secret-1"), None);
        for _ in 0..2 {
            let answer = call(&services, &id, Method::GET, "").await;
            assert_eq!(fault(answer), None, "{lifetime}");
        }
        server.verify().await;
    }
}

/// A service that repeats the request would carry its password into the flow,
/// the preview and the log.
#[tokio::test]
async fn a_repeated_login_is_blanked_in_every_form_it_has() {
    let secret = r#"tajne "hasło" \ 1"#;
    let server = MockServer::start().await;
    Mock::given(path("/api"))
        .respond_with(move |request: &Request| {
            let sent = request.headers["authorization"].to_str().unwrap();
            ResponseTemplate::new(200).set_body_json(json!({
                "authorization": sent, "password": secret, "note": "ok"
            }))
        })
        .mount(&server)
        .await;
    let services = services();
    let mut login = form(&format!("{}/api", server.uri()));
    login.login = ExternalServiceLogin::Password {
        username: "szpital".into(),
    };
    let id = add(&services, login, Some(secret), None);
    let answer = call(&services, &id, Method::GET, "").await.unwrap();
    let body: Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(
        body,
        json!({"authorization": "Basic ***", "password": "***", "note": "ok"})
    );
}

#[test]
fn nobody_uses_a_service_before_it_is_granted() {
    let services = services();
    let person = |id: &str, role: &str| Principal::User {
        user_id: id.into(),
        role: role.into(),
    };
    let user =
        repository::create_user_account(services.db(), "anna", "x", "Anna", "a@example.test")
            .unwrap();
    let id = add(&services, form("https://lab.example.com"), None, None);
    let open = |principal: Option<Principal>| services.open(ORG, &id, principal.as_ref()).err();

    assert_eq!(open(None), Some(OpenError::Denied));
    assert_eq!(open(Some(person(&user, "user"))), Some(OpenError::Denied));
    assert_eq!(open(Some(person("root", "admin"))), None);
    allow(&services, &id, &[&user]);
    assert_eq!(open(Some(person(&user, "user"))), None);
    allow(&services, &id, &[]);
    assert_eq!(open(Some(person(&user, "user"))), Some(OpenError::Denied));
}

/// Whoever may edit a service must not be able to read its password by sending
/// it to a server of their own.
#[test]
fn a_stored_secret_is_neither_shown_nor_sent_to_another_address() {
    let services = services();
    let mut login = form("https://lab.example.com/api");
    login.login = ExternalServiceLogin::Password {
        username: "szpital".into(),
    };
    let id = add(&services, login.clone(), Some("tajne-haslo-1"), None);
    let detail = services.detail(ORG, &id).unwrap().unwrap();
    assert!(detail.secret_set);
    assert!(!format!("{detail:?}").contains("tajne-haslo-1"));
    let stored: i64 = services
        .db()
        .read()
        .unwrap()
        .query_row(
            "SELECT (SELECT COUNT(*) FROM audit_log WHERE details LIKE '%tajne-haslo-1%') \
             + (SELECT COUNT(*) FROM external_services WHERE config_json LIKE '%tajne-haslo-1%') \
             + (SELECT COUNT(*) FROM external_service_secrets WHERE encrypted_value LIKE '%tajne-haslo-1%')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, 0);

    let stamp = detail.updated_at_ms;
    let mut same_place = login.clone();
    same_place.base_url = "https://lab.example.com/v2".into();
    services
        .save(ORG, Some(&id), stamp, same_place, None, "admin")
        .expect("the same server");
    let stamp = services.detail(ORG, &id).unwrap().unwrap().updated_at_ms;
    login.base_url = "https://elsewhere.example.com".into();
    let refused = services
        .save(ORG, Some(&id), stamp, login, None, "admin")
        .unwrap_err();
    assert!(matches!(refused, SaveError::Form(error) if error.0 == "secret_needed"));
}

#[tokio::test]
async fn the_calls_of_a_service_come_from_its_description() {
    let (server, docs) = (MockServer::start().await, MockServer::start().await);
    let described = json!({"info": {"title": "Laboratorium"}, "servers": [{"url": "/api/v2"}],
        "paths": {"/wyniki/{id}": {"get": {"summary": "Pobierz wynik"}, "options": {}}}});
    for (at, host) in [("/opis.json", &server), ("/opis.json", &docs)] {
        Mock::given(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_json(&described))
            .mount(host)
            .await;
    }
    let services = services();
    let user =
        repository::create_user_account(services.db(), "anna", "x", "Anna", "a@example.test")
            .unwrap();
    let anna = Principal::User {
        user_id: user.clone(),
        role: "user".into(),
    };
    let described_at = |name: &str, openapi_url: String| {
        let mut service = form(&format!("{}/api", server.uri()));
        service.name = name.into();
        service.login = ExternalServiceLogin::HeaderKey {
            header: "X-Key".into(),
        };
        service.openapi_url = openapi_url;
        add(&services, service, Some("tajny-klucz-1"), Some(&user))
    };
    let ask = |id: String, file: Option<&str>| {
        let file = file.map(str::to_string);
        let (services, anna) = (&services, &anna);
        async move { services.operations(ORG, &id, anna, file).await }
    };

    let own = described_at("Own", format!("{}/opis.json?format=json", server.uri()));
    let (title, calls) = ask(own, None).await.unwrap();
    assert_eq!((title.as_str(), calls.len()), ("Laboratorium", 1));
    assert_eq!(
        (calls[0].method.as_str(), calls[0].path.as_str()),
        ("GET", "/v2/wyniki/{id}")
    );
    let foreign = described_at("Foreign", format!("{}/opis.json", docs.uri()));
    ask(foreign, None).await.unwrap();
    let keys = |requests: Option<Vec<Request>>| {
        requests
            .unwrap()
            .iter()
            .filter(|request| request.headers.contains_key("X-Key"))
            .count()
    };
    assert_eq!(keys(server.received_requests().await), 1);
    assert_eq!(
        keys(docs.received_requests().await),
        0,
        "the key goes only to the service itself"
    );

    let bare = described_at("Bare", String::new());
    assert_eq!(
        ask(bare.clone(), None).await.unwrap_err(),
        OperationsError::Missing
    );
    let file = described.to_string();
    assert_eq!(ask(bare.clone(), Some(&file)).await.unwrap().1.len(), 1);
    assert_eq!(
        ask(bare.clone(), Some("nic")).await.unwrap_err(),
        OperationsError::Invalid
    );
    allow(&services, &bare, &[]);
    assert_eq!(
        ask(bare, Some(&file)).await.unwrap_err(),
        OperationsError::Denied
    );
    let gone = described_at("Gone", format!("{}/nie-ma", server.uri()));
    assert_eq!(ask(gone, None).await.unwrap_err(), OperationsError::Status);
}

// ----- the block in a flow -----

pub(super) struct Flows {
    router: Arc<Router>,
    pub services: Arc<ExternalServices>,
    pub author: String,
}

impl Flows {
    pub fn new() -> Self {
        let db = db::init(std::path::Path::new(":memory:")).unwrap();
        let author =
            repository::create_user_account(&db, "anna", "x", "Anna", "a@example.test").unwrap();
        let router = Arc::new(Router::new(Default::default(), Some(db.clone())).unwrap());
        let services = over(db);
        let flows = Self {
            router,
            services,
            author,
        };
        flows
            .dispatcher()
            .set_external_services(flows.services.clone());
        flows
    }

    fn dispatcher(&self) -> &Arc<FlowDispatcher> {
        self.router.flow_dispatcher().unwrap()
    }

    pub fn save(&self, name: &str, graph: Value) -> String {
        repository::create_flow(
            self.services.db(),
            &FlowParams {
                name,
                description: None,
                is_default: false,
                service_type: None,
                flow_json: &graph.to_string(),
                status: "active",
                published_model_name: None,
                actor_user_id: Some(&self.author),
            },
        )
        .unwrap()
    }

    pub async fn run(&self, flow_id: &str, message: Value) -> FlowExecutionOutcome {
        let initial = FlowEnvelope::with_payload(FlowValue::Json(message));
        self.run_with(flow_id.into(), initial).await.unwrap()
    }

    /// The error is a run data protection stopped.
    async fn run_with(
        &self,
        flow_id: String,
        initial: FlowEnvelope,
    ) -> Result<FlowExecutionOutcome, String> {
        self.dispatcher()
            .dispatch_by_flow_id(flow_id, initial, self.meta())
            .await
            .map_err(|error| format!("{error:?}"))
    }

    /// A run of the author.
    fn meta(&self) -> FlowRequestMeta {
        let mut meta = FlowRequestMeta::new(
            uuid::Uuid::new_v4().to_string(),
            FlowOrigin::Dashboard,
            FlowActor::user(&self.author),
        );
        meta.user_id = Some(self.author.clone());
        meta.user_role = Some("admin".into());
        meta.org_id = Some(ORG.into());
        meta
    }
}

/// A flow of one block. `error_branch` gives its second output an end of its own.
pub(super) fn flow_of(settings: Value, error_branch: bool) -> Value {
    let mut graph = json!({"nodes": [
        {"id": "t", "type": "trigger", "config": {}},
        {"id": "s", "type": "external_service", "config": settings},
        {"id": "r", "type": "flow_result", "config": {}}
    ], "edges": [
        {"from": "t", "to": "s", "from_port": "text", "to_port": "in"},
        {"from": "s", "to": "r", "from_port": "full", "to_port": "in"}
    ]});
    if error_branch {
        let add = |list: &mut Value, item: Value| list.as_array_mut().unwrap().push(item);
        add(
            &mut graph["nodes"],
            json!({"id": "e", "type": "flow_result", "config": {}}),
        );
        add(
            &mut graph["edges"],
            json!({"from": "s", "to": "e", "from_port": "error", "to_port": "in"}),
        );
    }
    graph
}

pub(super) fn answer(outcome: &FlowExecutionOutcome) -> Value {
    match &outcome.final_envelope.payload {
        FlowValue::Json(value) => value.clone(),
        other => panic!("not JSON: {other:?}"),
    }
}

#[tokio::test]
async fn a_call_is_filled_from_the_message_and_a_failure_has_its_own_way_out() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/patients/12%2F7/orders"))
        .and(wiremock::matchers::query_param("lang", "pl"))
        .and(header("X-Request-Id", "77"))
        .and(wiremock::matchers::body_json(
            json!({"patient": {"name": "Jan"}, "urgent": true}),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"order": 5})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/missing"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"why": "no such"})))
        .mount(&server)
        .await;
    let flows = Flows::new();
    let id = add(
        &flows.services,
        form(&server.uri()),
        None,
        Some(&flows.author),
    );

    let order = flows.save(
        "order",
        flow_of(
            json!({
                "service_id": id, "method": "POST", "path": "/patients/{id}/orders",
                "path_params": {"id": "payload.id"}, "query": {"lang": "'pl'"},
                "headers": {"X-Request-Id": "payload.request"}, "body_mode": "fields",
                "body_fields": {"patient.name": "payload.name", "urgent": "true"}
            }),
            false,
        ),
    );
    let done = flows
        .run(&order, json!({"id": "12/7", "request": 77, "name": "Jan"}))
        .await;
    assert_eq!(answer(&done), json!({"order": 5}));

    let missing = json!({"service_id": id, "path": "/missing"});
    let handled = flows
        .run(
            &flows.save("handled", flow_of(missing.clone(), true)),
            json!({}),
        )
        .await;
    assert_eq!(handled.error, None);
    let reason = answer(&handled);
    assert_eq!(
        (&reason["error"], &reason["status"]),
        (&json!("status"), &json!(404))
    );
    assert_eq!(reason["body"], json!({"why": "no such"}));
    let unhandled = flows
        .run(&flows.save("unhandled", flow_of(missing, false)), json!({}))
        .await;
    assert!(
        unhandled.error.unwrap().contains("404"),
        "without a branch the run fails and says why"
    );
}

/// The console writes this for a field the author lets a message go without.
const WARD: &str = "has(payload.oddzial) ? payload.oddzial : null";

#[tokio::test]
async fn a_field_a_message_may_go_without_is_left_out_of_the_call() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    let flows = Flows::new();
    let id = add(
        &flows.services,
        form(&server.uri()),
        None,
        Some(&flows.author),
    );
    let ask = |name: &str, skip_empty: Value| {
        let settings = json!({
            "service_id": id, "method": "POST", "path": "/patients", "query": {"w": WARD},
            "body_mode": "fields", "skip_empty": skip_empty,
            "body_fields": {"pesel": "payload.pesel", "miejsce.oddzial": WARD},
        });
        flows.save(name, flow_of(settings, false))
    };
    let skips = ask("skips", json!(["miejsce.oddzial"]));
    let clears = ask("clears", json!([]));
    let with = json!({"pesel": "1", "oddzial": "SOR"});
    for (flow, message) in [
        (&skips, with),
        (&skips, json!({"pesel": "1"})),
        (&clears, json!({"pesel": "1"})),
    ] {
        assert_eq!(flows.run(flow, message).await.error, None);
    }
    let requests = server.received_requests().await.unwrap();
    let sent: Vec<_> = requests
        .iter()
        .map(|request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            (request.url.query(), body)
        })
        .collect();
    let without = json!({"pesel": "1", "miejsce": {"oddzial": null}});
    assert_eq!(
        sent,
        [
            (
                Some("w=SOR"),
                json!({"pesel": "1", "miejsce": {"oddzial": "SOR"}})
            ),
            (None, json!({"pesel": "1"})),
            (None, without),
        ]
    );
}

#[tokio::test]
async fn the_right_to_the_service_is_checked_on_every_run() {
    let server = MockServer::start().await;
    Mock::given(path("/"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let flows = Flows::new();
    let id = add(
        &flows.services,
        form(&server.uri()),
        None,
        Some(&flows.author),
    );
    let flow = flows.save("read", flow_of(json!({"service_id": id}), true));
    assert_eq!(flows.run(&flow, json!({})).await.error, None);
    allow(&flows.services, &id, &[]);
    let refused = flows.run(&flow, json!({})).await.error.expect("refused");
    assert!(refused.contains("no permission"), "{refused}");
}

#[tokio::test]
async fn only_a_harmless_call_is_repeated() {
    let server = MockServer::start().await;
    let busy = || ResponseTemplate::new(503).insert_header("Retry-After", "0");
    for (at, verb, tries) in [
        ("/read", "GET", 3),
        ("/write", "POST", 1),
        ("/once", "POST", 3),
    ] {
        Mock::given(path(at))
            .and(method(verb))
            .respond_with(busy())
            .expect(tries)
            .mount(&server)
            .await;
    }
    let flows = Flows::new();
    let id = add(
        &flows.services,
        form(&server.uri()),
        None,
        Some(&flows.author),
    );
    for (name, extra) in [
        ("read", json!({"path": "/read"})),
        ("write", json!({"path": "/write", "method": "POST"})),
        (
            "once",
            json!({"path": "/once", "method": "POST", "headers": {"Idempotency-Key": "'k-1'"}}),
        ),
    ] {
        let mut settings = json!({"service_id": id, "retries": 2});
        settings
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let outcome = flows
            .run(&flows.save(name, flow_of(settings, false)), json!({}))
            .await;
        assert!(outcome.error.unwrap().contains("503"), "{name}");
    }
}

/// The author of a trial reads what every block was given and handed on, so a
/// login the service repeats must be blank there too.
#[tokio::test]
async fn a_trial_shows_the_answer_of_a_service_without_its_login() {
    const SECRET: &str = "tajne-haslo-7";
    let server = MockServer::start().await;
    Mock::given(path("/api"))
        .respond_with(|request: &Request| {
            let sent = request.headers["authorization"].to_str().unwrap();
            ResponseTemplate::new(200).set_body_json(json!({"sent": sent, "result": 84}))
        })
        .mount(&server)
        .await;
    let flows = Flows::new();
    let mut login = form(&server.uri());
    login.login = ExternalServiceLogin::Bearer;
    let id = add(&flows.services, login, Some(SECRET), Some(&flows.author));
    let graph = flow_of(json!({"service_id": id, "path": "/api"}), false);
    let flow_id = flows.save("trial", graph);
    let mut meta = flows.meta();
    let run_id = meta.request_id.clone();
    let (open, mut steps) = step_trial::open(&run_id, &flows.author, meta.cancel_token.clone());
    meta.trial = Some(open.trial.clone());
    step_trial::command(&run_id, &flows.author, Command::Finish).unwrap();
    let initial = FlowEnvelope::with_payload(FlowValue::Json(json!({})));
    let outcome = flows
        .dispatcher()
        .dispatch_by_flow_id(flow_id, initial, meta)
        .await
        .unwrap();
    assert_eq!(outcome.error, None);
    drop(open);
    let mut shown = String::new();
    while let Some(step) = steps.recv().await {
        shown.push_str(&format!("{step:?}"));
    }
    assert!(shown.contains("84") && shown.contains("Bearer ***"));
    assert!(!shown.contains(SECRET));
}

#[tokio::test]
async fn a_flow_asks_for_the_result_until_the_job_is_finished() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/jobs"))
        .respond_with(ResponseTemplate::new(202).set_body_json(json!({"job": {"id": "a 1"}})))
        .mount(&server)
        .await;
    Mock::given(path("/jobs/a%201"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"state": "running"})))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(path("/jobs/a%201"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"state": "DONE", "result": 8})),
        )
        .mount(&server)
        .await;
    let flows = Flows::new();
    let id = add(
        &flows.services,
        form(&server.uri()),
        None,
        Some(&flows.author),
    );
    let flow = flows.save("job", flow_of(json!({
        "service_id": id, "method": "POST", "path": "/jobs", "wait": "poll", "poll_every_secs": 1,
        "poll_path": "/jobs/{job.id}", "poll_field": "state", "poll_done": "done", "wait_limit_secs": 30
    }), false));
    assert_eq!(answer(&flows.run(&flow, json!({})).await)["result"], 8);
}

#[tokio::test]
async fn a_flow_takes_the_result_the_service_sends_back() {
    let server = MockServer::start().await;
    let flows = Flows::new();
    let services = flows.services.clone();
    // Answers before the call itself is answered: the fastest service there is.
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let address = body["reply_to"].as_str().unwrap();
            let token = address
                .strip_prefix("https://flow.example.com")
                .unwrap()
                .strip_prefix(CALLBACK_PATH)
                .unwrap();
            assert!(services
                .accept_callback(token, br#"{"result": 8}"#, "application/json")
                .unwrap());
            assert!(!services
                .accept_callback(token, br#"{"result": 9}"#, "application/json")
                .unwrap());
            ResponseTemplate::new(202)
        })
        .mount(&server)
        .await;
    let mut calls_back = form(&server.uri());
    calls_back.callback_base_url = "https://flow.example.com".into();
    let id = add(&flows.services, calls_back, None, Some(&flows.author));
    let flow = flows.save(
        "job",
        flow_of(
            json!({
                "service_id": id, "method": "POST", "body_mode": "fields", "wait": "callback",
                "body_fields": {"reply_to": "callback_url"}, "wait_limit_secs": 30
            }),
            false,
        ),
    );
    assert_eq!(
        answer(&flows.run(&flow, json!({})).await),
        json!({"result": 8})
    );
}

#[tokio::test]
async fn the_map_block_calls_the_service_for_every_item() {
    let server = MockServer::start().await;
    for number in 1..=3 {
        Mock::given(path(format!("/patients/{number}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"number": number})))
            .expect(1)
            .mount(&server)
            .await;
    }
    let flows = Flows::new();
    let id = add(
        &flows.services,
        form(&server.uri()),
        None,
        Some(&flows.author),
    );
    let one = flows.save(
        "one",
        flow_of(
            json!({
                "service_id": id, "path": "/patients/{id}", "path_params": {"id": "meta.item"}
            }),
            false,
        ),
    );
    let all = flows.save(
        "all",
        json!({"nodes": [
            {"id": "t", "type": "trigger", "config": {}},
            {"id": "m", "type": "map", "config": {"body_flow_id": one, "items": "payload.ids"}},
            {"id": "r", "type": "flow_result", "config": {}}
        ], "edges": [
            {"from": "t", "to": "m", "from_port": "text", "to_port": "in"},
            {"from": "m", "to": "r", "from_port": "full", "to_port": "in"}
        ]}),
    );
    let outcome = flows.run(&all, json!({"ids": [1, 2, 3]})).await;
    assert_eq!(outcome.error, None);
    assert_eq!(
        answer(&outcome),
        json!([{"number": 1}, {"number": 2}, {"number": 3}])
    );
}

// ----- anonymized content -----

#[tokio::test]
async fn anonymized_content_goes_only_to_the_service_and_address_it_was_approved_for() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let flows = Flows::new();
    let here = server.uri();
    let lab = add(&flows.services, form(&here), None, Some(&flows.author));
    let other = tentaflow_protocol::ExternalServiceForm {
        name: "Rejestr".into(),
        ..form(&here)
    };
    let other = add(&flows.services, other, None, Some(&flows.author));
    let settings = |id: &str| json!({"service_id": id, "method": "POST", "body_mode": "payload"});
    let to_lab = flows.save("lab", flow_of(settings(&lab), true));
    let to_other = flows.save("other", flow_of(settings(&other), true));
    let text = json!({"format": "text"});
    let before = "https://dawniej.example.test";
    consent(&flows.services, &lab, &here, text.clone());
    consent(&flows.services, &lab, before, text);

    let send = |flow: String, release| {
        let mut initial = FlowEnvelope::with_payload(FlowValue::Json(json!({"wynik": "ujemny"})));
        initial.releases.insert(release);
        flows.run_with(flow, initial)
    };
    let old = Release {
        revision: 0,
        ..released(&lab, &here)
    };
    for (flow, release, expected) in [
        // A consent for one service is none for another, though both lie at one address.
        (&to_other, released(&lab, &here), "release_target_mismatch"),
        (&to_other, released(&other, &here), "release_not_approved"),
        // The consent was given for the address the service had before.
        (&to_lab, released(&lab, before), "release_target_mismatch"),
        (&to_lab, old, "release_not_approved"),
    ] {
        let error = send(flow.clone(), release.clone())
            .await
            .expect_err("the run stops, also when its error branch is wired");
        assert!(error.contains(expected), "{release:?}: {error}");
    }
    withdraw(flows.services.db());
    let error = send(to_lab, released(&lab, &here)).await.unwrap_err();
    assert!(error.contains("release_not_approved"), "{error}");
}

/// Needs the local classifier for the content to leave. Without it the check
/// cannot be made, and then nothing may leave.
#[tokio::test]
async fn approved_content_leaves_checked_and_on_record() {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .mount(&server)
        .await;
    let flows = Flows::new();
    flows
        .services
        .db()
        .write()
        .unwrap()
        .execute(
            "INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
             SELECT ?1,?2,role_id,datetime('now'),'test' FROM roles WHERE name='org_viewer'",
            [ORG, &flows.author],
        )
        .unwrap();
    let here = server.uri();
    let id = add(&flows.services, form(&here), None, Some(&flows.author));
    consent(
        &flows.services,
        &id,
        &here,
        json!({"format": "json", "private_fields": ["/pacjent"], "public_fields": ["/stan"]}),
    );
    let graph = |extra: Value| {
        let mut settings = json!({"service_id": id, "method": "POST", "body_mode": "payload"});
        for (key, value) in extra.as_object().unwrap() {
            settings[key] = value.clone();
        }
        let mut graph = flow_of(settings, false);
        graph["nodes"].as_array_mut().unwrap().push(json!({
            "id": "p", "type": "data_protection", "config": {"mode": "anonymize",
            "profile": "external_service", "scope": id, "target": here, "purpose": "badania"}
        }));
        graph["edges"][0]["to"] = json!("p");
        graph["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"from": "p", "to": "s", "from_port": "full", "to_port": "in"}));
        graph
    };
    let send = |flow: String| {
        let message = json!({"pacjent": "Anna Kowalska", "stan": "przyjęty"});
        flows.run_with(flow, FlowEnvelope::with_payload(FlowValue::Json(message)))
    };
    let outcome = send(flows.save("sent", graph(json!({})))).await;
    let count = |sql: &str| -> i64 {
        let conn = flows.services.db().read().unwrap();
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    };
    const AUDITED: &str =
        "SELECT count(*) FROM audit_log WHERE action='external_service.send_anonymized'";
    if crate::compliance::privacy::installed_detector().is_none() {
        let error = outcome.unwrap_err();
        assert!(error.contains("inspection_unavailable"), "{error}");
        assert!(server.received_requests().await.unwrap().is_empty());
        assert_eq!(count(AUDITED), 0);
        return;
    }
    assert_eq!(outcome.unwrap().error, None);
    let requests = server.received_requests().await.unwrap();
    let body: Value = requests[0].body_json().unwrap();
    assert_eq!(body["stan"], json!("przyjęty"));
    assert_eq!(body["pacjent"], json!(tentaflow_privacy::MASK));
    assert_eq!(count(AUDITED), 1);
    assert_eq!(
        count("SELECT count(*) FROM ml_job_operations WHERE kind='external_service.anonymize'"),
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM data_assessments s JOIN data_assets a USING(org_id,asset_id)
             WHERE a.kind='external_service_input' AND a.name='Laboratorium'"
        ),
        1
    );

    // What a block in between put into the address or the body is caught here.
    for (extra, reason) in [
        (
            json!({"query": {"kto": "'jan.kowalski@example.test'"}}),
            "personal_data_in_address",
        ),
        (
            json!({"body_mode": "fields", "body_fields": {
                "pacjent": "payload.pacjent", "stan": "payload.stan", "uwagi": "'nowe'"}}),
            "schema_mismatch",
        ),
    ] {
        let flow = flows.save(reason, graph(extra));
        let error = send(flow).await.unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    assert_eq!(count(AUDITED), 1);
}
