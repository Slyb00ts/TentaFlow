//! Whole conversations with the kinds of services people meet: ASP.NET, WCF
//! and Apache CXF. The descriptions in `data` have their shape; everything in
//! them is made up.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use tentaflow_soap::files::{DescriptionError, Files};
use tentaflow_soap::message::{
    self, Fault, Options, Question, Reply, ReplyError, Request, RequestError, Version,
};
use tentaflow_soap::policy::PasswordForm;
use tentaflow_soap::value::{Reason, ValueError};
use tentaflow_soap::wsdl::{Description, Endpoint, Operation};
use url::Url;

const HOST: &str = "https://opis.example/";

/// Reads a description the way it is read from a server: one file, then every
/// file it asks for.
fn description(start: &str) -> Description {
    let bytes = |url: &Url| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        std::fs::read(path.join(url.path().trim_start_matches('/'))).unwrap()
    };
    let url = Url::parse(HOST).unwrap().join(start).unwrap();
    let mut files = Files::at(url.clone(), &bytes(&url), None).unwrap();
    while let Some(url) = files.wanted() {
        files.add(url.clone(), &bytes(&url), Some("utf-8")).unwrap();
    }
    Description::read(files.complete().unwrap()).unwrap()
}

fn now() -> DateTime<Utc> {
    "2026-12-23T10:00:00Z".parse().unwrap()
}

struct Service {
    description: Description,
    to: Url,
}

impl Service {
    fn of(start: &str) -> Self {
        Service {
            description: description(start),
            to: Url::parse("https://szpital.example/usluga").unwrap(),
        }
    }

    fn call(&self, port: &str, name: &str) -> (&Endpoint, &Operation) {
        let endpoint = self.description.endpoint(port).unwrap();
        (endpoint, endpoint.operation(name).unwrap())
    }

    fn request(&self, port: &str, name: &str, value: Value) -> Result<Request, RequestError> {
        let (endpoint, operation) = self.call(port, name);
        let options = Options {
            to: &self.to,
            credentials: None,
            timestamp: false,
            message_id: None,
            reply_to: None,
            now: now(),
        };
        message::request(
            &self.description.types,
            endpoint,
            operation,
            &value,
            &options,
        )
    }

    fn refusal(&self, port: &str, name: &str, value: Value) -> (String, Reason) {
        match self.request(port, name, value) {
            Err(RequestError::Value(ValueError { field, reason })) => (field, reason),
            Err(other) => panic!("{other}"),
            Ok(request) => panic!("{}", request.body),
        }
    }

    fn reply(&self, port: &str, name: &str, kind: &str, text: &str) -> Result<Reply, ReplyError> {
        let (_, operation) = self.call(port, name);
        let question = Question::Known(Some("urn:uuid:1"));
        message::reply(
            &self.description.types,
            operation,
            kind,
            text.as_bytes(),
            question,
            now(),
        )
    }

    fn fields(&self, port: &str, name: &str) -> Vec<String> {
        let (_, operation) = self.call(port, name);
        let fields = operation.input.fields(&self.description.types);
        let line = |field: &tentaflow_soap::value::Field| {
            let required = if field.required { "!" } else { "" };
            format!("{}{required}: {}", field.name, field.kind)
        };
        fields.iter().map(line).collect()
    }
}

fn envelope(version: Version, header: &str, body: &str) -> String {
    let ns = version.ns();
    format!("<s:Envelope xmlns:s=\"{ns}\"><s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>")
}

const XML: &str = "text/xml; charset=utf-8";

// ----- ASP.NET -----

#[test]
fn an_asp_net_description_says_what_the_service_does() {
    let service = Service::of("pacjenci.wsdl");
    let ports: Vec<_> = service
        .description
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
    // The third port is plain HTTP without SOAP.
    let address = "https://szpital.example/pacjenci.asmx";
    assert_eq!(
        ports,
        [
            ("PacjenciSoap", "1.1", address),
            ("PacjenciSoap12", "1.2", address)
        ]
    );
    let (endpoint, operation) = service.call("", "ZnajdzPacjenta");
    assert_eq!(endpoint.doc, "Rejestr pacjentów");
    assert_eq!(operation.doc, "Szuka pacjenta po numerze PESEL.");
    assert_eq!(
        service.fields("", "ZnajdzPacjenta"),
        [
            "pesel!: string",
            "dataWizyty: date",
            "oddzial: integer",
            "tylkoAktywni: boolean",
            "_headers.Dostep: object",
            "_headers.Dostep.Jednostka: string",
        ]
    );
    let fields = operation.input.fields(&service.description.types);
    assert_eq!(fields[0].doc, "PESEL pacjenta");
    assert!(service.fields("", "Wersja").is_empty());
}

