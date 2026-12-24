// ===== File: tests/fhir.rs - FHIR R4 resources read, checked, written and made =====

use std::time::Duration;

use serde_json::{json, Value};
use tentaflow_health::fhir::{
    kinds, parts, read, schemas, Codes, Draft, Expression, Level, NotADictionary, Problem, Rule,
    Schema, Unfinished,
};
use tentaflow_health::LARGEST;

/// A patient, made up.
fn patient() -> Value {
    json!({
        "resourceType": "Patient",
        "id": "p1",
        "text": {
            "status": "generated",
            "div": "<div xmlns=\"http://www.w3.org/1999/xhtml\">Anna Testowa</div>",
        },
        "identifier": [{ "system": "https://example.org/pesel", "value": "44051401359" }],
        "name": [{ "family": "Testowa", "given": ["Anna", "Maria"] }],
        "gender": "female",
        "birthDate": "1980-03-14",
    })
}

/// A pulse, as the profile of vital signs wants it.
fn pulse() -> Value {
    json!({
        "resourceType": "Observation",
        "meta": { "profile": ["http://hl7.org/fhir/StructureDefinition/heartrate"] },
        "text": {
            "status": "generated",
            "div": "<div xmlns=\"http://www.w3.org/1999/xhtml\">72</div>",
        },
        "status": "final",
        "category": [{ "coding": [{
            "system": "http://terminology.hl7.org/CodeSystem/observation-category",
            "code": "vital-signs",
        }] }],
        "code": { "coding": [{ "system": "http://loinc.org", "code": "8867-4" }] },
        "subject": { "reference": "Patient/p1" },
        "performer": [{ "reference": "Practitioner/d1" }],
        "effectiveDateTime": "2026-12-23T09:00:00+01:00",
        "valueQuantity": {
            "value": 72, "unit": "/min", "system": "http://unitsofmeasure.org", "code": "/min",
        },
    })
}

fn with(mut document: Value, changes: Value) -> Value {
    let (Some(into), Value::Object(changes)) = (document.as_object_mut(), changes) else {
        panic!("two objects are needed");
    };
    for (name, value) in changes {
        match value {
            Value::Null => into.remove(&name),
            value => into.insert(name, value),
        };
    }
    document
}

fn problems(document: &str, codes: &Codes) -> Vec<Problem> {
    read(document.as_bytes()).unwrap().check(codes)
}

/// What is wrong, as `place rule`, without what nobody could check.
fn errors(document: &Value) -> Vec<(String, Rule)> {
    let found = problems(&document.to_string(), &Codes::default());
    let wrong = found.into_iter().filter(|p| p.rule.level() == Level::Error);
    wrong.map(|p| (p.place, p.rule)).collect()
}

fn unread(document: &[u8]) -> Rule {
    read(document).unwrap_err().rule
}

#[test]
fn a_good_resource_has_nothing_wrong() {
    assert_eq!(problems(&patient().to_string(), &Codes::default()), []);
}

