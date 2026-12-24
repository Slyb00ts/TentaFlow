// ===== File: fhir/examples.rs - the examples HL7 publishes with FHIR R4 =====
//
// 300 MB of them, so they are not in the repository. Unpack
// https://hl7.org/fhir/R4/examples-json.zip and examples.zip, give their directories in
// FHIR_JSON and FHIR_XML, and run the ignored test of this file.

use std::path::Path;
use std::time::{Duration, Instant};

use super::json::{self, Json};
use super::{read, Codes, Rule};
use crate::xml::{self, Element, Inside, XHTML};

/// The same content: the order of names in an object means nothing, that of a list does,
/// and a number is the same only when it is written the same. A narrative is XML, where
/// both ways to end a line are one and a letter can be written in two.
fn same_json(left: &Json, right: &Json) -> bool {
    match (left, right) {
        (Json::Object(left), Json::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(name, value)| {
                    right.iter().any(|(other, there)| {
                        name == other
                            && match (value, there) {
                                (Json::Text(a), Json::Text(b)) if &**name == "div" => {
                                    let (a, b) = (xml::read(a), xml::read(b));
                                    same_xml(&a.unwrap().root, &b.unwrap().root)
                                }
                                _ => same_json(value, there),
                            }
                    })
                })
        }
        (Json::List(left), Json::List(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_json(a, b))
        }
        _ => left == right,
    }
}

/// The same content of XML: spaces between elements are layout, except in the narrative.
fn same_xml(left: &Element, right: &Element) -> bool {
    let is_text = &*left.namespace == XHTML;
    let content = |element: &Element| -> Vec<Inside> {
        let is_layout =
            |i: &Inside| matches!(i, Inside::Text(t) if t.trim_matches(xml::is_space).is_empty());
        element
            .inside
            .iter()
            .filter(|i| is_text || !is_layout(i))
            .cloned()
            .collect()
    };
    let attributes = |element: &Element| {
        let mut all: Vec<_> = element
            .attributes
            .iter()
            .filter(|a| !a.namespace.contains("XMLSchema-instance"))
            .map(|a| (a.name.clone(), a.value.clone()))
            .collect();
        all.sort();
        all
    };
    let (left_inside, right_inside) = (content(left), content(right));
    left.name == right.name
        && left.namespace == right.namespace
        && attributes(left) == attributes(right)
        && left_inside.len() == right_inside.len()
        && left_inside
            .iter()
            .zip(&right_inside)
            .all(|(a, b)| match (a, b) {
                (Inside::Element(a), Inside::Element(b)) => same_xml(a, b),
                _ => a == b,
            })
}

fn files(variable: &str) -> Vec<std::path::PathBuf> {
    let directory = std::env::var(variable).unwrap_or_else(|_| panic!("{variable} is not set"));
    let mut files: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    files.sort();
    files
}

/// What is wrong with one example: broken rules and lost content.
fn faults(file: &Path) -> Vec<String> {
    let document = std::fs::read(file).unwrap();
    let read = match read(&document) {
        Ok(read) => read,
        Err(problem) => return vec![format!("Unread {problem}")],
    };
    let mut faults: Vec<String> = read
        .check(&Codes::default())
        .iter()
        .map(|problem| format!("{:?} {problem}", problem.rule.level()))
        .collect();
    let text = String::from_utf8(document).unwrap();
    let (to_json, to_xml) = (read.root.to_json(), read.root.to_xml());
    let again = |text: &str| super::read(text.as_bytes()).map(|read| (read.root, read.problems));
    let (from_json, from_xml) = (again(&to_json), again(&to_xml));
    let (Ok((from_json, _)), Ok((from_xml, _))) = (from_json, from_xml) else {
        faults.push("Lost: does not read again".to_owned());
        return faults;
    };
    let is_same = |left: &str, right: &str| {
        let (left, right) = (json::read(left), json::read(right));
        same_json(&left.unwrap(), &right.unwrap())
    };
    if !is_same(&from_xml.to_json(), &to_json) || from_json.to_xml() != to_xml {
        faults.push("Lost: the two forms differ".to_owned());
    }
    let is_same = if text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with('<')
    {
        let (before, after) = (xml::read(&text), xml::read(&to_xml));
        same_xml(&before.unwrap().root, &after.unwrap().root)
    } else {
        is_same(&text, &to_json)
    };
    if !is_same {
        faults.push("Lost: the document changed".to_owned());
    }
    faults
}

/// Not resources to check: the manifest of the package, and the definitions of all the
/// resources at once, larger than any message this program takes.
const NOT_FOR_US: [&str; 2] = ["package-min-ver.json", "profiles-resources.json"];

/// Every example is read, written in both forms without losing anything, and every rule
/// of the standard is counted on it. What the examples break is printed, to be compared
/// with what the validator of HL7 says about them, and so is the slowest example, to be
/// compared with the time a block gives one resource.
#[test]
#[ignore = "needs the published examples"]
fn the_published_examples() {
    let mut documents = 0;
    let mut failed = Vec::new();
    let mut slowest = (Duration::ZERO, String::new());
    for variable in ["FHIR_JSON", "FHIR_XML"] {
        for file in files(variable) {
            documents += 1;
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let began = Instant::now();
            let found = faults(&file);
            if began.elapsed() > slowest.0 {
                slowest = (began.elapsed(), name.clone());
            }
            for fault in found {
                println!("{variable} {name}: {fault}");
                let is_known = NOT_FOR_US.contains(&&*name) && fault.starts_with("Unread");
                let is_lost = fault.starts_with("Lost") || fault.starts_with("Unread");
                let is_uncounted = fault.contains(Rule::ConstraintNotChecked.says());
                if (is_lost || is_uncounted) && !is_known {
                    failed.push(format!("{name}: {fault}"));
                }
            }
        }
    }
    println!("{documents} documents");
    println!("slowest: {} in {:?}", slowest.1, slowest.0);
    assert!(documents > 4000, "{documents} documents");
    assert!(failed.is_empty(), "{failed:#?}");
}