#[test]
fn a_request_is_exactly_what_the_description_asks_for() {
    let service = Service::of("pacjenci.wsdl");
    let value = json!({
        "pesel": "02270803628",
        "dataWizyty": "",
        "oddzial": null,
        "tylkoAktywni": true,
        "_headers": {"Dostep": {"Jednostka": "Izba <1> & \"2\""}},
    });
    let request = service
        .request("PacjenciSoap", "ZnajdzPacjenta", value.clone())
        .unwrap();
    assert_eq!(request.content_type, "text/xml; charset=utf-8");
    assert_eq!(
        request.soap_action.as_deref(),
        Some("\"http://szpital.example/pacjenci/ZnajdzPacjenta\"")
    );
    assert_eq!(
        request.body,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         xmlns:n2=\"http://szpital.example/pacjenci/\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\
         <soap:Header><n2:Dostep><n2:Jednostka>Izba &lt;1&gt; &amp; &quot;2&quot;</n2:Jednostka></n2:Dostep></soap:Header>\
         <soap:Body><n2:ZnajdzPacjenta><n2:pesel>02270803628</n2:pesel><n2:oddzial xsi:nil=\"true\"/>\
         <n2:tylkoAktywni>true</n2:tylkoAktywni></n2:ZnajdzPacjenta></soap:Body></soap:Envelope>"
    );
    // What the schema check gets: no namespaces and nothing that is empty on purpose.
    assert_eq!(
        request.checks[0].document,
        "<ZnajdzPacjenta><pesel>02270803628</pesel><tylkoAktywni>true</tylkoAktywni></ZnajdzPacjenta>"
    );
    let newer = service
        .request("PacjenciSoap12", "ZnajdzPacjenta", value)
        .unwrap();
    assert_eq!(newer.soap_action, None);
    assert_eq!(
        newer.content_type,
        "application/soap+xml; charset=utf-8; action=\"http://szpital.example/pacjenci/ZnajdzPacjenta\""
    );
    assert!(newer
        .body
        .contains("http://www.w3.org/2003/05/soap-envelope"));
}

#[test]
fn a_value_that_does_not_fit_names_its_field() {
    let service = Service::of("pacjenci.wsdl");
    let refusal = |value| service.refusal("", "ZnajdzPacjenta", value);
    let own = |field: &str, reason| (field.to_string(), reason);
    assert_eq!(refusal(json!({})), own("pesel", Reason::Missing));
    assert_eq!(
        refusal(json!({"pesel": "1", "imie": "Jan"})),
        own("imie", Reason::Unknown)
    );
    assert_eq!(
        refusal(json!({"pesel": ["1", "2"]})),
        own("pesel", Reason::OneValue)
    );
    assert_eq!(
        refusal(json!({"pesel": {"a": 1}})),
        own("pesel", Reason::Plain)
    );
    assert_eq!(refusal(json!("02270803628")), own("", Reason::Fields));
    assert_eq!(
        refusal(json!({"pesel": "1", "_headers": {"Haslo": "x"}})),
        own("_headers.Haslo", Reason::Unknown)
    );
    assert_eq!(
        service.refusal("", "Wersja", json!({"a": 1})),
        own("a", Reason::Unknown)
    );
}

