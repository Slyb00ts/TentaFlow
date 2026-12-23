//! Small files made to cost a lot. Each is read or refused at once, and what is
//! wrong in one corner of a description leaves the rest of it usable.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use serde_json::json;
use tentaflow_soap::files::{DescriptionError, Files};
use tentaflow_soap::message::{self, Options, Question, Reply, ReplyError};
use tentaflow_soap::policy::PasswordForm;
use tentaflow_soap::read::ReadError;
use tentaflow_soap::schema::Type;
use tentaflow_soap::wsdl::{Description, Operation};
use url::Url;

fn quickly<T>(work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let done = work();
    let took = start.elapsed();
    // Without optimization, next to other builds, the same work may take a
    // while; what grows without an end takes far longer than this.
    let limit = if cfg!(debug_assertions) { 30 } else { 1 };
    assert!(took < Duration::from_secs(limit), "it took {took:?}");
    done
}

/// A service with one operation, `Ask`, whose question and answer are the
/// elements `Ask` and `AskResponse` of `schema`.
fn service(schema: &str) -> String {
    wsdl(schema, "", &operation("Ask"), &binding("Ask"), &port("P"))
}

fn wsdl(schema: &str, policies: &str, operations: &str, bindings: &str, ports: &str) -> String {
    format!(
        "<definitions xmlns=\"http://schemas.xmlsoap.org/wsdl/\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\" \
         xmlns:soap=\"http://schemas.xmlsoap.org/wsdl/soap/\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" \
         xmlns:wsp=\"http://www.w3.org/ns/ws-policy\" \
         xmlns:sp=\"http://docs.oasis-open.org/ws-sx/ws-securitypolicy/200702\" \
         xmlns:u=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd\">\
         {policies}<types><xs:schema targetNamespace=\"urn:t\">{schema}</xs:schema></types>\
         <message name=\"In\"><part name=\"p\" element=\"t:Ask\"/></message>\
         <message name=\"Out\"><part name=\"p\" element=\"t:AskResponse\"/></message>\
         <portType name=\"I\">{operations}</portType>\
         <binding name=\"B\" type=\"t:I\"><wsp:PolicyReference URI=\"#start\"/>\
         <soap:binding transport=\"http://schemas.xmlsoap.org/soap/http\"/>{bindings}</binding>\
         <service name=\"S\">{ports}</service></definitions>"
    )
}

fn operation(name: &str) -> String {
    format!(
        "<operation name=\"{name}\"><input message=\"t:In\"/><output message=\"t:Out\"/></operation>"
    )
}

fn binding(name: &str) -> String {
    let body = "<soap:body use=\"literal\"/>";
    format!("<operation name=\"{name}\"><input>{body}</input><output>{body}</output></operation>")
}

fn port(name: &str) -> String {
    format!(
        "<port name=\"{name}\" binding=\"t:B\"><soap:address location=\"https://a.example/\"/></port>"
    )
}

/// The two elements of a message, of which only the first matters.
fn asking(ty: &str) -> String {
    format!("<xs:element name=\"Ask\" type=\"{ty}\"/><xs:element name=\"AskResponse\" type=\"xs:string\"/>")
}

fn read(text: &str) -> Result<Description, DescriptionError> {
    let files = Files::uploaded("a.wsdl", text.as_bytes())?;
    Description::read(files.complete()?)
}

#[test]
fn groups_that_use_each_other_many_times_are_refused() {
    let mut schema = asking("t:T");
    schema += "<xs:complexType name=\"T\"><xs:group ref=\"t:G0\"/></xs:complexType>";
    for n in 0..14 {
        let next = format!("<xs:group ref=\"t:G{}\"/>", n + 1);
        let _ = write!(
            schema,
            "<xs:group name=\"G{n}\"><xs:sequence>{next}{next}{next}{next}</xs:sequence></xs:group>"
        );
    }
    schema +=
        "<xs:group name=\"G14\"><xs:sequence><xs:element name=\"a\"/></xs:sequence></xs:group>";
    let text = service(&schema);
    assert!(text.len() < 8_000);
    assert_eq!(quickly(|| read(&text)), Err(DescriptionError::TooLarge));
}

