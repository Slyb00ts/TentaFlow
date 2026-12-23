// ===== File: project_studio/api_spec.rs - OpenAPI/Swagger endpoint extraction (F3) =====
//
// Turns an uploaded API description into (a) the endpoint list the UI shows and
// the api-test generator reads, and (b) a markdown digest that is ingested as a
// normal knowledge file so endpoint text is searchable.
//
// NO `openapiv3`: that crate models ONE dialect (OpenAPI 3.0) with a strict
// typed schema and rejects whole documents over a single non-conformant field -
// while `paths -> {method: {summary, parameters}}` is identical in Swagger 2.0,
// OpenAPI 3.0 and 3.1. A generic walk over the parsed document therefore covers
// every dialect in a fraction of the code and degrades on odd input instead of
// failing. YAML is parsed with `serde_yaml_ng` straight into `serde_json::Value`
// so both encodings share one code path.

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Upper bound on the spec document; larger files are not hand-authored APIs.
pub const MAX_SPEC_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound on the extracted endpoint list.
pub const MAX_ENDPOINTS: usize = 2000;

const HTTP_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

/// One extracted endpoint. Serialized as the `endpoints_json` array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    /// Upper-case HTTP method.
    pub method: String,
    pub path: String,
    pub summary: String,
    pub operation_id: String,
    /// Shorthand parameters, e.g. `["path:id*", "query:limit"]` (`*` = required).
    pub parameters: Vec<String>,
    /// Request-body content types, e.g. `["application/json"]`.
    pub request_body: Vec<String>,
    /// Declared response status codes.
    pub responses: Vec<String>,
    pub tags: Vec<String>,
}

/// Parsed document metadata plus its endpoints.
#[derive(Debug, Clone)]
pub struct ParsedSpec {
    pub title: String,
    pub version: String,
    pub endpoints: Vec<Endpoint>,
}

/// Parses a JSON or YAML API description. The format is detected by content
/// (JSON first, YAML as the fallback) - file extensions lie often enough.
pub fn parse_spec(bytes: &[u8]) -> Result<ParsedSpec> {
    from_document(&read_document(bytes)?)
}

pub(super) fn read_document(bytes: &[u8]) -> Result<Value> {
    if bytes.len() > MAX_SPEC_BYTES {
        return Err(anyhow!("spec exceeds {MAX_SPEC_BYTES} bytes"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| anyhow!("spec is not valid UTF-8 text"))?;
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(value),
        Err(json_err) => serde_yaml_ng::from_str::<Value>(text)
            .map_err(|yaml_err| anyhow!("spec is neither JSON ({json_err}) nor YAML ({yaml_err})")),
    }
}

pub(super) fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Extracts endpoints from an already-parsed document.
pub fn from_document(document: &Value) -> Result<ParsedSpec> {
    let info = document.get("info").cloned().unwrap_or(Value::Null);
    let title = str_field(&info, "title");
    let version = str_field(&info, "version");

    let mut endpoints: Vec<Endpoint> = Vec::new();
    for Declared {
        method,
        path,
        shared,
        operation,
    } in declared(document)?
    {
        let mut parameters = shared.map(parameter_list).unwrap_or_default();
        if let Some(own) = operation.get("parameters") {
            for p in parameter_list(own) {
                if !parameters.contains(&p) {
                    parameters.push(p);
                }
            }
        }
        endpoints.push(Endpoint {
            method,
            path: path.to_string(),
            summary: summary(operation),
            operation_id: str_field(operation, "operationId"),
            parameters,
            request_body: request_body_types(operation),
            responses: operation
                .get("responses")
                .and_then(|r| r.as_object())
                .map(|r| r.keys().cloned().collect())
                .unwrap_or_default(),
            tags: operation
                .get("tags")
                .and_then(|t| t.as_array())
                .map(|t| {
                    t.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    endpoints.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));
    Ok(ParsedSpec {
        title,
        version,
        endpoints,
    })
}

/// One operation where the document declares it.
pub(super) struct Declared<'a> {
    /// Upper-case HTTP method.
    pub method: String,
    pub path: &'a str,
    /// Parameters declared on the path apply to every operation under it.
    pub shared: Option<&'a Value>,
    pub operation: &'a Value,
}

/// The operations of a document, at most [`MAX_ENDPOINTS`].
pub(super) fn declared(document: &Value) -> Result<Vec<Declared<'_>>> {
    let paths = document
        .get("paths")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow!("document has no 'paths' object - not an OpenAPI/Swagger spec"))?;
    Ok(paths
        .iter()
        .filter_map(|(path, item)| Some((path, item.as_object()?)))
        .flat_map(|(path, item)| {
            item.iter()
                .filter(|(method, _)| HTTP_METHODS.contains(&method.to_ascii_lowercase().as_str()))
                .map(move |(method, operation)| Declared {
                    method: method.to_ascii_uppercase(),
                    path,
                    shared: item.get("parameters"),
                    operation,
                })
        })
        .take(MAX_ENDPOINTS)
        .collect())
}

pub(super) fn summary(operation: &Value) -> String {
    let summary = str_field(operation, "summary");
    if summary.is_empty() {
        truncate(&str_field(operation, "description"), 300)
    } else {
        truncate(&summary, 300)
    }
}

pub(super) fn truncate(input: &str, max: usize) -> String {
    if input.chars().count() <= max {
        return input.to_string();
    }
    input.chars().take(max).collect()
}

/// `["path:id*", "query:limit"]` - location, name and a `*` for required.
/// `$ref` parameters carry no inline name, so they surface as `ref:<name>` and
/// stay visible instead of silently disappearing.
fn parameter_list(value: &Value) -> Vec<String> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(reference) = item.get("$ref").and_then(|v| v.as_str()) {
            let name = reference.rsplit('/').next().unwrap_or(reference);
            out.push(format!("ref:{name}"));
            continue;
        }
        let name = str_field(item, "name");
        if name.is_empty() {
            continue;
        }
        let location = {
            let raw = str_field(item, "in");
            if raw.is_empty() {
                "query".to_string()
            } else {
                raw
            }
        };
        let required = item
            .get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        out.push(format!(
            "{location}:{name}{}",
            if required { "*" } else { "" }
        ));
    }
    out
}