#[test]
fn an_answer_becomes_plain_data() {
    let service = Service::of("pacjenci.wsdl");
    let answer = envelope(
        Version::Soap11,
        "",
        "<ZnajdzPacjentaResponse xmlns=\"http://szpital.example/pacjenci/\" \
         xmlns:i=\"http://www.w3.org/2001/XMLSchema-instance\"><ZnajdzPacjentaResult>\
         <Pacjent id=\"17\"><Imie>Anna</Imie><Nazwisko>Kowal&amp;ska</Nazwisko><Plec>K</Plec><Waga>61.50</Waga>\
         <Telefony><string>600 100 200</string><string i:nil=\"true\"/></Telefony>\
         <Opiekun id=\"0018\"><Plec>M</Plec><Waga>1234567890.1234567</Waga></Opiekun><Nowe><a>1</a></Nowe></Pacjent>\
         <Pacjent i:nil=\"true\"/></ZnajdzPacjentaResult></ZnajdzPacjentaResponse>",
    );
    let reply = service
        .reply("PacjenciSoap", "ZnajdzPacjenta", XML, &answer)
        .unwrap();
    let expected = json!({"ZnajdzPacjentaResult": [
        {
            "id": 17,
            "Imie": "Anna",
            "Nazwisko": "Kowal&ska",
            "Plec": "K",
            "Waga": 61.5,
            "Telefony": ["600 100 200", null],
            // Nothing is lost: neither the zeros nor the last digits.
            "Opiekun": {"id": "0018", "Plec": "M", "Waga": "1234567890.1234567"},
            "Nowe": "<a xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
                     xmlns:i=\"http://www.w3.org/2001/XMLSchema-instance\" \
                     xmlns=\"http://szpital.example/pacjenci/\">1</a>",
        },
        null,
    ]});
    let Reply::Answer(answer) = reply else {
        panic!("{reply:?}");
    };
    // The order of the namespaces in ready-made XML is not a promise.
    let person = |value: &Value| {
        let mut person = value["ZnajdzPacjentaResult"][0].clone();
        let xml = person.as_object_mut().unwrap().remove("Nowe").unwrap();
        let mut words: Vec<_> = xml
            .as_str()
            .unwrap()
            .split([' ', '>'])
            .map(str::to_string)
            .collect();
        words.sort();
        (person, words)
    };
    assert_eq!(person(&answer), person(&expected));
    assert_eq!(answer["ZnajdzPacjentaResult"][1], Value::Null);
}

#[test]
fn a_list_goes_out_the_way_it_came_in() {
    let service = Service::of("wcf/service.wsdl");
    let value = json!({"zlecenie": {
        "Badania": [{"Kod": "MORF", "Ile": 2.0}, {"Kod": null}],
        "Pilne": false,
        "Skan": "AAEC",
    }});
    let request = service.request("", "Zlec", value).unwrap();
    let body = request.body.split_once("Body>").unwrap().1;
    assert_eq!(
        body,
        "<n1:Zlec><n1:zlecenie><n4:Badania><n4:Badanie><n4:Kod>MORF</n4:Kod><n4:Ile>2</n4:Ile></n4:Badanie>\
         <n4:Badanie><n4:Kod xsi:nil=\"true\"/></n4:Badanie></n4:Badania><n4:Pilne>false</n4:Pilne>\
         <n4:Skan>AAEC</n4:Skan></n1:zlecenie></n1:Zlec></soap:Body></soap:Envelope>"
            .replace("n1:", &prefix(&request.body, "http://lab.example/badania"))
            .replace("n4:", &prefix(&request.body, "http://schemas.example/Lab.Dane"))
    );
}

fn prefix(document: &str, ns: &str) -> String {
    let before = document.split_once(&format!("=\"{ns}\"")).unwrap().0;
    format!("{}:", before.rsplit_once("xmlns:").unwrap().1)
}

// ----- WCF -----

#[test]
fn a_wcf_description_in_four_files_says_what_the_service_asks_for() {
    let service = Service::of("wcf/service.wsdl");
    let (endpoint, operation) = service.call("", "Zlec");
    assert_eq!(endpoint.version, Version::Soap12);
    assert_eq!(operation.action, "http://lab.example/badania/IBadania/Zlec");
    let needs = &endpoint.needs;
    assert!(
        needs.addressing && needs.https && needs.timestamp,
        "{needs:?}"
    );
    assert_eq!(needs.password, Some(PasswordForm::Text));
    // The connection is the protection here.
    assert!(
        !needs.signature && !needs.encryption && needs.other.is_empty(),
        "{needs:?}"
    );
    assert_eq!(needs.algorithms.as_deref(), Some("Basic256Sha256"));
    assert_eq!(endpoint.operation("Zapomnij").unwrap().output, None);
    assert_eq!(
        service.fields("", "Zlec"),
        [
            "zlecenie: object",
            "zlecenie.Badania: array",
            "zlecenie.Pilne: boolean",
            "zlecenie.Termin: date-time",
            "zlecenie.Skan: byte",
        ]
    );
}

