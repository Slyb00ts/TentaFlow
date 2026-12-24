// ===== File: external_services/soap_tests.rs - SOAP services from the first look at an address to a late answer =====
//
// The stand-in for a foreign server publishes the descriptions of the crate
// `tentaflow-soap`, which have the shape of ASP.NET and WCF ones.

use serde_json::{json, Value};
use tentaflow_protocol::{ExternalServiceDescription, ExternalServiceForm, ExternalServiceLogin};
use wiremock::matchers::{basic_auth, method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use super::load::{Access, Source};
use super::soap::tests::files;
use super::testing::{add, form, services, soap_form, ORG};
use super::tests::{answer, flow_of, Flows};
use super::waits::CALLBACK_PATH;
use super::{ExternalServices, SaveError};
use crate::db::repository::external_services as repo;
use crate::sync::core_capture::{load_core_write_capture, CoreWriteCapture};
use crate::sync::core_materializer::apply_core_operation;
use crate::sync::ledger::{
    ActionType, BaselineEpoch, HybridLogicalTimestamp, NodeEnvironment, OperationId, PartitionId,
    SyncOperation, SyncOperationBody,
};
use crate::sync::runtime::SqlWriteAction;

const LAB: &str = "wcf/service.wsdl";
const REGISTER: &str = "pacjenci.wsdl";
const LAB_NS: &str = "http://lab.example/badania";

// ----- reading a description -----

async fn load(
    services: &std::sync::Arc<ExternalServices>,
    source: Source,
    login: Option<(&str, &str)>,
) -> Result<ExternalServiceDescription, String> {
    let access = Access {
        service_id: None,
        internal_network: true,
        login: match login {
            Some((username, _)) => ExternalServiceLogin::Password {
                username: username.into(),
            },
            None => ExternalServiceLogin::None,
        },
        secret: login.map(|(_, secret)| secret.to_string()),
        ca_pem: String::new(),
    };
    let loaded = services.load_description(ORG, source, access).await;
    loaded.map_err(|error| error.to_string())
}

#[tokio::test]
async fn a_description_behind_a_login_is_read_with_all_its_files() {
    let server = MockServer::start().await;
    for file in files(LAB) {
        Mock::given(path(file.location.path().to_string()))
            .and(basic_auth("jan", "zmyslone"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(file.text, "text/xml"))
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let services = services();
    let address = || Source::Address(format!("{}/{LAB}", server.uri()));
    // The screen asks for a login only after this.
    assert_eq!(
        load(&services, address(), None).await.unwrap_err(),
        "external_service.load_fetch:login"
    );
    let found = load(&services, address(), Some(("jan", "zmyslone")))
        .await
        .unwrap();
    assert_eq!((found.kind.as_str(), found.operations), ("soap", 2));
    assert_eq!(found.base_url, "https://lab.example/Badania.svc");
    assert_eq!(found.url, format!("{}/{LAB}", server.uri()));
    let port = &found.ports[0];
    assert!(port.addressing && port.timestamp && !port.signature && !port.encryption);
    assert_eq!(
        (port.version.as_str(), port.password.as_str()),
        ("1.2", "text")
    );

    let mut service = soap_form(&services, &server.uri(), LAB);
    service.soap.as_mut().unwrap().description = found.soap_description;
    add(&services, service, None, None);
}

#[tokio::test]
async fn an_address_is_recognized_by_what_lies_there() {
    let server = MockServer::start().await;
    let register = files(REGISTER).remove(0).text;
    let at = |place: &'static str, kind: &'static str, body: String| {
        Mock::given(path(place))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, kind))
            .mount(&server)
    };
    Mock::given(path("/pacjenci.asmx"))
        .and(query_param("wsdl", ""))
        .respond_with(ResponseTemplate::new(200).set_body_raw(register, "text/xml"))
        .with_priority(1)
        .mount(&server)
        .await;
    at(
        "/pacjenci.asmx",
        "text/html",
        "<html><br>Pacjenci</html>".into(),
    )
    .await;
    at("/strona", "text/html", "<html><br>Witamy</html>".into()).await;
    let entity = "<!DOCTYPE a [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><a>&x;</a>";
    at("/encja", "text/xml", entity.into()).await;
    let open = json!({"openapi": "3.0.0", "info": {"title": "Laboratorium"},
        "servers": [{"url": "/api"}], "paths": {"/wyniki": {"get": {}}}});
    at("/openapi.json", "application/json", open.to_string()).await;
    let alone = files(LAB).remove(0).text;
    at("/sam.wsdl", "text/xml", alone).await;

    let services = services();
    let look = |place: &str| {
        let source = Source::Address(format!("{}{place}", server.uri()));
        let services = &services;
        async move { load(services, source, None).await }
    };
    // The address of the service itself: its description is one question away.
    let found = look("/pacjenci.asmx").await.unwrap();
    assert_eq!(found.kind, "soap");
    // Behind another server the service describes itself by a foreign name.
    assert_eq!(found.base_url, format!("{}/pacjenci.asmx", server.uri()));
    assert_eq!(found.ports.len(), 2);

    let found = look("/openapi.json").await.unwrap();
    assert_eq!((found.kind.as_str(), found.operations), ("rest", 1));
    assert_eq!(found.base_url, format!("{}/api", server.uri()));

    for (place, code) in [
        ("/strona", "load_unknown".to_string()),
        ("/nie-ma", "load_status:404".to_string()),
        ("/encja", format!("load_dtd:{}/encja", server.uri())),
        (
            "/sam.wsdl",
            format!("load_missing:{}/interface.wsdl", server.uri()),
        ),
    ] {
        assert_eq!(
            look(place).await.unwrap_err(),
            format!("external_service.{code}")
        );
    }
}

// ----- the service on other servers -----

fn captures(services: &ExternalServices) -> Vec<CoreWriteCapture> {
    let conn = services.db().read().unwrap();
    let mut statement = conn
        .prepare(
            "SELECT capture_id FROM __tentaflow_core_sync_captures \
             WHERE resource_type='core.external_service' ORDER BY rowid",
        )
        .unwrap();
    let ids: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    ids.iter()
        .map(|id| load_core_write_capture(&conn, id).unwrap().unwrap())
        .collect()
}

/// The write as it reaches another server.
fn operation_from(capture: &CoreWriteCapture) -> SyncOperation {
    SyncOperation {
        op_id: OperationId::from_hash([9; 32]),
        operation_hash: [9; 32],
        body: SyncOperationBody {
            org_id: capture.org_id.clone(),
            partition_id: PartitionId::new(format!("core/org/{}/services", capture.org_id))
                .unwrap(),
            node_seq: 1,
            addon_id: crate::sync::core_registry::CORE_SYNC_ADDON_ID.to_string(),
            resource_type: capture.resource_type.clone(),
            resource_id: capture.resource_id.clone(),
            table_name: capture.table_name.clone(),
            primary_key: capture.primary_key.clone(),
            action: match capture.action {
                SqlWriteAction::Insert => ActionType::Insert,
                SqlWriteAction::Update => ActionType::Update,
                SqlWriteAction::Delete => ActionType::Delete,
            },
            changed_fields: capture.changed_fields.clone(),
            before_hash: None,
            after_hash: None,
            actor_user_id: String::new(),
            actor_device_id: "peer".to_string(),
            actor_node_id: "peer".to_string(),
            hlc_timestamp: HybridLogicalTimestamp {
                wall_time_ms: capture.hlc.wall_time_ms,
                logical: capture.hlc.logical,
                node_id: "peer".to_string(),
            },
            epoch: BaselineEpoch::default(),
            environment: NodeEnvironment::default(),
            prev_node_hash: None,
            payload_hash: [0; 32],
            acl_snapshot_hash: [0; 32],
            policy_epoch: 0,
            encryption_info: None,
        },
        signature: Vec::new(),
    }
}

#[test]
fn a_service_reaches_another_server_with_its_files_and_takes_them_away_with_it() {
    let (here, there) = (services(), services());
    let send = || {
        let last = captures(&here).pop().expect("a write to send");
        apply_core_operation(there.db(), &operation_from(&last)).unwrap();
    };
    let held = |services: &ExternalServices, id: &str| repo::files(services.db(), id).unwrap();
    let id = add(
        &here,
        soap_form(&here, "https://lab.example", LAB),
        None,
        None,
    );
    let files = held(&here, &id).expect("the files are saved");
    send();
    assert_eq!(held(&there, &id).as_ref(), Some(&files));
    let there_now = there.load(ORG, &id).unwrap();
    assert_eq!(there.has_operation(&there_now, "Zlec"), Some(true));
    assert_eq!(there.has_operation(&there_now, "Inna"), Some(false));

    // A new name, saved long after the description was loaded, from the server
    // that never loaded it.
    let mut renamed = there_now.form.clone();
    renamed.name = "Laboratorium 2".into();
    let stamp = there.detail(ORG, &id).unwrap().unwrap().updated_at_ms;
    let saved = there.save(ORG, Some(&id), stamp, renamed.clone(), None, "admin");
    saved.unwrap();
    assert_eq!(held(&there, &id).as_ref(), Some(&files));
    let stamp = here.detail(ORG, &id).unwrap().unwrap().updated_at_ms;
    here.save(ORG, Some(&id), stamp, renamed, None, "admin")
        .unwrap();
    send();
    assert_eq!(held(&here, &id).as_ref(), Some(&files));
    assert_eq!(held(&there, &id).as_ref(), Some(&files));

    assert!(here.delete(ORG, &id, "admin").unwrap());
    send();
    assert_eq!(held(&here, &id), None);
    assert_eq!(held(&there, &id), None);

    // A service that becomes a REST one has no use for them either.
    let id = add(
        &here,
        soap_form(&here, "https://lab.example", LAB),
        None,
        None,
    );
    let stamp = here.detail(ORG, &id).unwrap().unwrap().updated_at_ms;
    here.save(
        ORG,
        Some(&id),
        stamp,
        form("https://lab.example"),
        None,
        "admin",
    )
    .unwrap();
    assert_eq!(held(&here, &id), None);
}

#[test]
fn a_key_in_the_address_of_a_description_stays_where_it_was_written() {
    let services = services();
    let keyed = |form: &mut ExternalServiceForm, key: &str| {
        let address = format!("https://lab.example/a?wsdl&token={key}");
        form.soap.as_mut().unwrap().wsdl_url = address;
    };
    let mut own = soap_form(&services, "https://lab.example", LAB);
    keyed(&mut own, "tutejszy");
    let id = add(&services, own.clone(), None, None);
    let files = repo::files(services.db(), &id).unwrap();
    let address = || {
        let form = services.detail(ORG, &id).unwrap().unwrap().form;
        form.soap.unwrap().wsdl_url
    };
    // The same service from another server, which has a key of its own.
    let mut brought = own.clone();
    brought.name = "Laboratorium 2".into();
    keyed(&mut brought, "[redacted]");
    let bring = |form| services.bring(ORG, &id, form, files.clone(), "admin");
    bring(brought.clone()).unwrap();
    assert!(address().ends_with("token=tutejszy"), "{}", address());
    // Another address is another matter.
    brought.soap.as_mut().unwrap().wsdl_url = "https://lab.example/b?token=[redacted]".into();
    bring(brought).unwrap();
    assert!(address().ends_with("/b?token=[redacted]"), "{}", address());

    let mut rest = form("https://api.example");
    rest.openapi_url = "https://api.example/opis.json?token=tutejszy".into();
    let id = add(&services, rest.clone(), None, None);
    rest.openapi_url = "https://api.example/opis.json?token=[redacted]".into();
    services.bring(ORG, &id, rest, None, "admin").unwrap();
    let kept = services.detail(ORG, &id).unwrap().unwrap().form.openapi_url;
    assert!(kept.ends_with("token=tutejszy"), "{kept}");
}

#[tokio::test]
async fn an_error_names_a_file_without_the_key_in_its_address() {
    let server = MockServer::start().await;
    let alone = files(LAB).remove(0).text;
    Mock::given(path("/sam.wsdl"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            alone.replace("\"interface.wsdl\"", "\"interface.wsdl?token=tajny\""),
            "text/xml",
        ))
        .mount(&server)
        .await;
    let source = Source::Address(format!("{}/sam.wsdl", server.uri()));
    let error = load(&services(), source, None).await.unwrap_err();
    let missing = format!("{}/interface.wsdl?token=[redacted]", server.uri());
    assert_eq!(error, format!("external_service.load_missing:{missing}"));
}

#[test]
fn a_service_is_saved_only_with_a_description_that_was_loaded() {
    let services = services();
    let mut unknown = soap_form(&services, "https://lab.example", LAB);
    unknown.soap.as_mut().unwrap().description = "0".repeat(64);
    let mut port = soap_form(&services, "https://lab.example", LAB);
    port.soap.as_mut().unwrap().port = "Inny".into();
    for refused in [unknown, port] {
        let saved = services.save(ORG, None, 0, refused, None, "admin");
        let code = saved.unwrap_err().to_string();
        assert_eq!(code, "external_service.soap_description");
    }
    let mut readable = soap_form(&services, "http://lab.example", LAB);
    readable.login = ExternalServiceLogin::MessagePassword {
        username: "jan".into(),
        digest: false,
    };
    let saved = services.save(ORG, None, 0, readable, Some("zmyslone"), "admin");
    assert!(matches!(saved, Err(SaveError::Form(error)) if error.0 == "password_https"));
}

// ----- the block in a flow -----

fn envelope(ns: &str, header: &str, body: &str) -> String {
    format!(
        "<s:Envelope xmlns:s=\"{ns}\" xmlns:a=\"http://www.w3.org/2005/08/addressing\">\
         <s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"
    )
}

const SOAP_12: &str = "http://www.w3.org/2003/05/soap-envelope";
const SOAP_11: &str = "http://schemas.xmlsoap.org/soap/envelope/";

fn ordered(header: &str) -> String {
    let body =
        format!("<ZlecResponse xmlns=\"{LAB_NS}\"><ZlecResult>12</ZlecResult></ZlecResponse>");
    envelope(SOAP_12, header, &body)
}

fn text_of(request: &Request) -> String {
    String::from_utf8(request.body.clone()).unwrap()
}

/// The text of an element, whatever its prefix and attributes.
/// The text of the first element `name` in any namespace; `UsernameToken` is
/// not `Username`.
fn inside(document: &str, name: &str) -> String {
    let tag = format!(":{name}");
    let (at, _) = document
        .match_indices(&tag)
        .find(|(at, _)| matches!(document.as_bytes().get(at + tag.len()), Some(b'>' | b' ')))
        .unwrap();
    let after = document[at..].split_once('>').unwrap().1;
    after.split_once('<').unwrap().0.to_string()
}

fn order(id: &str, more: Value) -> Value {
    let mut settings = json!({
        "service_id": id, "soap_operation": "Zlec", "body_mode": "fields",
        "body_fields": {"zlecenie.Badania": "payload.badania", "zlecenie.Pilne": "true"},
    });
    let own = settings.as_object_mut().unwrap();
    own.extend(more.as_object().unwrap().clone());
    settings
}

#[tokio::test]
async fn an_operation_is_called_with_fields_and_answers_with_fields() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/Badania.svc/"))
        .respond_with(|request: &Request| {
            let body = text_of(request);
            if body.contains("BRAK") {
                let fault = "<s:Fault><s:Code><s:Value>s:Sender</s:Value></s:Code>\
                    <s:Reason><s:Text xml:lang=\"pl\">Nie ma takiego badania</s:Text></s:Reason>\
                    <s:Detail><Odmowa xmlns=\"http://schemas.example/Lab.Dane\"><Numer>7</Numer></Odmowa></s:Detail></s:Fault>";
                return ResponseTemplate::new(500)
                    .set_body_raw(envelope(SOAP_12, "", fault), "application/soap+xml");
            }
            let id = inside(&body, "MessageID");
            let related = format!("<a:RelatesTo>{id}</a:RelatesTo>");
            ResponseTemplate::new(200).set_body_raw(ordered(&related), "application/soap+xml")
        })
        .expect(2)
        .mount(&server)
        .await;
    let flows = Flows::new();
    let address = format!("{}/Badania.svc/", server.uri());
    let service = soap_form(&flows.services, &address, LAB);
    let id = add(&flows.services, service, None, Some(&flows.author));
    let flow = flows.save("order", flow_of(order(&id, json!({})), true));

    let done = flows.run(&flow, json!({"badania": [{"Kod": "MORF", "Ile": 1}]}));
    assert_eq!(answer(&done.await), json!({"ZlecResult": 12}));
    let requests = server.received_requests().await.unwrap();
    let kind = requests[0].headers["content-type"].to_str().unwrap();
    assert_eq!(
        kind,
        format!("application/soap+xml; charset=utf-8; action=\"{LAB_NS}/IBadania/Zlec\"")
    );
    let sent = text_of(&requests[0]);
    assert_eq!(inside(&sent, "To"), address);
    assert_eq!(inside(&sent, "Kod"), "MORF");
    assert!(sent.contains("addressing/anonymous"), "{sent}");

    // The fault of the service, in its words and with its details.
    let refused = flows.run(&flow, json!({"badania": [{"Kod": "BRAK"}]}));
    let refused = answer(&refused.await);
    assert_eq!(
        (&refused["error"], &refused["status"]),
        (&json!("soap_fault"), &json!(500))
    );
    assert_eq!(refused["body"]["reason"], "Nie ma takiego badania");
    assert_eq!(refused["body"]["detail"]["Odmowa"]["Numer"], 7);
    let message = refused["message"].as_str().unwrap();
    assert!(
        !message.contains("Nie ma"),
        "a log gets no words of the service: {message}"
    );

    // What the message cannot be is found before anything is sent; the server
    // expects two calls.
    let wrong = flows.run(&flow, json!({"badania": [{"Kod": "MORF", "Ile": "dużo"}]}));
    let wrong = answer(&wrong.await);
    assert_eq!(wrong["error"], "soap_value", "{wrong}");
    let settings = order(&id, json!({"soap_operation": "Inna"}));
    let other = flows.save("other", flow_of(settings, true));
    let other = answer(&flows.run(&other, json!({"badania": []})).await);
    assert_eq!(other["error"], "operation");
}

