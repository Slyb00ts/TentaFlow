//! Our own flow as a SOAP service: the WSDL made from the descriptions of its
//! data, read back by the client side of this crate as any other service is,
//! and whole conversations with it in SOAP 1.1 and 1.2. Everything is made up.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tentaflow_soap::files::File;
use tentaflow_soap::message::{self, Fault, Options, Question, Reply, Version};
use tentaflow_soap::read::ReadError;
use tentaflow_soap::security::{Credentials, LoginError, PasswordForm};
use tentaflow_soap::service::{
    self, Answer, Asked, Entry, Failure, Offer, OfferError, Refusal, Refused, Service, Side,
};
use tentaflow_soap::value::Field;
use tentaflow_soap::wsdl::{Description, Endpoint};
use url::Url;

const ADDRESS: &str = "https://tentaflow.szpital.example/v1/flows/przyjecie-pacjenta/soap";

fn input() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pesel": {"type": "string", "description": "PESEL pacjenta"},
            "data_przyjecia": {"type": "string", "format": "date"},
            "uwagi": {"type": ["string", "null"]},
            "oddzialy": {"type": "array", "items": {"type": "string", "enum": ["chirurgia", "interna"]}},
            "skierowanie": {
                "type": "object",
                "properties": {"numer": {"type": "integer"}, "pilne": {"type": "boolean"}},
                "required": ["numer"]
            }
        },
        "required": ["pesel", "data_przyjecia"]
    })
}

fn output() -> Value {
    json!({
        "type": "object",
        "properties": {
            "numer_przyjecia": {"type": "string"},
            "oddzial": {"type": "string"},
            "koszt": {"type": "number"}
        },
        "required": ["numer_przyjecia", "oddzial"]
    })
}

fn offer<'o>(input: &'o Value, output: &'o Value) -> Offer<'o> {
    Offer {
        name: "przyjecie-pacjenta",
        title: "Przyjęcie pacjenta",
        doc: "Przyjmuje pacjenta na oddział.",
        address: ADDRESS,
        input,
        output,
    }
}

fn service() -> Service {
    Service::new(&offer(&input(), &output())).unwrap()
}

fn now() -> DateTime<Utc> {
    "2026-12-24T10:00:00Z".parse().unwrap()
}

/// The WSDL as another system reads it from our address.
fn as_read_by_others(service: &Service) -> Description {
    let file = File {
        location: Url::parse(ADDRESS).unwrap(),
        text: service.wsdl().to_string(),
    };
    Description::read(&[file]).unwrap()
}

fn line(field: &Field) -> String {
    let required = if field.required { "!" } else { "" };
    format!("{}{required}: {}", field.name, field.kind)
}

/// A question as the client side of this crate sends it to any service.
fn question(
    others: &Description,
    port: &str,
    value: &Value,
    message_id: Option<&str>,
) -> message::Request {
    let endpoint: &Endpoint = others.endpoint(port).unwrap();
    let operation = endpoint.operation("Run").unwrap();
    let to = Url::parse(ADDRESS).unwrap();
    let options = Options {
        to: &to,
        credentials: None,
        timestamp: false,
        message_id,
        reply_to: None,
        now: now(),
    };
    message::request(&others.types, endpoint, operation, value, &options).unwrap()
}

fn read_back(others: &Description, port: &str, answer: &Answer, id: Option<&str>) -> Reply {
    let operation = others.endpoint(port).unwrap().operation("Run").unwrap();
    message::reply(
        &others.types,
        operation,
        &answer.content_type,
        answer.body.as_bytes(),
        Question::Known(id),
        now(),
    )
    .unwrap()
}

fn asked(service: &Service, content_type: &str, action: Option<&str>, body: &str) -> Asked {
    service
        .question(content_type, action, body.as_bytes(), Entry::Outside)
        .unwrap_or_else(|refused| panic!("{}", refused.refusal))
}