#[test]
fn every_kind_of_mistake_is_found_at_its_place() {
    let coding =
        |system: &str, code: &str| json!({ "coding": [{ "system": system, "code": code }] });
    for (changes, place, rule) in [
        (json!({ "imie": "Anna" }), "Patient.imie", Rule::Unknown),
        (json!({ "gender": "kobieta" }), "Patient.gender", Rule::Code),
        (
            json!({ "birthDate": "14.03.1980" }),
            "Patient.birthDate",
            Rule::Format,
        ),
        (
            json!({ "birthDate": "2023-02-29" }),
            "Patient.birthDate",
            Rule::Format,
        ),
        (
            json!({ "birthDate": ["1980-03-14"] }),
            "Patient.birthDate",
            Rule::Shape,
        ),
        (
            json!({ "name": { "family": "Testowa" } }),
            "Patient.name",
            Rule::Shape,
        ),
        (json!({ "name": [] }), "Patient.name", Rule::Empty),
        (json!({ "active": "true" }), "Patient.active", Rule::Format),
        (
            json!({ "maritalStatus": coding("http://terminology.hl7.org/CodeSystem/v3-MaritalStatus", "ZLE") }),
            "Patient.maritalStatus.coding[0].code",
            Rule::Code,
        ),
        (
            json!({ "contact": [{ "gender": "female" }] }),
            "Patient.contact[0]",
            Rule::Constraint,
        ),
        (
            json!({ "deceasedBoolean": false, "deceasedDateTime": "2026" }),
            "Patient.deceased",
            Rule::TooMany,
        ),
        (
            json!({ "identifier": [{ "system": "pesel", "value": "44051401359" }] }),
            "Patient.identifier[0].system",
            Rule::RelativeSystem,
        ),
        (
            json!({ "contained": [
                { "resourceType": "Device", "id": "d" }, { "resourceType": "Device", "id": "d" },
            ] }),
            "Patient.contained[1].id",
            Rule::SameId,
        ),
        (json!({ "id": "a/b" }), "Patient.id", Rule::Format),
        (
            json!({ "communication": [{ "preferred": true }] }),
            "Patient.communication[0].language",
            Rule::Missing,
        ),
        (
            json!({ "generalPractitioner": [{ "reference": "#lekarz" }] }),
            "Patient.generalPractitioner[0]",
            Rule::Constraint,
        ),
        (
            json!({ "contained": [{ "resourceType": "Device", "id": "d" }],
                "managingOrganization": { "reference": "#d" } }),
            "Patient.managingOrganization",
            Rule::ReferenceTarget,
        ),
        (
            json!({ "identifier": [{ "system": "urn:ietf:rfc:3986", "value": "2.16.840.1" }] }),
            "Patient.identifier[0].value",
            Rule::Format,
        ),
        (
            json!({ "identifier": [{ "system": "urn:oid:2.16.0840" }] }),
            "Patient.identifier[0].system",
            Rule::Format,
        ),
        (
            json!({ "implicitRules": "urn:uuid:68D043B5-9ECF-4559-A57A-396E0D452311" }),
            "Patient.implicitRules",
            Rule::Format,
        ),
        (
            json!({ "meta": { "profile": ["StructureDefinition/pacjent"] } }),
            "Patient.meta.profile[0]",
            Rule::Format,
        ),
    ] {
        let found = errors(&with(patient(), changes));
        assert!(
            found.contains(&(place.to_owned(), rule)),
            "{place} {rule:?}: {found:?}"
        );
    }
}

#[test]
fn a_code_of_a_quantity_is_checked_like_a_code_of_a_coding() {
    let unit = json!({ "valueQuantity": {
        "value": 72, "system": "http://hl7.org/fhir/administrative-gender", "code": "zzz",
    } });
    let found = errors(&with(pulse(), unit));
    let is_the_code = |(place, rule): &(String, Rule)| {
        place.starts_with("Observation.value") && place.ends_with(".code") && *rule == Rule::Code
    };
    assert!(found.iter().any(is_the_code), "{found:?}");
}

/// R4 says an observation with a code of vital signs follows their profile, whether it
/// names the profile or not, as `validator_cli` checks it.
#[test]
fn an_observation_with_a_code_of_vital_signs_follows_its_profile_unnamed() {
    let unnamed = with(pulse(), json!({ "meta": null }));
    assert_eq!(errors(&unnamed), []);
    let per_hour = json!({ "valueQuantity": {
        "value": 72, "unit": "/h", "system": "http://unitsofmeasure.org", "code": "/h",
    } });
    let found = errors(&with(unnamed.clone(), per_hour.clone()));
    let is_the_unit = |(place, rule): &(String, Rule)| {
        place.starts_with("Observation.value") && place.ends_with(".code") && *rule == Rule::Value
    };
    assert!(found.iter().any(is_the_unit), "{found:?}");

    let glucose =
        json!({ "code": { "coding": [{ "system": "http://loinc.org", "code": "2339-0" }] } });
    assert_eq!(errors(&with(with(unnamed.clone(), per_hour), glucose)), []);

    let temperature = json!({
        "code": { "coding": [{ "system": "http://snomed.info/sct", "code": "386725007" }] },
        "effectiveDateTime": null,
        "valueQuantity": {
            "value": 36.6, "unit": "Cel", "system": "http://unitsofmeasure.org", "code": "Cel",
        },
    });
    let found = errors(&with(unnamed, temperature));
    let is_the_time = |(place, rule): &(String, Rule)| {
        place.starts_with("Observation.effective") && *rule == Rule::Missing
    };
    assert!(found.iter().any(is_the_time), "{found:?}");
}