#[tokio::test]
async fn a_field_a_message_may_go_without_leaves_no_element() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &Request| {
            let id = inside(&text_of(request), "MessageID");
            let related = format!("<a:RelatesTo>{id}</a:RelatesTo>");
            ResponseTemplate::new(200).set_body_raw(ordered(&related), "application/soap+xml")
        })
        .mount(&server)
        .await;
    let flows = Flows::new();
    let service = soap_form(&flows.services, &server.uri(), LAB);
    let id = add(&flows.services, service, None, Some(&flows.author));
    let settings = order(
        &id,
        json!({
            "skip_empty": ["zlecenie.Termin"],
            "body_fields": {
                "zlecenie.Pilne": "true",
                "zlecenie.Termin": "has(payload.termin) ? payload.termin : null",
            },
        }),
    );
    let flow = flows.save("order", flow_of(settings, false));
    for message in [json!({"termin": "2026-12-24T08:00:00"}), json!({})] {
        assert_eq!(flows.run(&flow, message).await.error, None);
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        inside(&text_of(&requests[0]), "Termin"),
        "2026-12-24T08:00:00"
    );
    let without = text_of(&requests[1]);
    assert!(
        without.contains("Pilne") && !without.contains("Termin"),
        "{without}"
    );
}

#[tokio::test]
async fn every_try_is_a_message_of_its_own_with_the_password_hidden_in_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let version = "<WersjaResponse xmlns=\"http://szpital.example/pacjenci/\"/>";
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(envelope(SOAP_11, "", version), "text/xml"),
        )
        .mount(&server)
        .await;
    let flows = Flows::new();
    let mut service = soap_form(&flows.services, &server.uri(), REGISTER);
    service.soap.as_mut().unwrap().addressing = true;
    service.login = ExternalServiceLogin::MessagePassword {
        username: "rejestracja".into(),
        digest: true,
    };
    let id = add(
        &flows.services,
        service,
        Some("zmyslone-haslo"),
        Some(&flows.author),
    );
    let ask = |only_reads: bool| {
        let settings =
            json!({"service_id": id, "soap_operation": "Wersja", "only_reads": only_reads});
        flows.save(&format!("version {only_reads}"), flow_of(settings, true))
    };
    assert_eq!(answer(&flows.run(&ask(true), json!({})).await), json!({}));
    let requests = server.received_requests().await.unwrap();
    let sent: Vec<_> = requests.iter().map(text_of).collect();
    assert_eq!(sent.len(), 2);
    let both = |name: &str| (inside(&sent[0], name), inside(&sent[1], name));
    assert_ne!(
        both("Nonce").0,
        both("Nonce").1,
        "a repeated one is refused"
    );
    assert_eq!(
        both("MessageID").0,
        both("MessageID").1,
        "the same question"
    );
    assert_eq!(both("Username").1, "rejestracja");
    for (request, text) in requests.iter().zip(&sent) {
        assert!(!text.contains("zmyslone-haslo"));
        assert!(!request.headers.contains_key("authorization"));
    }

    // Nobody said that the operation only reads.
    server.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
        .expect(1)
        .mount(&server)
        .await;
    let failed = answer(&flows.run(&ask(false), json!({})).await);
    assert_eq!(failed["error"], "status");
}

