// ===== File: api/fhir_schemas.rs - the schemas of FHIR R4 for other systems =====
//
// The server itself checks FHIR against the definitions of the standard, which
// say more. A system that checks with XML Schema, Schematron or JSON Schema
// gets the files HL7 published from here, also in a hospital without internet.
// Files of XML Schema include one another by name, so there is a ZIP of all.

use std::io::{Cursor, Write};

use hyper::{Response, StatusCode};
use serde_json::json;
use tentaflow_health::fhir::{schemas, Schema};
use zip::write::{FileOptions, ZipWriter};

use crate::api::bus_rest::{error_response, json_response};
use crate::api::openai::server::{asset_response, OpenAIBody};

const PATH: &str = "/v1/fhir/r4/schemas";

#[derive(Debug, PartialEq, Eq)]
pub enum Wanted {
    List,
    Zip,
    One(String),
}

pub fn wanted(method: &str, path: &str) -> Option<Wanted> {
    match path.strip_prefix(PATH)? {
        _ if method != "GET" => None,
        "" => Some(Wanted::List),
        ".zip" => Some(Wanted::Zip),
        rest => rest
            .strip_prefix('/')
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .map(|name| Wanted::One(name.to_owned())),
    }
}

/// The kind of a file and what it is sent as.
fn kind(name: &str) -> (&'static str, &'static str) {
    match name.rsplit_once('.').map(|(_, end)| end) {
        Some("json") => ("json-schema", "application/schema+json"),
        Some("sch") => ("schematron", "application/xml"),
        _ => ("xml-schema", "application/xml"),
    }
}

fn listed(schema: &Schema) -> serde_json::Value {
    json!({
        "name": schema.name,
        "kind": kind(&schema.name).0,
        "bytes": schema.text.len(),
        "url": format!("{PATH}/{}", schema.name),
    })
}

fn zipped() -> std::io::Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for schema in schemas() {
        let Schema { name, text } = schema?;
        zip.start_file(name, FileOptions::<()>::default())?;
        zip.write_all(text.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

fn answer(wanted: Wanted) -> std::io::Result<Response<OpenAIBody>> {
    Ok(match wanted {
        Wanted::List => {
            let files = schemas()
                .map(|schema| schema.map(|schema| listed(&schema)))
                .collect::<std::io::Result<Vec<_>>>()?;
            let list = json!({ "fhir_version": "4.0.1", "schemas": files });
            json_response(StatusCode::OK, serde_json::to_vec(&list)?)
        }
        Wanted::Zip => asset_response(StatusCode::OK, "application/zip", zipped()?),
        Wanted::One(name) => {
            let found = schemas()
                .find(|schema| !matches!(schema, Ok(schema) if schema.name != name))
                .transpose()?;
            match found {
                Some(schema) => asset_response(StatusCode::OK, kind(&name).1, schema.text.into()),
                None => error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    format!("FHIR R4 has no schema of this name; the names are at {PATH}"),
                ),
            }
        }
    })
}

/// The files are public, so any key that may use the API may have them.
pub async fn handle(wanted: Wanted) -> Response<OpenAIBody> {
    let done = tokio::task::spawn_blocking(move || answer(wanted)).await;
    match done.map_err(std::io::Error::other).and_then(|done| done) {
        Ok(response) => response,
        Err(error) => {
            tracing::error!("the schemas of FHIR R4 could not be read: {error}");
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "The schemas could not be read",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;

    async fn get(path: &str) -> (StatusCode, String, Vec<u8>) {
        let answer = handle(wanted("GET", path).expect(path)).await;
        let kind = answer.headers()["content-type"]
            .to_str()
            .unwrap()
            .to_owned();
        let status = answer.status();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        (status, kind, body.to_vec())
    }

    #[test]
    fn only_the_addresses_of_the_schemas_are_taken() {
        let one = |name: &str| Some(Wanted::One(name.to_owned()));
        for (method, path, want) in [
            ("GET", "/v1/fhir/r4/schemas", Some(Wanted::List)),
            ("GET", "/v1/fhir/r4/schemas.zip", Some(Wanted::Zip)),
            ("GET", "/v1/fhir/r4/schemas/patient.xsd", one("patient.xsd")),
            ("GET", "/v1/fhir/r4/schemas/", None),
            ("GET", "/v1/fhir/r4/schemas/a/b", None),
            ("GET", "/v1/fhir/r4/schemas-other", None),
            ("POST", "/v1/fhir/r4/schemas", None),
        ] {
            assert_eq!(wanted(method, path), want, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn every_schema_can_be_had_by_name_and_all_at_once() {
        let (status, _, body) = get("/v1/fhir/r4/schemas").await;
        assert_eq!(status, StatusCode::OK);
        let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let names: Vec<&str> = list["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .map(|schema| schema["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 300);

        for (name, sent_as, says) in [
            ("patient.xsd", "application/xml", "<xs:schema"),
            ("patient.sch", "application/xml", "schematron"),
            ("fhir.schema.json", "application/schema+json", "\"$schema\""),
        ] {
            assert!(names.contains(&name), "{name}");
            let (status, kind, body) = get(&format!("/v1/fhir/r4/schemas/{name}")).await;
            assert_eq!((status, &*kind), (StatusCode::OK, sent_as), "{name}");
            assert!(String::from_utf8(body).unwrap().contains(says), "{name}");
        }

        let (_, kind, body) = get("/v1/fhir/r4/schemas.zip").await;
        assert_eq!(kind, "application/zip");
        let all = zip::ZipArchive::new(Cursor::new(body)).unwrap();
        let mut packed: Vec<&str> = all.file_names().collect();
        let mut names = names;
        packed.sort_unstable();
        names.sort_unstable();
        assert_eq!(packed, names);

        let (status, ..) = get("/v1/fhir/r4/schemas/pacjent.xsd").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