/// A program that cannot wait gets no answer rather than half of one.
#[test]
fn a_check_that_runs_out_of_time_gives_no_answer() {
    let codes = Codes::default();
    let reading = read(patient().to_string().as_bytes()).unwrap();
    let ample = Duration::from_secs(600);
    assert_eq!(
        reading.check_within(&codes, ample),
        Ok(reading.check(&codes))
    );
    assert_eq!(
        reading.check_within(&codes, Duration::ZERO),
        Err(Unfinished(Duration::ZERO))
    );

    let names: Vec<Value> = (0..20_000)
        .map(|n| json!({ "family": format!("Testowa{n}") }))
        .collect();
    let long = with(patient(), json!({ "name": names })).to_string();
    let long = read(long.as_bytes()).unwrap();
    let short = Duration::from_millis(1);
    assert_eq!(long.check_within(&codes, short), Err(Unfinished(short)));
}

#[test]
fn an_id_of_an_element_is_any_text() {
    let named = with(
        patient(),
        json!({ "contact": [{ "id": "a/b", "name": { "text": "Jan" } }] }),
    );
    assert_eq!(errors(&named), []);
}

#[test]
fn a_problem_never_shows_a_value() {
    let secret = "44051401359";
    let wrong = json!({
        "resourceType": "Patient",
        "id": format!("{secret} {secret}"),
        "meta": { "profile": [format!("https://example.org/{secret}?pesel={secret}")] },
        "gender": secret,
        "birthDate": secret,
        "active": secret,
        "deceasedBoolean": secret,
        "deceasedDateTime": secret,
        "name": secret,
        "maritalStatus": { "coding": [{ "system": secret, "code": secret, "userSelected": secret }] },
        "photo": [{ "contentType": secret, "data": secret, "url": secret }],
        "managingOrganization": { "reference": format!("Patient/{secret}"), "type": secret },
        "contact": [{ "gender": secret }],
        "extension": [{ "url": secret, "valueString": secret }, { "valueCode": secret }],
        "text": { "status": secret, "div": secret },
        format!("PESEL {secret}"): secret,
    });
    let found = problems(&wrong.to_string(), &Codes::default());
    assert!(found.len() > 10, "{found:?}");
    let shown = format!("{found:?} {}", serde_json::to_string(&found).unwrap());
    assert!(!shown.contains(secret), "{shown}");
}

#[test]
fn a_code_from_a_dictionary_that_is_not_here_is_not_checked_and_not_wrong() {
    let found = problems(&pulse().to_string(), &Codes::default());
    let levels: Vec<Level> = found.iter().map(|p| p.rule.level()).collect();
    assert!(levels.contains(&Level::NotChecked), "{found:?}");
    assert!(!levels.contains(&Level::Error), "{found:?}");
    // What the profile says without the dictionary is still kept.
    let without = with(pulse(), json!({ "category": null, "subject": null }));
    let places: Vec<String> = errors(&without)
        .into_iter()
        .map(|(place, _)| place)
        .collect();
    assert!(
        places.contains(&"Observation.category".to_owned()),
        "{places:?}"
    );
    assert!(
        places.contains(&"Observation.subject".to_owned()),
        "{places:?}"
    );
}

#[test]
fn an_unknown_profile_and_extension_are_named() {
    let document = with(
        patient(),
        json!({
            "meta": { "profile": ["https://example.org/profil"] },
            "extension": [{ "url": "https://example.org/pole", "valueString": "tak" }],
        }),
    );
    let found = problems(&document.to_string(), &Codes::default());
    let named: Vec<(Rule, &str)> = found.iter().map(|p| (p.rule, p.about.as_str())).collect();
    assert_eq!(named.len(), 2, "{found:?}");
    assert!(named.contains(&(Rule::ProfileNotChecked, "https://example.org/profil")));
    assert!(named.contains(&(Rule::ExtensionNotChecked, "https://example.org/pole")));
}