fn refused(service: &Service, content_type: &str, action: Option<&str>, body: &str) -> Refused {
    match service.question(content_type, action, body.as_bytes(), Entry::Outside) {
        Ok(asked) => panic!("taken: {asked:?}"),
        Err(refused) => refused,
    }
}

const XML_11: &str = "text/xml; charset=utf-8";

fn envelope_11(header: &str, body: &str) -> String {
    format!(
        "<soapenv:Envelope xmlns:soapenv=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         xmlns:p=\"urn:tentaflow:flow:przyjecie-pacjenta\"><soapenv:Header>{header}</soapenv:Header>\
         <soapenv:Body>{body}</soapenv:Body></soapenv:Envelope>"
    )
}

const RUN: &str =
    "<p:Run><p:pesel>85010100000</p:pesel><p:data_przyjecia>2026-12-24</p:data_przyjecia></p:Run>";

// ----- the description -----

#[test]
fn the_wsdl_shows_another_system_the_fields_of_the_flow_in_both_versions() {
    let service = service();
    let others = as_read_by_others(&service);
    let ports: Vec<_> = others
        .endpoints
        .iter()
        .map(|endpoint| {
            (
                endpoint.port.as_str(),
                endpoint.version.number(),
                endpoint.address.as_str(),
            )
        })
        .collect();
    assert_eq!(
        ports,
        [
            ("FlowSoap11", "1.1", ADDRESS),
            ("FlowSoap12", "1.2", ADDRESS)
        ]
    );
    let operation = others.endpoints[0].operation("Run").unwrap();
    assert_eq!(
        operation.doc,
        "Przyjęcie pacjenta: Przyjmuje pacjenta na oddział."
    );
    assert_eq!(
        operation.soap_action,
        "urn:tentaflow:flow:przyjecie-pacjenta:Run"
    );
    assert_eq!(operation.action, operation.soap_action);
    // In the order of the description, which JSON may keep or sort.
    let mut fields: Vec<_> = operation
        .input
        .fields(&others.types)
        .iter()
        .map(line)
        .collect();
    fields.sort();
    assert_eq!(
        fields,
        [
            "data_przyjecia!: date",
            "oddzialy: array",
            "pesel!: string",
            "skierowanie.numer: integer",
            "skierowanie.pilne: boolean",
            "skierowanie: object",
            "uwagi: string",
        ]
    );
    // A person need not fill in a field of an optional object, but when the
    // object is there, its number is.
    assert!(service
        .wsdl()
        .contains("<xs:element name=\"numer\" type=\"xs:long\"/>"));
    assert!(service
        .wsdl()
        .contains("<xs:element name=\"pilne\" type=\"xs:boolean\" minOccurs=\"0\"/>"));
    let pesel = operation
        .input
        .fields(&others.types)
        .into_iter()
        .find(|f| f.name == "pesel");
    assert_eq!(pesel.unwrap().doc, "PESEL pacjenta");
    let result = operation.output.as_ref().unwrap().fields(&others.types);
    let mut result: Vec<_> = result.iter().map(line).collect();
    result.sort();
    assert_eq!(
        result,
        [
            "koszt: number",
            "numer_przyjecia!: string",
            "oddzial!: string"
        ]
    );
}