#[test]
fn a_fault_says_who_is_to_blame_and_why() {
    let service = Service::of("wcf/service.wsdl");
    let answer = envelope(
        Version::Soap12,
        "",
        "<s:Fault><s:Code><s:Value>s:Sender</s:Value><s:Subcode><s:Value xmlns:a=\"urn:a\">a:Odmowa</s:Value></s:Subcode></s:Code>\
         <s:Reason><s:Text xml:lang=\"pl-PL\">Brak\n skierowania</s:Text></s:Reason>\
         <s:Detail><Odmowa xmlns=\"http://schemas.example/Lab.Dane\"><Numer>7</Numer><Powod>skierowanie wygasło</Powod></Odmowa></s:Detail></s:Fault>",
    );
    let reply = service
        .reply("", "Zlec", "application/soap+xml", &answer)
        .unwrap();
    assert_eq!(
        reply,
        Reply::Fault(Fault {
            code: "Odmowa".into(),
            about_request: true,
            reason: "Brak skierowania".into(),
            detail: json!({"Odmowa": {"Numer": 7, "Powod": "skierowanie wygasło"}}),
        })
    );
    // The older version, from a service that keeps to nothing it declared.
    let service = Service::of("pacjenci.wsdl");
    let fault = |code: &str, detail: &str| {
        let body = format!(
            "<s:Fault><faultcode>{code}</faultcode><faultstring>Błąd bazy</faultstring>{detail}</s:Fault>"
        );
        match service.reply("", "Wersja", XML, &envelope(Version::Soap11, "", &body)) {
            Ok(Reply::Fault(fault)) => (fault.code, fault.about_request, fault.detail),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(fault("s:Server", ""), ("Server".into(), false, json!({})));
    assert_eq!(
        fault("s:Client.Dane", "<detail>zły numer</detail>"),
        ("Client.Dane".into(), true, json!("zły numer"))
    );
}

#[test]
fn an_answer_to_another_question_is_refused() {
    let service = Service::of("wcf/service.wsdl");
    let (_, operation) = service.call("", "Zlec");
    let answer = |id: &str| {
        envelope(
            Version::Soap12,
            &format!(
                "<a:Action s:mustUnderstand=\"1\" xmlns:a=\"http://www.w3.org/2005/08/addressing\">x</a:Action>\
                 <a:RelatesTo xmlns:a=\"http://www.w3.org/2005/08/addressing\">{id}</a:RelatesTo>"
            ),
            "<ZlecResponse xmlns=\"http://lab.example/badania\"><ZlecResult>12</ZlecResult></ZlecResponse>",
        )
    };
    let read = |text: &str, question| {
        message::reply(
            &service.description.types,
            operation,
            XML,
            text.as_bytes(),
            question,
            now(),
        )
    };
    let known = Question::Known(Some("urn:uuid:1"));
    let ours = Ok(Reply::Answer(json!({"ZlecResult": 12})));
    assert_eq!(read(&answer("urn:uuid:1"), known), ours);
    assert_eq!(read(&answer("urn:uuid:2"), known), Err(ReplyError::NotOurs));
    assert_eq!(
        read(&answer("urn:uuid:1"), Question::Named("urn:uuid:1")),
        ours
    );
    // An answer that comes on its own has to say what it answers.
    let silent = envelope(
        Version::Soap12,
        "",
        "<ZlecResponse xmlns=\"http://lab.example/badania\"/>",
    );
    assert_eq!(
        read(&silent, Question::Named("urn:uuid:1")),
        Err(ReplyError::NotOurs)
    );
    assert_eq!(read(&silent, known), Ok(Reply::Answer(json!({}))));
}

#[test]
fn an_answer_nobody_promised_is_read_all_the_same() {
    let service = Service::of("wcf/service.wsdl");
    let text = envelope(Version::Soap12, "", "<Gotowe xmlns=\"urn:x\">tak</Gotowe>");
    assert_eq!(
        service.reply("", "Zapomnij", XML, &text),
        Ok(Reply::Answer(json!({"Gotowe": "tak"})))
    );
}

#[test]
fn addressing_and_a_password_stand_in_the_header() {
    let service = Service::of("wcf/service.wsdl");
    let (endpoint, operation) = service.call("", "Zapomnij");
    let options = Options {
        to: &service.to,
        credentials: Some(tentaflow_soap::security::Credentials {
            username: "rejestracja",
            password: "zmyslone",
            form: PasswordForm::Text,
        }),
        timestamp: true,
        message_id: Some("urn:uuid:7"),
        reply_to: None,
        now: now(),
    };
    let types = &service.description.types;
    let request =
        message::request(types, endpoint, operation, &json!({"numer": 5}), &options).unwrap();
    for part in [
        "<wsa:Action>http://lab.example/badania/IBadania/Zapomnij</wsa:Action>",
        "<wsa:MessageID>urn:uuid:7</wsa:MessageID>",
        "<wsa:Address>http://www.w3.org/2005/08/addressing/anonymous</wsa:Address>",
        "<wsa:To>https://szpital.example/usluga</wsa:To>",
        "<wsu:Created>2026-12-23T10:00:00.000Z</wsu:Created><wsu:Expires>2026-12-23T10:05:00.000Z</wsu:Expires>",
        "<wsse:Username>rejestracja</wsse:Username>",
    ] {
        assert!(request.body.contains(part), "{part} in {}", request.body);
    }
}

// ----- Apache CXF -----

#[test]
fn a_cxf_description_leaves_out_only_what_nobody_can_call() {
    let service = Service::of("cxf/recepty.wsdl");
    let endpoint = &service.description.endpoints[0];
    let names: Vec<_> = endpoint
        .operations
        .iter()
        .map(|operation| operation.name.as_str())
        .collect();
    assert_eq!(names, ["wystaw", "stan"]);
    assert_eq!(endpoint.skipped, ["stary"]);
    let needs = &endpoint.needs;
    assert!(
        needs.signature && needs.encryption && needs.timestamp,
        "{needs:?}"
    );
    // Offered, not demanded.
    assert!(!needs.addressing);
    assert_eq!(needs.algorithms.as_deref(), Some("Basic256Sha256Rsa15"));
    assert_eq!(
        endpoint.operations[0].action,
        "urn:recepty:v1:Recepty:wystaw"
    );
    assert_eq!(
        endpoint.operations[1].action,
        "urn:recepty:v1:Recepty:stanRequest"
    );
    assert_eq!(
        service.fields("", "wystaw"),
        [
            "recepta: object",
            "recepta.pesel: string",
            "recepta.dokument: string",
            "recepta.kraj: string",
            "recepta.lek: array",
            "recepta.uwagi: xml",
            "recepta._xml: xml",
        ]
    );
}

#[test]
fn alternatives_attributes_and_ready_made_xml() {
    let service = Service::of("cxf/recepty.wsdl");
    let body = |recipe: Value| {
        let request = service.request("", "wystaw", json!({"recepta": recipe}));
        let body = request
            .unwrap()
            .body
            .split_once("<recepta>")
            .unwrap()
            .1
            .to_string();
        body.split_once("</recepta>").unwrap().0.to_string()
    };
    assert_eq!(
        body(
            json!({"dokument": "AB1", "kraj": "CZ", "lek": [{"value": "Lek 1", "kod": "7", "ilosc": 2}]})
        ),
        "<dokument>AB1</dokument><kraj>CZ</kraj><lek kod=\"7\" ilosc=\"2\">Lek 1</lek>"
    );
    assert_eq!(
        body(json!({
            "pesel": "1",
            "lek": {"value": "x", "kod": "7"},
            "uwagi": "<b xmlns=\"urn:u\">pilne</b>",
            "_xml": "<?xml version=\"1.0\"?><z:a xmlns:z=\"urn:z\"/>",
        })),
        "<pesel>1</pesel><lek kod=\"7\">x</lek><uwagi><b xmlns=\"urn:u\">pilne</b></uwagi><z:a xmlns:z=\"urn:z\"/>"
    );
    assert_eq!(
        body(json!({"pesel": "1", "lek": [{"value": "x", "kod": "7"}], "uwagi": "wynik < 5"})),
        "<pesel>1</pesel><lek kod=\"7\">x</lek><uwagi>wynik &lt; 5</uwagi>"
    );
    let refusal = |recipe: Value| service.refusal("", "wystaw", json!({"recepta": recipe}));
    let lek = json!([{"value": "x", "kod": "7"}]);
    let own = |field: &str, reason| (field.to_string(), reason);
    assert_eq!(
        refusal(json!({"lek": lek})),
        own("recepta.pesel | dokument | kraj", Reason::Missing)
    );
    assert_eq!(
        refusal(json!({"pesel": "1", "kraj": "CZ", "lek": lek})),
        own("recepta.kraj", Reason::NotTogether)
    );
    assert_eq!(
        refusal(json!({"dokument": "1", "lek": lek})),
        own("recepta.kraj", Reason::Missing)
    );
    assert_eq!(
        refusal(json!({"pesel": "1"})),
        own("recepta.lek", Reason::Missing)
    );
    assert_eq!(
        refusal(json!({"pesel": "1", "lek": [{"value": "x"}]})),
        own("recepta.lek.kod", Reason::Missing)
    );
    for bad in [
        "<a>",
        "<a/><b>",
        "<z:a/>",
        "<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>",
        "</x><y>",
    ] {
        assert_eq!(
            refusal(json!({"pesel": "1", "lek": lek, "uwagi": bad})),
            own("recepta.uwagi", Reason::Xml),
            "{bad}"
        );
    }
}

#[test]
fn an_rpc_call_wraps_its_parameters() {
    let service = Service::of("cxf/recepty.wsdl");
    let request = service
        .request("", "stan", json!({"numer": "12", "szczegoly": true}))
        .unwrap();
    let ns = prefix(&request.body, "urn:recepty:rpc");
    let expected = format!("<{ns}stan><numer>12</numer><szczegoly>true</szczegoly></{ns}stan>");
    assert!(request.body.contains(&expected), "{}", request.body);
    let answer = envelope(
        Version::Soap11,
        "",
        "<r:stanResponse xmlns:r=\"urn:recepty:rpc\"><wynik><pesel>1</pesel><lek kod=\"7\">x</lek>\
         <uwagi><b>a</b></uwagi><o:nowe xmlns:o=\"urn:o\"/></wynik></r:stanResponse>",
    );
    let Ok(Reply::Answer(answer)) = service.reply("", "stan", XML, &answer) else {
        panic!("no answer");
    };
    let result = &answer["wynik"];
    assert_eq!(result["pesel"], "1");
    assert_eq!(result["lek"], json!([{"value": "x", "kod": "7"}]));
    assert!(
        result["uwagi"].as_str().unwrap().ends_with(">a</b>"),
        "{result}"
    );
    assert!(
        result["_xml"].as_str().unwrap().starts_with("<o:nowe"),
        "{result}"
    );
    // What came can be sent on as it is.
    service
        .request("", "wystaw", json!({"recepta": result}))
        .unwrap();
}

// ----- answers that are not what they should be -----

#[test]
fn a_bad_answer_is_refused_with_its_reason() {
    let service = Service::of("pacjenci.wsdl");
    let read = |kind: &str, text: &str| service.reply("", "Wersja", kind, text);
    let good = "<WersjaResponse xmlns=\"http://szpital.example/pacjenci/\"/>";
    let soap = |header: &str, body: &str| envelope(Version::Soap11, header, body);
    assert_eq!(read(XML, &soap("", good)), Ok(Reply::Answer(json!({}))));
    assert_eq!(read(XML, "  \n"), Err(ReplyError::Empty));
    assert_eq!(
        read("text/html", "<!DOCTYPE html><html><p>404"),
        Err(ReplyError::NotSoap)
    );
    assert_eq!(read(XML, "<Envelope/>"), Err(ReplyError::NotSoap));
    assert_eq!(read(XML, "<html/>"), Err(ReplyError::NotSoap));
    assert!(matches!(read(XML, "<s:Envelope"), Err(ReplyError::Read(_))));
    assert_eq!(
        read("multipart/related; type=\"application/xop+xml\"", "--a"),
        Err(ReplyError::Attachments)
    );
    let dtd = format!(
        "<!DOCTYPE s [<!ENTITY x SYSTEM \"file:///etc/passwd\">]>{}",
        soap("", good)
    );
    assert!(matches!(read(XML, &dtd), Err(ReplyError::Read(_))));
    let second = soap("", good).replace("</s:Envelope>", "<s:Body/></s:Envelope>");
    assert_eq!(read(XML, &second), Err(ReplyError::NotSoap));
    assert_eq!(
        read(XML, &soap("", "<Inne/>")),
        Err(ReplyError::Other {
            expected: "WersjaResponse".into(),
            found: "Inne".into()
        })
    );
    assert_eq!(
        read(
            XML,
            &soap(
                "<t:Transakcja xmlns:t=\"urn:t\" s:mustUnderstand=\"1\"/>",
                good
            )
        ),
        Err(ReplyError::MustUnderstand("Transakcja".into()))
    );
    assert!(read(XML, &soap("<t:Transakcja xmlns:t=\"urn:t\"/>", good)).is_ok());
    let deep = format!("{}{}", "<a>".repeat(200), "</a>".repeat(200));
    assert!(matches!(
        read(XML, &soap("", &deep)),
        Err(ReplyError::Read(_))
    ));
}

#[test]
fn a_description_without_soap_says_so() {
    let plain = "<definitions xmlns=\"http://schemas.xmlsoap.org/wsdl/\"><service name=\"a\"/></definitions>";
    let files = Files::uploaded("a.wsdl", plain.as_bytes()).unwrap();
    let read = Description::read(files.complete().unwrap());
    assert_eq!(read, Err(DescriptionError::NoSoap));
}