#[test]
fn a_dictionary_from_a_file_checks_what_the_program_leaves_out() {
    let document = |code: &str| {
        json!({
            "resourceType": "Observation",
            "status": "final",
            "code": { "coding": [{ "system": "http://loinc.org", "code": code }] },
        })
        .to_string()
    };
    let wrong = |code: &str, codes: &Codes| {
        let found = problems(&document(code), codes);
        found
            .iter()
            .any(|p| p.rule == Rule::Code && p.place == "Observation.code.coding[0].code")
    };
    let mut codes = Codes::default();
    assert!(!wrong("1-2", &codes));
    // Made up in the form of the published table.
    let table =
        "\"LOINC_NUM\",\"COMPONENT\"\n\"8867-4\",\"Wymyślone\"\n\"1111-1\",\"Też\nwymyślone\"\n";
    assert_eq!(
        codes.load(table).unwrap(),
        [("http://loinc.org".to_owned(), 2)]
    );
    assert!(wrong("1-2", &codes));
    assert!(!wrong("8867-4", &codes));

    let own = json!({
        "resourceType": "CodeSystem", "url": "https://example.org/badania", "status": "active",
        "content": "complete", "concept": [{ "code": "GLU", "concept": [{ "code": "GLU-1" }] }],
    });
    assert_eq!(
        codes.load(&own.to_string()).unwrap(),
        [("https://example.org/badania".to_owned(), 2)]
    );
    assert_eq!(codes.load("a;b;c\n1;2;3"), Err(NotADictionary::Kind));
    assert_eq!(codes.load("LOINC_NUM\n"), Err(NotADictionary::Empty));
}

#[test]
fn both_forms_say_the_same_and_numbers_keep_their_digits() {
    let written = concat!(
        r#"{"resourceType":"Observation","status":"final","code":{"text":"Glukoza <&\" ó"},"#,
        r#""valueQuantity":{"value":1.50,"unit":"mg/dl"},"component":[{"code":{"text":"a\nb"},"#,
        r#""valueQuantity":{"value":0.010}},{"code":{"text":"c"},"valueQuantity":{"value":1.0E-2}}],"#,
        r#""_status":{"id":"s"},"note":[{"text":"x","_text":{"extension":[{"#,
        r#""url":"https://example.org/pole","valueDecimal":100000000000000000000.10}]}}]}"#,
    );
    let from_json = read(written.as_bytes()).unwrap();
    assert_eq!(from_json.problems, []);
    let xml = from_json.root.to_xml();
    for number in ["1.50", "0.010", "1.0E-2", "100000000000000000000.10"] {
        assert!(
            xml.contains(&format!("value=\"{number}\"")),
            "{number}: {xml}"
        );
    }
    let from_xml = read(xml.as_bytes()).unwrap();
    assert_eq!(from_xml.problems, []);
    assert_eq!(from_xml.root.to_json(), from_json.root.to_json());
    assert_eq!(from_xml.root.to_xml(), xml);
    let same = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    assert_eq!(same(&from_xml.root.to_json()), same(written));
}

#[test]
fn a_list_with_gaps_keeps_its_places() {
    let written = r#"{"resourceType":"Patient","name":[{"given":["Anna",null,"Maria"],"_given":[null,{"id":"drugie"},null]}]}"#;
    let read_once = read(written.as_bytes()).unwrap();
    assert_eq!(read_once.root.to_json(), written);
    let again = read(read_once.root.to_xml().as_bytes()).unwrap();
    assert_eq!(again.root.to_json(), written);
}

#[test]
fn comments_of_xml_are_counted_because_json_has_none() {
    let written = concat!(
        "<?xml version=\"1.0\"?><Patient xmlns=\"http://hl7.org/fhir\">",
        "<!-- uwaga --><active value=\"true\"/><!-- druga --></Patient>",
    );
    assert_eq!(read(written.as_bytes()).unwrap().comments, 2);
}

#[test]
fn a_document_made_to_do_harm_is_refused() {
    let entity = concat!(
        "<!DOCTYPE Patient [<!ENTITY x SYSTEM \"file:///etc/passwd\">]>",
        "<Patient xmlns=\"http://hl7.org/fhir\"><id value=\"&x;\"/></Patient>",
    );
    assert_eq!(unread(entity.as_bytes()), Rule::DocumentType);
    let own_entity = "<Patient xmlns=\"http://hl7.org/fhir\"><id value=\"&x;\"/></Patient>";
    assert_eq!(unread(own_entity.as_bytes()), Rule::DocumentType);

    let deep = |open: &str, close: &str| open.repeat(5_000) + &close.repeat(5_000);
    assert_eq!(unread(deep("[", "]").as_bytes()), Rule::TooLarge);
    assert_eq!(unread(deep("{\"a\":", "}").as_bytes()), Rule::TooLarge);
    assert_eq!(unread(deep("<a>", "</a>").as_bytes()), Rule::TooLarge);
    let many = format!(
        "{{\"resourceType\":\"Patient\",\"name\":[{}1]}}",
        "1,".repeat(1_000_001)
    );
    assert_eq!(unread(many.as_bytes()), Rule::TooLarge);
    assert_eq!(unread(&vec![b' '; LARGEST + 1]), Rule::TooLarge);

    assert_eq!(
        unread(b"{\"resourceType\":\"Pacjent\"}"),
        Rule::NotAResource
    );
    assert_eq!(unread(b"{\"resourceType\":\"Patient\""), Rule::NotJson);
    assert_eq!(
        unread(b"<Patient xmlns=\"http://hl7.org/fhir\">"),
        Rule::NotXml
    );
    assert_eq!(unread(b"\xff\xfe\xfd"), Rule::CharacterSet);
}