#[test]
fn attribute_groups_that_use_each_other_twice_are_refused() {
    let mut schema = asking("t:T");
    schema += "<xs:complexType name=\"T\"><xs:attributeGroup ref=\"t:G0\"/></xs:complexType>";
    for n in 0..30 {
        let next = format!("<xs:attributeGroup ref=\"t:G{}\"/>", n + 1);
        let _ = write!(
            schema,
            "<xs:attributeGroup name=\"G{n}\">{next}{next}</xs:attributeGroup>"
        );
    }
    schema += "<xs:attributeGroup name=\"G30\"/>";
    let text = service(&schema);
    assert_eq!(quickly(|| read(&text)), Err(DescriptionError::TooLarge));
}

/// Types with a plain value and attributes, each built on the one before.
#[test]
fn a_long_chain_of_types_costs_as_much_as_it_is_long() {
    let chain = |length: usize| {
        let mut schema = asking("t:T0");
        for n in 0..length {
            let base = match n + 1 == length {
                true => "xs:string".to_string(),
                false => format!("t:T{}", n + 1),
            };
            let _ = write!(
                schema,
                "<xs:complexType name=\"T{n}\"><xs:simpleContent><xs:extension base=\"{base}\">\
                 <xs:attribute name=\"a{n}\"/></xs:extension></xs:simpleContent></xs:complexType>"
            );
        }
        let description = quickly(|| read(&service(&schema))).unwrap();
        let operation = &description.endpoints[0].operations[0];
        operation.input.fields(&description.types).len()
    };
    assert_eq!(
        chain(30),
        32,
        "the element, thirty attributes and the value"
    );
    assert_eq!(chain(200), 1, "ready-made XML instead");
}

#[test]
fn many_types_that_repeat_a_large_one_are_refused() {
    let mut schema = asking("t:Base");
    schema += "<xs:complexType name=\"Base\"><xs:sequence>";
    for n in 0..2_000 {
        let _ = write!(schema, "<xs:element name=\"e{n}\" type=\"t:T{n}\"/>");
    }
    schema += "</xs:sequence></xs:complexType>";
    for n in 0..2_000 {
        let _ = write!(
            schema,
            "<xs:complexType name=\"T{n}\"><xs:complexContent><xs:extension base=\"t:Base\"/>\
             </xs:complexContent></xs:complexType>"
        );
    }
    let text = service(&schema);
    assert_eq!(quickly(|| read(&text)), Err(DescriptionError::TooLarge));
}

#[test]
fn a_type_whose_attribute_has_that_type_ends() {
    let schema = asking("t:T")
        + "<xs:complexType name=\"T\"><xs:simpleContent><xs:extension base=\"xs:string\">\
           <xs:attribute name=\"a\" type=\"t:T\"/><xs:attribute name=\"b\" type=\"t:T\"/>\
           </xs:extension></xs:simpleContent></xs:complexType>";
    assert_eq!(
        quickly(|| read(&service(&schema))),
        Err(DescriptionError::TooLarge)
    );
    let once = schema.replace("<xs:attribute name=\"b\" type=\"t:T\"/>", "");
    let description = quickly(|| read(&service(&once))).unwrap();
    assert_eq!(description.endpoints[0].operations.len(), 1);
}

#[test]
fn a_long_name_used_many_times_is_refused() {
    let long = "x".repeat(1_000_000);
    let mut schema = asking("t:T");
    schema += "<xs:complexType name=\"T\"><xs:sequence>";
    for n in 0..8 {
        let _ = write!(schema, "<xs:group ref=\"t:G{n}\"/>");
    }
    schema += "</xs:sequence></xs:complexType>";
    for n in 0..8 {
        let _ = write!(schema, "<xs:group name=\"G{n}\"><xs:sequence>");
        schema += &"<xs:group ref=\"t:Long\"/>".repeat(1_000);
        schema += "</xs:sequence></xs:group>";
    }
    let _ = write!(
        schema,
        "<xs:group name=\"Long\"><xs:sequence><xs:element name=\"a\" type=\"t:{long}\"/></xs:sequence></xs:group>"
    );
    let text = service(&schema);
    assert_eq!(quickly(|| read(&text)), Err(DescriptionError::TooLarge));
}