#[test]
fn a_flow_whose_data_cannot_be_described_in_xml_is_refused_with_the_field() {
    let fine = output();
    let refuse = |input: Value| Service::new(&offer(&input, &fine)).err().unwrap();
    let field = |name: &str, schema: Value| json!({"type": "object", "properties": {name: schema}});
    assert_eq!(
        refuse(field("kod badania", json!({"type": "string"}))),
        OfferError::Name("kod badania".into())
    );
    assert_eq!(
        refuse(field("1kod", json!({"type": "string"}))),
        OfferError::Name("1kod".into())
    );
    assert_eq!(
        refuse(field("_headers", json!({"type": "string"}))),
        OfferError::Name("_headers".into())
    );
    assert_eq!(
        refuse(field(
            "kod",
            json!({"oneOf": [{"type": "string"}, {"type": "integer"}]})
        )),
        OfferError::Composite("kod".into())
    );
    assert_eq!(
        refuse(field("kod", json!({}))),
        OfferError::Type("kod".into())
    );
    assert_eq!(
        refuse(field("kod", json!({"type": ["string", "integer"]}))),
        OfferError::Type("kod".into())
    );
    assert_eq!(
        refuse(field(
            "macierz",
            json!({"type": "array", "items": {"type": "array", "items": {"type": "integer"}}})
        )),
        OfferError::ListOfLists("macierz".into())
    );
    assert_eq!(
        refuse(field(
            "osoba",
            json!({"type": "object", "properties": {"imię i nazwisko": {"type": "string"}}})
        )),
        OfferError::Name("osoba.imię i nazwisko".into())
    );
    assert_eq!(
        refuse(json!({"type": "string"})),
        OfferError::NotFields(Side::Input)
    );
    let mut deep = json!({"type": "string"});
    for _ in 0..40 {
        deep = json!({"type": "object", "properties": {"w": deep}});
    }
    assert_eq!(refuse(deep), OfferError::TooDeep);
    let many: serde_json::Map<String, Value> = (0..401)
        .map(|n| (format!("p{n}"), json!({"type": "string"})))
        .collect();
    assert_eq!(
        refuse(json!({"type": "object", "properties": many})),
        OfferError::TooLarge
    );
    let input = input();
    let wrong = |address| {
        Service::new(&Offer {
            address,
            ..offer(&input, &fine)
        })
        .err()
        .unwrap()
    };
    assert_eq!(
        wrong("/v1/flows/x/soap"),
        OfferError::Address("/v1/flows/x/soap".into())
    );
    // Letters of any language are letters in XML.
    assert!(Service::new(&offer(&field("imię", json!({"type": "string"})), &fine)).is_ok());
}

#[test]
fn a_flow_without_input_takes_an_empty_question() {
    let nothing = json!({"type": "object"});
    let fine = output();
    let service = Service::new(&offer(&nothing, &fine)).unwrap();
    let asked = asked(&service, XML_11, None, &envelope_11("", "<p:Run/>"));
    assert_eq!(asked.input, json!({}));
}

// ----- conversations -----

#[test]
fn a_soap_12_question_with_addressing_gets_its_answer_related_to_it() {
    let service = service();
    let others = as_read_by_others(&service);
    let value = json!({
        "pesel": "85010100000",
        "data_przyjecia": "2026-12-24",
        "oddzialy": ["interna"],
        "skierowanie": {"numer": 4471, "pilne": true}
    });
    let request = question(&others, "FlowSoap12", &value, Some("urn:uuid:pytanie-1"));
    assert!(request
        .content_type
        .contains("action=\"urn:tentaflow:flow:przyjecie-pacjenta:Run\""));
    let asked = asked(&service, &request.content_type, None, &request.body);
    assert_eq!(asked.version, Version::Soap12);
    assert_eq!(asked.message_id.as_deref(), Some("urn:uuid:pytanie-1"));
    assert_eq!(asked.input, value);
    let result = json!({"numer_przyjecia": "P/2026/0042", "oddzial": "interna", "koszt": 120.5});
    let answer = service.answer(&asked, &result).unwrap();
    assert_eq!(
        (answer.status, answer.content_type.as_str()),
        (200, "application/soap+xml; charset=utf-8")
    );
    assert!(
        answer.body.contains("RelatesTo>urn:uuid:pytanie-1<"),
        "{}",
        answer.body
    );
    assert!(answer
        .body
        .contains("Action>urn:tentaflow:flow:przyjecie-pacjenta:RunResponse<"));
    let reply = read_back(&others, "FlowSoap12", &answer, Some("urn:uuid:pytanie-1"));
    assert_eq!(reply, Reply::Answer(result));
}