/// A fault of SOAP 1.1 is a fault too, and never hands on the password. An
/// answer past the limit of the service, or one deeper than any message, is
/// refused before anything reads it.
#[tokio::test]
async fn a_soap_11_fault_and_an_answer_beyond_the_limits_end_in_an_error() {
    let server = MockServer::start().await;
    let register = "http://szpital.example/pacjenci/";
    let fault = format!(
        "<s:Fault><faultcode>s:Client</faultcode><faultstring>Hasło zmyslone-haslo nie pasuje \
         do oddziału</faultstring><detail><Kod xmlns=\"{register}\">P-17</Kod></detail></s:Fault>"
    );
    let version = |inside: String| {
        let body = format!("<WersjaResponse xmlns=\"{register}\">{inside}</WersjaResponse>");
        envelope(SOAP_11, "", &body)
    };
    let large = version(format!("<WersjaResult>{}</WersjaResult>", "a".repeat(4096)));
    let deep = version(format!("{}{}", "<b>".repeat(120), "</b>".repeat(120)));
    assert!(deep.len() < 2048, "within the limit of the service");
    for (status, body) in [
        (500, envelope(SOAP_11, "", &fault)),
        (200, large),
        (200, deep),
    ] {
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(status).set_body_raw(body, "text/xml; charset=utf-8"),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
    }
    let flows = Flows::new();
    let mut service = soap_form(&flows.services, &server.uri(), REGISTER);
    service.max_response_kib = 2;
    service.login = ExternalServiceLogin::MessagePassword {
        username: "rejestracja".into(),
        digest: true,
    };
    let id = add(
        &flows.services,
        service,
        Some("zmyslone-haslo"),
        Some(&flows.author),
    );
    let settings = json!({"service_id": id, "soap_operation": "Wersja"});
    let flow = flows.save("version", flow_of(settings, true));

    let refused = answer(&flows.run(&flow, json!({})).await);
    assert_eq!(
        (&refused["error"], &refused["status"]),
        (&json!("soap_fault"), &json!(500))
    );
    assert_eq!(refused["body"]["code"], "Client");
    assert_eq!(refused["body"]["detail"]["Kod"], "P-17");
    assert!(!refused.to_string().contains("zmyslone-haslo"), "{refused}");
    let reason = refused["body"]["reason"].as_str().unwrap();
    assert!(reason.starts_with("Hasło *** nie pasuje"), "{reason}");

    let large = answer(&flows.run(&flow, json!({})).await);
    assert_eq!(large["error"], "too_large", "{large}");
    let deep = answer(&flows.run(&flow, json!({})).await);
    assert_eq!(deep["error"], "soap_answer", "{deep}");
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn a_late_answer_comes_to_the_address_in_the_question_and_names_it() {
    let server = MockServer::start().await;
    let flows = Flows::new();
    let services = flows.services.clone();
    // Answers elsewhere before it says that it took the question.
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body = text_of(request);
            let reply_to = body.split_once("ReplyTo>").unwrap().1;
            let address = inside(reply_to, "Address");
            let token = address
                .strip_prefix("https://flow.example.com")
                .and_then(|path| path.strip_prefix(CALLBACK_PATH))
                .unwrap();
            let id = match body.contains("OBCE") {
                true => "urn:uuid:0".to_string(),
                false => inside(&body, "MessageID"),
            };
            let late = ordered(&format!("<a:RelatesTo>{id}</a:RelatesTo>"));
            let kind = "application/soap+xml";
            assert!(services
                .accept_callback(token, late.as_bytes(), kind)
                .unwrap());
            ResponseTemplate::new(202)
        })
        .mount(&server)
        .await;
    let mut service = soap_form(&flows.services, &server.uri(), LAB);
    service.callback_base_url = "https://flow.example.com".into();
    let id = add(&flows.services, service, None, Some(&flows.author));
    let settings = order(&id, json!({"wait": "callback", "wait_limit_secs": 30}));
    let flow = flows.save("late", flow_of(settings, true));
    let done = flows.run(&flow, json!({"badania": [{"Kod": "MORF"}]}));
    assert_eq!(answer(&done.await), json!({"ZlecResult": 12}));
    let other = flows.run(&flow, json!({"badania": [{"Kod": "OBCE"}]}));
    assert_eq!(answer(&other.await)["error"], "soap_answer");
}