#[test]
fn a_policy_that_refers_to_itself_is_an_unknown_demand() {
    let policies = format!(
        "<wsp:Policy u:Id=\"start\">{}</wsp:Policy>",
        "<wsp:PolicyReference URI=\"#start\"/>".repeat(100)
    );
    let ports: String = (0..20).map(|n| port(&format!("P{n}"))).collect();
    let text = wsdl(
        &asking("xs:string"),
        &policies,
        &operation("Ask"),
        &binding("Ask"),
        &ports,
    );
    let description = quickly(|| read(&text)).unwrap();
    for endpoint in &description.endpoints {
        assert!(endpoint.needs.other.contains(&"Policy".to_string()));
    }
}

/// The deepest policy there can be: a reference at the bottom of each one.
#[test]
fn a_deep_policy_does_not_exhaust_the_stack() {
    let policies: String = (0..20)
        .map(|n| {
            let id = if n == 0 {
                "start".into()
            } else {
                format!("p{n}")
            };
            format!(
                "<wsp:Policy u:Id=\"{id}\">{}<wsp:PolicyReference URI=\"#p{}\"/>{}</wsp:Policy>",
                "<wsp:ExactlyOne>".repeat(60),
                n + 1,
                "</wsp:ExactlyOne>".repeat(60)
            )
        })
        .collect();
    let text = wsdl(
        &asking("xs:string"),
        &policies,
        &operation("Ask"),
        &binding("Ask"),
        &port("P"),
    );
    let description = quickly(|| read(&text)).unwrap();
    assert_eq!(description.endpoints[0].needs.other, ["#p10"]);
}

#[test]
fn more_operations_than_anybody_has_are_refused() {
    let many = |ports: usize, operations: usize| {
        let names: Vec<_> = (0..operations).map(|n| format!("Ask{n}")).collect();
        let ports: String = (0..ports).map(|n| port(&format!("P{n}"))).collect();
        let text = wsdl(
            &asking("xs:string"),
            "",
            &names.iter().map(|name| operation(name)).collect::<String>(),
            &names.iter().map(|name| binding(name)).collect::<String>(),
            &ports,
        );
        quickly(|| read(&text))
    };
    assert_eq!(many(1_000, 1), Err(DescriptionError::TooLarge));
    assert_eq!(many(1, 6_000), Err(DescriptionError::TooLarge));
    assert_eq!(many(100, 100), Err(DescriptionError::TooLarge));
    let large = many(2, 2_000).unwrap();
    assert_eq!(large.endpoints[1].operations.len(), 2_000);
}

// ----- names -----

#[test]
fn a_name_no_element_can_have_never_reaches_a_message() {
    let schema = asking("t:T")
        + "<xs:complexType name=\"T\"><xs:sequence>\
           <xs:element name=\"good\" type=\"t:Good\"/><xs:element name=\"bad\" type=\"t:Bad\"/>\
           </xs:sequence></xs:complexType>\
           <xs:complexType name=\"Good\"><xs:sequence><xs:element name=\"żółty-1\" type=\"xs:string\"/>\
           </xs:sequence></xs:complexType>\
           <xs:complexType name=\"Bad\"><xs:sequence><xs:element name=\"x/&gt;&lt;y\" type=\"xs:string\"/>\
           </xs:sequence></xs:complexType>";
    let description = read(&service(&schema)).unwrap();
    let endpoint = &description.endpoints[0];
    let operation = &endpoint.operations[0];
    let fields = operation.input.fields(&description.types);
    let kinds: Vec<_> = fields
        .iter()
        .map(|field| (field.name.as_str(), field.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("good", "object"),
            ("good.żółty-1", "string"),
            ("bad", "xml")
        ]
    );
    let to = Url::parse("https://a.example/").unwrap();
    let options = Options {
        to: &to,
        credentials: None,
        timestamp: false,
        message_id: None,
        reply_to: None,
        now: "2026-12-23T10:00:00Z".parse().unwrap(),
    };
    let value = json!({"good": {"żółty-1": "a"}, "bad": "b"});
    let request =
        message::request(&description.types, endpoint, operation, &value, &options).unwrap();
    assert!(request
        .body
        .contains("<good><żółty-1>a</żółty-1></good><bad>b</bad>"));

    let attribute = asking("t:T")
        + "<xs:complexType name=\"T\"><xs:attribute name=\"a=&quot;1&quot; b\"/></xs:complexType>";
    let description = read(&service(&attribute)).unwrap();
    let body = description.endpoints[0].operations[0].input.body.as_ref();
    assert_eq!(description.types.get(body.unwrap().ty), &Type::Xml);
}