#[test]
fn a_soap_11_question_with_its_soap_action_is_read_and_answered_in_11() {
    let service = service();
    let others = as_read_by_others(&service);
    let value = json!({"pesel": "85010100000", "data_przyjecia": "2026-12-24", "uwagi": null});
    let request = question(&others, "FlowSoap11", &value, None);
    let asked = asked(
        &service,
        &request.content_type,
        request.soap_action.as_deref(),
        &request.body,
    );
    assert_eq!(asked.version, Version::Soap11);
    assert_eq!(asked.input["pesel"], "85010100000");
    assert_eq!(asked.message_id, None);
    let result = json!({"numer_przyjecia": "P/2026/0043", "oddzial": "chirurgia"});
    let answer = service.answer(&asked, &result).unwrap();
    assert_eq!(answer.content_type, "text/xml; charset=utf-8");
    assert!(!answer.body.contains("RelatesTo"));
    assert_eq!(
        read_back(&others, "FlowSoap11", &answer, None),
        Reply::Answer(result)
    );
}

#[test]
fn a_question_written_by_hand_with_its_own_prefixes_is_read() {
    // The way zeep and SoapUI write: their own prefixes, the action quoted.
    let service = service();
    let body = "<p:Run><p:pesel>85010100000</p:pesel><p:data_przyjecia>2026-12-24</p:data_przyjecia>\
                <p:oddzialy>chirurgia</p:oddzialy><p:skierowanie><p:numer>7</p:numer></p:skierowanie></p:Run>";
    let action = "\"urn:tentaflow:flow:przyjecie-pacjenta:Run\"";
    let asked = asked(&service, XML_11, Some(action), &envelope_11("", body));
    assert_eq!(
        asked.input,
        json!({"pesel": "85010100000", "data_przyjecia": "2026-12-24", "oddzialy": ["chirurgia"], "skierowanie": {"numer": 7}})
    );
}

#[test]
fn a_result_that_does_not_fit_its_description_is_not_written() {
    let service = service();
    let asked = asked(&service, XML_11, None, &envelope_11("", RUN));
    let error = service
        .answer(
            &asked,
            &json!({"numer_przyjecia": "P/1", "oddzial": "x", "tajne": "nie"}),
        )
        .unwrap_err();
    assert_eq!(error.field, "tajne");
    let error = service
        .answer(&asked, &json!({"oddzial": "x"}))
        .unwrap_err();
    assert_eq!(error.field, "numer_przyjecia");
}

// ----- refusals and faults -----