/// Content types of the request body. Covers OpenAPI 3 (`requestBody.content`)
/// and Swagger 2.0 (a `body` parameter plus a document-level `consumes`).
fn request_body_types(operation: &Value) -> Vec<String> {
    if let Some(content) = operation
        .get("requestBody")
        .and_then(|b| b.get("content"))
        .and_then(|c| c.as_object())
    {
        return content.keys().cloned().collect();
    }
    let has_body_param = operation
        .get("parameters")
        .and_then(|p| p.as_array())
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("in").and_then(|v| v.as_str()) == Some("body"))
        });
    if !has_body_param {
        return Vec::new();
    }
    operation
        .get("consumes")
        .and_then(|c| c.as_array())
        .map(|c| {
            c.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_else(|| vec!["application/json".to_string()])
}

/// Markdown digest ingested as a normal knowledge file: one heading per
/// endpoint, so the chunker produces endpoint-sized passages that a search for
/// "POST /orders" actually hits.
pub fn endpoints_markdown(spec: &ParsedSpec) -> String {
    let mut out = String::with_capacity(spec.endpoints.len() * 160);
    out.push_str(&format!(
        "# API: {} {}\n\n",
        if spec.title.is_empty() {
            "(bez nazwy)"
        } else {
            &spec.title
        },
        spec.version
    ));
    for endpoint in &spec.endpoints {
        out.push_str(&format!("## {} {}\n", endpoint.method, endpoint.path));
        if !endpoint.summary.is_empty() {
            out.push_str(&format!("{}\n", endpoint.summary));
        }
        if !endpoint.operation_id.is_empty() {
            out.push_str(&format!("operationId: {}\n", endpoint.operation_id));
        }
        if !endpoint.tags.is_empty() {
            out.push_str(&format!("Tagi: {}\n", endpoint.tags.join(", ")));
        }
        if !endpoint.parameters.is_empty() {
            out.push_str(&format!("Parametry: {}\n", endpoint.parameters.join(", ")));
        }
        if !endpoint.request_body.is_empty() {
            out.push_str(&format!(
                "Request body: {}\n",
                endpoint.request_body.join(", ")
            ));
        }
        if !endpoint.responses.is_empty() {
            out.push_str(&format!("Odpowiedzi: {}\n", endpoint.responses.join(", ")));
        }
        out.push('\n');
    }
    out
}

/// Settings key under which the parsed endpoint list of a source is cached in
/// `project.db`. Deliberately NOT a new table: the list is derived data that is
/// rebuilt on every ingest of the source, and schema v3 is fixed.
pub fn endpoints_setting_key(source_id: &str) -> String {
    format!("api_spec_endpoints:{source_id}")
}