#[test]
fn an_operation_with_an_impossible_name_is_left_out() {
    let text = wsdl(
        &(asking("xs:string") + "<xs:element name=\"a b\" type=\"xs:string\"/>"),
        "",
        &(operation("Ask") + &operation("Other").replace("t:In", "t:Broken")),
        &(binding("Ask") + &binding("Other")),
        &port("P"),
    );
    let text = text.replace(
        "<portType",
        "<message name=\"Broken\"><part name=\"p\" element=\"t:a b\"/></message><portType",
    );
    let endpoint = &read(&text).unwrap().endpoints[0];
    assert_eq!(endpoint.operations.len(), 1);
    assert_eq!(endpoint.skipped, ["Other"]);

    // A call in the rpc style takes its names from the operation itself.
    let rpc = |name: &str| {
        let text = wsdl("", "", &operation(name), &binding(name), &port("P"));
        let text = text
            .replace("transport=", "style=\"rpc\" transport=")
            .replace("element=\"t:Ask\"", "type=\"xs:string\"")
            .replace("element=\"t:AskResponse\"", "type=\"xs:string\"");
        read(&text).map(|description| description.endpoints[0].operations.len())
    };
    assert_eq!(rpc("Ask"), Ok(1));
    assert_eq!(rpc("Ask/&gt;&lt;x"), Err(DescriptionError::NoSoap));
}

// ----- demands -----

#[test]
fn a_choice_that_can_be_met_today_wins() {
    let signed = "<sp:AsymmetricBinding/>";
    let password = "<sp:TransportBinding/><sp:SupportingTokens><wsp:Policy><sp:UsernameToken>\
                    <wsp:Policy>TOKEN</wsp:Policy></sp:UsernameToken></wsp:Policy></sp:SupportingTokens>";
    let needs = |alternatives: &[&str]| {
        let all = alternatives
            .iter()
            .map(|one| format!("<wsp:All>{one}</wsp:All>"));
        let policy = format!(
            "<wsp:Policy u:Id=\"start\"><wsp:ExactlyOne>{}</wsp:ExactlyOne></wsp:Policy>",
            all.collect::<String>()
        );
        let text = wsdl(
            &asking("xs:string"),
            &policy,
            &operation("Ask"),
            &binding("Ask"),
            &port("P"),
        );
        read(&text).unwrap().endpoints.remove(0).needs
    };
    let either = needs(&[signed, &password.replace("TOKEN", "")]);
    assert_eq!(either.password, Some(PasswordForm::Text));
    assert!(either.https && !either.protection(), "{either:?}");
    // A demand nobody here can meet is worse than a signature.
    let kerberos = "<sp:KerberosToken/>";
    assert!(needs(&[kerberos, signed]).signature);

    let hashed = needs(&[&password.replace("TOKEN", "<sp:HashPassword/>")]);
    assert_eq!(hashed.password, Some(PasswordForm::Digest));
    let nameless = needs(&[&password.replace("TOKEN", "<sp:NoPassword/>")]);
    assert_eq!(nameless.password, None);
    assert_eq!(nameless.other, ["NoPassword"]);
}

// ----- answers -----

fn answered(schema: &str, answer: &str) -> Result<Reply, ReplyError> {
    let description = read(&service(schema)).unwrap();
    let operation: &Operation = &description.endpoints[0].operations[0];
    quickly(|| {
        message::reply(
            &description.types,
            operation,
            "text/xml",
            answer.as_bytes(),
            Question::Known(None),
            "2026-12-23T10:00:00Z".parse().unwrap(),
        )
    })
}