/// The fault as the asker reads it with any SOAP client.
fn fault_of(service: &Service, answer: &Answer, port: &str) -> Fault {
    let others = as_read_by_others(service);
    match read_back(&others, port, answer, None) {
        Reply::Fault(fault) => fault,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_hostile_or_foreign_message_is_refused_with_a_fault_of_the_asker() {
    let service = service();
    let entity = "<?xml version=\"1.0\"?><!DOCTYPE x [<!ENTITY e SYSTEM \"file:///etc/passwd\">]>\
                  <soapenv:Envelope xmlns:soapenv=\"http://schemas.xmlsoap.org/soap/envelope/\"><soapenv:Body>&e;</soapenv:Body></soapenv:Envelope>";
    let refusal = refused(&service, XML_11, None, entity);
    assert_eq!(refusal.refusal, Refusal::Read(ReadError::Dtd));
    let answer = service.refused(&refusal);
    assert_eq!(answer.status, 500);
    let fault = fault_of(&service, &answer, "FlowSoap11");
    assert_eq!((fault.code.as_str(), fault.about_request), ("Client", true));
    assert_eq!(
        fault.reason,
        "the message cannot be read: the document has a DTD, which is never accepted"
    );

    let refusal = refused(&service, XML_11, None, "<html><body>nie SOAP</body></html>");
    assert_eq!(refusal.refusal, Refusal::NotSoap);
    assert!(service
        .refused(&refusal)
        .body
        .contains("<faultcode>soap:VersionMismatch</faultcode>"));

    let refusal = refused(
        &service,
        "multipart/related; type=\"application/xop+xml\"",
        None,
        RUN,
    );
    assert_eq!(refusal.refusal, Refusal::Attachments);

    let other = "<p:Wypisz><p:pesel>85010100000</p:pesel></p:Wypisz>";
    let refusal = refused(&service, XML_11, None, &envelope_11("", other));
    assert_eq!(
        refusal.refusal,
        Refusal::Body {
            expected: "Run".into(),
            found: "Wypisz".into()
        }
    );
    let foreign = "<x:Run xmlns:x=\"urn:inna:usluga\"/>";
    let refusal = refused(&service, XML_11, None, &envelope_11("", foreign));
    assert_eq!(
        refusal.refusal,
        Refusal::Body {
            expected: "Run".into(),
            found: "Run".into()
        }
    );
}

#[test]
fn headers_this_service_cannot_honour_are_refused_with_their_standard_codes() {
    let service = service();
    let wsa = |inner: &str| {
        format!("<wsa:MessageID xmlns:wsa=\"http://www.w3.org/2005/08/addressing\">urn:uuid:p-2</wsa:MessageID>{inner}")
    };
    let elsewhere = wsa("<wsa:ReplyTo xmlns:wsa=\"http://www.w3.org/2005/08/addressing\"><wsa:Address>https://inny.example/odpowiedzi</wsa:Address></wsa:ReplyTo>");
    let refusal = refused(&service, XML_11, None, &envelope_11(&elsewhere, RUN));
    assert_eq!(
        refusal.refusal,
        Refusal::OnlyAnonymous("https://inny.example/odpowiedzi".into())
    );
    assert_eq!(refusal.message_id.as_deref(), Some("urn:uuid:p-2"));
    let answer = service.refused(&refusal);
    assert!(
        answer
            .body
            .contains("<faultcode>wsa:OnlyAnonymousAddressSupported</faultcode>"),
        "{}",
        answer.body
    );
    assert!(answer.body.contains("RelatesTo>urn:uuid:p-2<"));

    let anonymous = wsa("<wsa:ReplyTo xmlns:wsa=\"http://www.w3.org/2005/08/addressing\"><wsa:Address>http://www.w3.org/2005/08/addressing/anonymous</wsa:Address></wsa:ReplyTo>");
    assert!(service
        .question(
            XML_11,
            None,
            envelope_11(&anonymous, RUN).as_bytes(),
            Entry::Outside
        )
        .is_ok());

    let action = wsa("<wsa:Action xmlns:wsa=\"http://www.w3.org/2005/08/addressing\">urn:inna:Akcja</wsa:Action>");
    let refusal = refused(&service, XML_11, None, &envelope_11(&action, RUN));
    assert!(
        matches!(refusal.refusal, Refusal::Action { ref found, .. } if found == "urn:inna:Akcja")
    );
    let refusal = refused(
        &service,
        XML_11,
        Some("\"urn:inna:Akcja\""),
        &envelope_11("", RUN),
    );
    assert!(matches!(refusal.refusal, Refusal::Action { .. }));
    let soap12 = "application/soap+xml; charset=utf-8; action=\"urn:inna:Akcja\"";
    let body12 = envelope_11("", RUN).replace(
        "http://schemas.xmlsoap.org/soap/envelope/",
        "http://www.w3.org/2003/05/soap-envelope",
    );
    let refusal = refused(&service, soap12, None, &body12);
    assert_eq!(refusal.version, Version::Soap12);
    let answer = service.refused(&refusal);
    assert_eq!(answer.status, 400);
    assert!(
        answer.body.contains(
            "<soap:Subcode><soap:Value>wsa:ActionNotSupported</soap:Value></soap:Subcode>"
        ),
        "{}",
        answer.body
    );

    let must = "<x:Platnik xmlns:x=\"urn:inny\" soapenv:mustUnderstand=\"1\">NFZ</x:Platnik>";
    let refusal = refused(&service, XML_11, None, &envelope_11(must, RUN));
    assert_eq!(refusal.refusal, Refusal::MustUnderstand("Platnik".into()));
    assert!(service
        .refused(&refusal)
        .body
        .contains("<faultcode>soap:MustUnderstand</faultcode>"));
    let optional = "<x:Platnik xmlns:x=\"urn:inny\">NFZ</x:Platnik>";
    assert!(service
        .question(
            XML_11,
            None,
            envelope_11(optional, RUN).as_bytes(),
            Entry::Outside
        )
        .is_ok());

    let login = "<wsse:Security xmlns:wsse=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd\">\
                 <wsse:UsernameToken><wsse:Username>izba</wsse:Username><wsse:Password>tajne-haslo</wsse:Password></wsse:UsernameToken></wsse:Security>";
    // Let in by an API key, the asker may not bring a login as well.
    let refusal = refused(&service, XML_11, None, &envelope_11(login, RUN));
    assert_eq!(refusal.refusal, Refusal::Login(LoginError::Twice));
    let answer = service.refused(&refusal);
    assert!(answer
        .body
        .contains("<faultcode>wsse:InvalidSecurity</faultcode>"));
    assert!(!answer.body.contains("tajne-haslo"));
}

// ----- the login inside the message -----

const PASSWORD: &str = "haslo-izby-2026";

/// A question as the client side of this crate sends it with a login.
fn signed_question(others: &Description, port: &str, form: PasswordForm) -> message::Request {
    let endpoint: &Endpoint = others.endpoint(port).unwrap();
    let operation = endpoint.operation("Run").unwrap();
    let to = Url::parse(ADDRESS).unwrap();
    let options = Options {
        to: &to,
        credentials: Some(Credentials {
            username: "izba",
            password: PASSWORD,
            form,
        }),
        timestamp: true,
        message_id: Some("urn:uuid:z-izby"),
        reply_to: None,
        now: now(),
    };
    let value = json!({"pesel": "85010100000", "data_przyjecia": "2026-12-24"});
    message::request(&others.types, endpoint, operation, &value, &options).unwrap()
}

#[test]
fn a_login_written_by_another_client_is_read_and_its_password_checked() {
    let service = service();
    let others = as_read_by_others(&service);
    let request = signed_question(&others, "FlowSoap12", PasswordForm::Digest);
    let body = request.body.as_bytes();
    let signed = service::login(&request.content_type, body, now()).unwrap();
    assert_eq!(signed.login.username, "izba");
    assert_eq!(signed.version, Version::Soap12);
    assert_eq!(signed.message_id.as_deref(), Some("urn:uuid:z-izby"));
    assert!(!format!("{signed:?}").contains(PASSWORD));

    let once = signed.login.check(PASSWORD, true, now()).unwrap().unwrap();
    assert_eq!(once.until, now() + chrono::Duration::minutes(5));
    assert_eq!(once.key.len(), 40);
    assert_eq!(
        signed.login.check("inne-haslo", true, now()),
        Err(LoginError::Failed)
    );
    assert_eq!(
        signed.login.check(PASSWORD, false, now()),
        Err(LoginError::NotEncrypted)
    );
    let later = now() + chrono::Duration::minutes(6);
    assert_eq!(
        signed.login.check(PASSWORD, true, later),
        Err(LoginError::Expired)
    );
    // The same message again names the same nonce; the next one another.
    let again = service::login(&request.content_type, body, now()).unwrap();
    assert_eq!(
        again.login.check(PASSWORD, true, now()).unwrap(),
        Some(once.clone())
    );
    let next = signed_question(&others, "FlowSoap12", PasswordForm::Digest);
    let next = service::login(&next.content_type, next.body.as_bytes(), now()).unwrap();
    assert_ne!(next.login.check(PASSWORD, true, now()).unwrap(), Some(once));

    // Let in by its login, the question is read with the login in it.
    let asked = service
        .question(&request.content_type, None, body, Entry::Login)
        .unwrap();
    assert_eq!(asked.input["pesel"], json!("85010100000"));

    let plain = signed_question(&others, "FlowSoap11", PasswordForm::Text);
    let soap_action = plain.soap_action.as_deref();
    let signed = service::login(&plain.content_type, plain.body.as_bytes(), now()).unwrap();
    assert_eq!(signed.login.check(PASSWORD, true, now()), Ok(None));
    assert_eq!(
        signed.login.check("haslo-izby-2025", true, now()),
        Err(LoginError::Failed)
    );
    assert!(service
        .question(
            &plain.content_type,
            soap_action,
            plain.body.as_bytes(),
            Entry::Login
        )
        .is_ok());
}

#[test]
fn a_digest_made_the_way_zeep_makes_it_is_taken() {
    // Nonce `0123456789abcdef`; the digest computed apart, with Python's
    // hashlib, over the nonce, the time as written and the password.
    let header = "<wsse:Security xmlns:wsse=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd\"><wsse:UsernameToken>\
         <wsse:Username>izba</wsse:Username>\
         <wsse:Password Type=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest\">oyKVhBkM0jpV/56qGcqimJCNX7M=</wsse:Password>\
         <wsse:Nonce EncodingType=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary\">MDEyMzQ1Njc4OWFiY2RlZg==</wsse:Nonce>\
         <wsu:Created xmlns:wsu=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd\">2026-12-24T10:00:00+00:00</wsu:Created>\
         </wsse:UsernameToken></wsse:Security>";
    let signed = service::login(XML_11, envelope_11(header, RUN).as_bytes(), now()).unwrap();
    let once = signed.login.check(PASSWORD, true, now()).unwrap().unwrap();
    assert_eq!(once.key, "aecea82fa9d41ee8a9384c6b1754edce2df6292b");
    assert_eq!(
        signed.login.check("haslo-izby-2025", true, now()),
        Err(LoginError::Failed)
    );
}

#[test]
fn a_login_the_service_cannot_take_is_refused_with_the_fault_of_ws_security() {
    const WSSE: &str = "xmlns:wsse=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd\"";
    const WSU: &str = "xmlns:wsu=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd\"";
    let token = |inside: &str| {
        format!("<wsse:Security {WSSE}><wsse:UsernameToken><wsse:Username>izba</wsse:Username>{inside}</wsse:UsernameToken></wsse:Security>")
    };
    let refused_with =
        |header: &str| match service::login(XML_11, envelope_11(header, RUN).as_bytes(), now()) {
            Ok(signed) => panic!("taken: {signed:?}"),
            Err(refused) => refused,
        };
    let code = |refused: &Refused| {
        let answer = service::refused_unnamed(refused);
        // Nothing says which service was asked.
        assert!(!answer.body.contains("przyjecie"), "{}", answer.body);
        let code = answer.body.split_once("<faultcode>").unwrap().1;
        code.split_once("</faultcode>").unwrap().0.to_string()
    };
    let digest = "<wsse:Password Type=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest\">oyKVhBkM0jpV/56qGcqimJCNX7M=</wsse:Password>";
    let cases = [
        ("".to_string(), LoginError::Missing, "wsse:InvalidSecurity"),
        (
            format!("<wsse:Security {WSSE}><ds:Signature xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\"/></wsse:Security>"),
            LoginError::Unsupported,
            "wsse:UnsupportedSecurityToken",
        ),
        (
            token("<wsse:Password Type=\"urn:inny#Haslo\">x</wsse:Password>"),
            LoginError::Unsupported,
            "wsse:UnsupportedSecurityToken",
        ),
        (token(digest), LoginError::Malformed, "wsse:InvalidSecurityToken"),
        (token(""), LoginError::Malformed, "wsse:InvalidSecurityToken"),
        (
            format!("<wsse:Security {WSSE}><wsu:Timestamp {WSU}><wsu:Created>2026-12-24T09:00:00Z</wsu:Created><wsu:Expires>2026-12-24T09:05:00Z</wsu:Expires></wsu:Timestamp></wsse:Security>"),
            LoginError::Expired,
            "wsse:MessageExpired",
        ),
        (
            format!("{}{}", token("<wsse:Password>a</wsse:Password>"), token("<wsse:Password>b</wsse:Password>")),
            LoginError::Unsupported,
            "wsse:UnsupportedSecurityToken",
        ),
    ];
    for (header, error, expected) in cases {
        let refused = refused_with(&header);
        assert_eq!(refused.refusal, Refusal::Login(error), "{header}");
        assert_eq!(code(&refused), expected, "{header}");
    }

    let wrong = token("<wsse:Password>zle-haslo</wsse:Password>");
    let signed = service::login(XML_11, envelope_11(&wrong, RUN).as_bytes(), now()).unwrap();
    let failed = signed.login.check(PASSWORD, true, now()).unwrap_err();
    let answer = service::refused_unnamed(&signed.refused(failed));
    assert!(answer
        .body
        .contains("<faultcode>wsse:FailedAuthentication</faultcode>"));
    assert!(!answer.body.contains("zle-haslo") && !answer.body.contains(PASSWORD));
    let answer = service::refused_unnamed(&signed.refused(LoginError::Replayed));
    assert!(answer.body.contains("Nonce of its own"), "{}", answer.body);

    let body12 = envelope_11("", RUN).replace(
        "http://schemas.xmlsoap.org/soap/envelope/",
        "http://www.w3.org/2003/05/soap-envelope",
    );
    let refused = service::login("application/soap+xml", body12.as_bytes(), now()).unwrap_err();
    let answer = service::refused_unnamed(&refused);
    assert_eq!(answer.status, 400);
    assert!(
        answer
            .body
            .contains("<soap:Value>wsse:InvalidSecurity</soap:Value>"),
        "{}",
        answer.body
    );
}

#[test]
fn a_failed_flow_gives_a_fault_with_a_sentence_and_the_number_of_the_event_only() {
    let service = service();
    let others = as_read_by_others(&service);
    let request = question(
        &others,
        "FlowSoap12",
        &json!({"pesel": "1", "data_przyjecia": "2026-12-24"}),
        Some("urn:uuid:p-3"),
    );
    let asked = asked(&service, &request.content_type, None, &request.body);
    let failure = Failure {
        about_request: false,
        reason: "the flow did not complete",
        event: Some("ev-7f3a"),
    };
    let answer = service.failed(&asked, &failure);
    assert_eq!(answer.status, 500);
    let operation = others
        .endpoint("FlowSoap12")
        .unwrap()
        .operation("Run")
        .unwrap();
    let reply = message::reply(
        &others.types,
        operation,
        &answer.content_type,
        answer.body.as_bytes(),
        Question::Known(Some("urn:uuid:p-3")),
        now(),
    )
    .unwrap();
    let Reply::Fault(fault) = reply else {
        panic!("{reply:?}")
    };
    assert_eq!(
        fault,
        Fault {
            code: "Receiver".into(),
            about_request: false,
            reason: "the flow did not complete".into(),
            detail: json!({"Failure": {"event": "ev-7f3a"}}),
        }
    );
    let wrong = Failure {
        about_request: true,
        reason: "the data do not match the description: pesel",
        event: None,
    };
    let answer = service.failed(&asked, &wrong);
    assert_eq!(answer.status, 400);
    assert!(!answer.body.contains("Detail"));
}