#[test]
fn a_resource_is_made_from_values_in_any_order() {
    let mut draft = Draft::of("Observation").unwrap();
    for (place, value) in [
        ("valueQuantity.value", json!("1.50")),
        ("valueQuantity.unit", json!("mg/dl")),
        ("Observation.status", json!("final")),
        ("code.coding[1].code", json!(17)),
        ("code.coding[0].code", json!("GLU")),
        ("code.text", json!("Glukoza")),
        (
            "performer",
            json!([{ "display": "Laboratorium" }, { "display": "Lekarz" }]),
        ),
        ("note[3].text", json!("ostatnia")),
        ("subject.display", json!("")),
        ("issued", Value::Null),
        ("component.dataAbsentReason.text", json!("brak próbki")),
        ("component.code.text", json!("Druga")),
    ] {
        draft.put(place, &value).unwrap();
    }
    let made = draft.done();
    assert_eq!(made.problems, []);
    assert_eq!(
        made.root.to_json(),
        concat!(
            r#"{"resourceType":"Observation","status":"final","code":{"coding":[{"code":"GLU"},"#,
            r#"{"code":"17"}],"text":"Glukoza"},"performer":[{"display":"Laboratorium"},"#,
            r#"{"display":"Lekarz"}],"valueQuantity":{"value":1.50,"unit":"mg/dl"},"#,
            r#""note":[{"text":"ostatnia"}],"component":[{"code":{"text":"Druga"},"#,
            r#""dataAbsentReason":{"text":"brak próbki"}}]}"#,
        )
    );
}

#[test]
fn a_place_that_does_not_exist_is_refused_and_a_wrong_value_is_told() {
    let mut draft = Draft::of("Patient").unwrap();
    let mut refused = |place: &str, value: Value| draft.put(place, &value).unwrap_err().rule;
    assert_eq!(refused("imie", json!("Anna")), Rule::Unknown);
    assert_eq!(refused("name[0].family[1]", json!("Testowa")), Rule::Shape);
    assert_eq!(refused("name[x].family", json!("Testowa")), Rule::Unknown);
    assert_eq!(
        refused("name[99999999].family", json!("Testowa")),
        Rule::Unknown
    );
    assert_eq!(refused("", json!("Testowa")), Rule::Unknown);
    assert_eq!(refused("valueString", json!("Testowa")), Rule::Unknown);

    draft.put("birthDate", &json!("19800314")).unwrap();
    draft.put("gender", &json!("K")).unwrap();
    let found = draft.done().check(&Codes::default());
    let found: Vec<(&str, Rule)> = found.iter().map(|p| (p.place.as_str(), p.rule)).collect();
    assert!(
        found.contains(&("Patient.birthDate", Rule::Format)),
        "{found:?}"
    );
    assert!(found.contains(&("Patient.gender", Rule::Code)), "{found:?}");
    assert!(Draft::of("Pacjent").is_none());
    assert!(Draft::of("DomainResource").is_none());
}

#[test]
fn whole_documents_fit_into_a_bundle() {
    let mut draft = Draft::of("Bundle").unwrap();
    draft.put("type", &json!("collection")).unwrap();
    let xml = read(pulse().to_string().as_bytes()).unwrap().root.to_xml();
    draft.put("entry[0].resource", &patient()).unwrap();
    draft.put("entry[1].resource", &json!(xml)).unwrap();
    let made = draft.done();
    let kinds: Vec<&str> = made
        .root
        .all("entry")
        .filter_map(|entry| entry.child("resource"))
        .map(|resource| resource.kind())
        .collect();
    assert_eq!(kinds, ["Patient", "Observation"]);
    assert_eq!(made.problems, []);

    // Entries are named by their address; only a server asked to keep them names them.
    let unnamed = |kind: &str| {
        let mut bundle: Value = serde_json::from_str(&made.root.to_json()).unwrap();
        bundle["type"] = json!(kind);
        let place = ("Bundle.entry[0].fullUrl".to_owned(), Rule::Missing);
        errors(&bundle).contains(&place)
    };
    assert!(unnamed("collection"));
    assert!(!unnamed("transaction"));
    assert!(!unnamed("batch-response"));
}