fn envelope(declared: &str, header: &str, body: &str) -> String {
    format!(
        "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"{declared}>\
         <s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"
    )
}

#[test]
fn unknown_elements_do_not_multiply_the_namespaces_around_them() {
    let schema = asking("xs:string").replace("type=\"xs:string\"", "type=\"t:Any\"")
        + "<xs:complexType name=\"Any\"><xs:sequence><xs:any/></xs:sequence></xs:complexType>";
    let long = "x".repeat(1_900);
    let declared: String = (0..100)
        .map(|n| format!(" xmlns:n{n}=\"{long}{n}\""))
        .collect();
    let too_large = Err(ReplyError::Read(ReadError::TooLarge));
    let many = "<b/>".repeat(100_000);
    let answer = envelope(
        &declared,
        "",
        &format!("<t:AskResponse xmlns:t=\"urn:t\">{many}</t:AskResponse>"),
    );
    assert!(answer.len() < 700_000);
    assert_eq!(answered(&schema, &answer), too_large);
    // The same inside a fault.
    let fault = envelope(
        &declared,
        "",
        &format!(
            "<s:Fault><faultcode>s:Server</faultcode><detail><a>{many}</a></detail></s:Fault>"
        ),
    );
    assert_eq!(answered(&schema, &fault), too_large);
    // A few of them are what an ordinary answer has.
    let answer = envelope(
        " xmlns:n=\"urn:n\"",
        "",
        &format!(
            "<t:AskResponse xmlns:t=\"urn:t\">{}</t:AskResponse>",
            "<b/>".repeat(10_000)
        ),
    );
    assert!(answered(&schema, &answer).is_ok());
}

/// What a type could hold does not count for each element of that type.
#[test]
fn a_large_answer_of_a_large_type_is_read() {
    let mut schema = "<xs:element name=\"Ask\" type=\"xs:string\"/>\
        <xs:element name=\"AskResponse\" type=\"t:Rows\"/>\
        <xs:complexType name=\"Rows\"><xs:sequence>\
        <xs:element name=\"Row\" type=\"t:Row\" maxOccurs=\"unbounded\"/></xs:sequence></xs:complexType>\
        <xs:complexType name=\"Row\"><xs:sequence>"
        .to_string();
    for n in 0..3_000 {
        let _ = write!(
            schema,
            "<xs:element name=\"e{n}\" type=\"xs:int\" minOccurs=\"0\"/>"
        );
    }
    schema += "</xs:sequence><xs:attribute name=\"id\"/></xs:complexType>";
    let rows = "<Row id=\"1\"><e2999>5</e2999></Row>".repeat(20_000);
    let answer = envelope(
        "",
        "",
        &format!("<t:AskResponse xmlns:t=\"urn:t\">{rows}</t:AskResponse>"),
    );
    let Ok(Reply::Answer(answer)) = answered(&schema, &answer) else {
        panic!("no answer");
    };
    let rows = answer.as_array().or(answer["Row"].as_array()).unwrap();
    assert_eq!(rows.len(), 20_000);
    assert_eq!(rows[19_999], json!({"id": "1", "e2999": 5}));
}

#[test]
fn an_answer_with_endless_headers_is_refused() {
    let answer = envelope("", &"<a/>".repeat(100_000), "<AskResponse/>");
    assert_eq!(
        answered(&asking("xs:string"), &answer),
        Err(ReplyError::Read(ReadError::TooLarge))
    );
}

// ----- files -----

#[test]
fn a_description_in_too_many_files_is_refused() {
    let includes = |name: &dyn Fn(usize) -> String| {
        let text: String = (0..20_000)
            .map(|n| format!("<xs:include schemaLocation=\"{}\"/>", name(n)))
            .collect();
        let text = service(&(text + &asking("xs:string")));
        quickly(|| read(&text))
    };
    assert_eq!(
        includes(&|n| format!("{n}.xsd")),
        Err(DescriptionError::TooLarge)
    );
    // One file, however often it is named.
    assert_eq!(
        includes(&|_| "a.xsd".into()),
        Err(DescriptionError::Missing(vec!["a.xsd".into()]))
    );
}