#[test]
fn values_are_found_by_expressions() {
    let read = read(patient().to_string().as_bytes()).unwrap();
    let find = |text: &str| -> Vec<String> {
        let found = Expression::read(text)
            .unwrap()
            .select(&read.root, &read.root);
        let found = found.unwrap().into_iter();
        found
            .map(|item| item.text().unwrap_or_default().into_owned())
            .collect()
    };
    assert_eq!(find("Patient.name.given"), ["Anna", "Maria"]);
    assert_eq!(find("name.where(use = 'old').given"), [""; 0]);
    assert_eq!(
        find("identifier.where(system.contains('pesel')).value"),
        ["44051401359"]
    );
    assert_eq!(find("name.given.count() + 1"), ["3"]);
    assert_eq!(find("birthDate < @2000-01-01"), ["true"]);
    assert!(Expression::read("name.nieznane()").is_err());
    assert!(Expression::read("name.").is_err());
}

#[test]
fn values_keep_their_types_and_a_resource_stays_a_document() {
    let mut draft = Draft::of("Bundle").unwrap();
    draft.put("type", &json!("collection")).unwrap();
    draft.put("entry[0].resource", &patient()).unwrap();
    draft.put("entry[1].resource", &pulse()).unwrap();
    let bundle = draft.done();
    let find = |text: &str| bundle.values(&Expression::read(text).unwrap()).unwrap();
    assert_eq!(
        find("Bundle.entry.resource.birthDate"),
        [json!("1980-03-14")]
    );
    let documents = find("entry.resource");
    let kinds: Vec<String> = documents
        .iter()
        .map(|document| {
            let read = read(document.as_str().unwrap().as_bytes()).unwrap();
            read.root.kind().to_string()
        })
        .collect();
    assert_eq!(kinds, ["Patient", "Observation"]);

    let pulse = read(
        with(
            pulse(),
            json!({
                "valueQuantity": { "value": 72.5, "unit": "1/min" },
                "effectiveDateTime": null,
                "_issued": { "extension": [{ "url": "http://example.org/brak", "valueBoolean": true }] },
            }),
        )
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let find = |text: &str| pulse.values(&Expression::read(text).unwrap()).unwrap();
    assert_eq!(find("value"), [json!({ "value": 72.5, "unit": "1/min" })]);
    assert_eq!(find("value.value"), [json!(72.5)]);
    assert_eq!(find("value.value.toString()"), [json!("72.5")]);
    assert_eq!(find("value.exists()"), [json!(true)]);
    assert_eq!(find("issued"), [Value::Null]);
    assert_eq!(find("effective"), [] as [Value; 0]);
}

/// What the console offers must be what the program then takes.
#[test]
fn every_part_of_every_resource_can_be_written_and_read() {
    let all = kinds();
    assert_eq!(all.len(), 146, "{all:?}");
    for kind in all {
        let parts = parts(kind).unwrap();
        assert!(parts.len() < 2_000, "{kind} has {}", parts.len());
        let mut draft = Draft::of(kind).unwrap();
        for part in &parts {
            draft.put(&part.place, &Value::Null).unwrap();
            Expression::read(&part.expression).unwrap();
        }
    }
    let of_the_result = parts("Observation").unwrap();
    let place = |place: &str| of_the_result.iter().find(|part| part.place == place);
    let quantity = place("valueQuantity.value").unwrap();
    assert_eq!(
        (quantity.expression.as_str(), quantity.kind),
        ("value.value", "decimal")
    );
    assert!(place("status").unwrap().is_required);
    assert!(!place("code.text").unwrap().is_required);
    assert!(place("category.coding.code").is_some());
    assert!(place("subject.reference").is_some());
    assert!(parts("Pacjent").is_none());
}

#[test]
fn the_published_schemas_are_in_the_program() {
    let all: Vec<Schema> = schemas().collect::<Result<_, _>>().unwrap();
    assert_eq!(all.len(), 300);
    for name in [
        "patient.xsd",
        "patient.sch",
        "fhir-single.xsd",
        "fhir.schema.json",
    ] {
        let file = all.iter().find(|file| file.name == name).unwrap();
        assert!(file.text.len() > 1000, "{name}");
    }
}
