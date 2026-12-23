// ===== File: project_studio/api_operations.rs - what each operation of an OpenAPI document takes and gives =====
//
// `api_spec.rs` reads the document and finds its operations; here each one is
// described for a person who fills in a call: its parameters, the fields of its
// body and of its answer. Works on OpenAPI 3.0/3.1 and Swagger 2.0, and like
// the parser it leaves out what it does not understand instead of refusing the
// whole document.

use anyhow::Result;
use serde_json::{Map, Value};

use super::api_spec::{declared, read_document, str_field, summary, truncate, Declared};

/// Nesting that is still described field by field.
const MAX_DEPTH: usize = 5;
/// References that lead to one another: a cycle ends here.
const MAX_REFS: usize = 16;
/// Schemas one object is put together from with `allOf` and the like.
const MAX_PARTS: usize = 64;
/// Fields described for one body or one answer.
const MAX_FIELDS: usize = 100;
/// Fields described for one document: a list of thousands of operations stays
/// small enough to be sent to the editor.
const MAX_FIELDS_TOTAL: usize = 20_000;
const MAX_DESCRIPTION: usize = 200;

/// One value of a call or of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecField {
    /// Dotted for a field inside an object.
    pub name: String,
    /// `string`, `integer`, `number`, `boolean`, `array`, `object`, or the
    /// format of a text such as `date`. Empty when the document does not say.
    pub kind: String,
    pub required: bool,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecBody {
    None,
    /// Named fields sent as JSON.
    Json,
    /// JSON without named fields: a list or a plain value.
    JsonWhole,
    Form,
    /// A file, XML or another kind of content.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// Upper-case HTTP method.
    pub method: String,
    pub path: String,
    pub summary: String,
    pub path_params: Vec<SpecField>,
    pub query: Vec<SpecField>,
    pub headers: Vec<SpecField>,
    pub body: SpecBody,
    pub body_fields: Vec<SpecField>,
    /// Fields of the first successful JSON answer.
    pub answer: Vec<SpecField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operations {
    pub title: String,
    pub version: String,
    /// Path of the first server of the document, without the closing slash.
    pub server_path: String,
    pub list: Vec<Operation>,
}

pub fn parse_operations(bytes: &[u8]) -> Result<Operations> {
    let document = read_document(bytes)?;
    let mut reader = Reader {
        document: &document,
        left: MAX_FIELDS_TOTAL,
    };
    let mut list: Vec<Operation> = declared(&document)?
        .into_iter()
        .map(|declared| reader.operation(declared))
        .collect();
    list.sort_by(|a, b| (&a.path, &a.method).cmp(&(&b.path, &b.method)));
    let info = document.get("info").unwrap_or(&Value::Null);
    Ok(Operations {
        title: truncate(&str_field(info, "title"), MAX_DESCRIPTION),
        version: truncate(&str_field(info, "version"), MAX_DESCRIPTION),
        server_path: server_path(&document),
        list,
    })
}

/// The path the operations lie below. An address may hold variables, which have
/// a default value.
fn server_path(document: &Value) -> String {
    let base = str_field(document, "basePath");
    let address = document
        .pointer("/servers/0")
        .map(|server| {
            let mut address = str_field(server, "url");
            for (name, variable) in server
                .get("variables")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                address = address.replace(&format!("{{{name}}}"), &str_field(variable, "default"));
            }
            address
        })
        .unwrap_or(base);
    let path = match address.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => address.as_str(),
    };
    let path = path.trim_matches('/');
    if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    }
}

struct Reader<'a> {
    document: &'a Value,
    left: usize,
}

impl<'a> Reader<'a> {
    fn operation(&mut self, declared: Declared<'a>) -> Operation {
        let Declared {
            method,
            path,
            shared,
            operation,
        } = declared;
        let mut out = Operation {
            method,
            path: path.to_string(),
            summary: summary(operation),
            path_params: Vec::new(),
            query: Vec::new(),
            headers: Vec::new(),
            body: SpecBody::None,
            body_fields: Vec::new(),
            answer: Vec::new(),
        };
        // The operation's own parameter replaces the one of the path.
        let own = operation.get("parameters");
        for parameter in [own, shared]
            .into_iter()
            .flatten()
            .filter_map(Value::as_array)
            .flatten()
        {
            let parameter = self.resolve(parameter);
            let name = str_field(parameter, "name");
            let place = str_field(parameter, "in");
            // Swagger 2.0 declares the body among the parameters.
            if place == "body" {
                if out.body == SpecBody::None {
                    self.json_body(&mut out, parameter.get("schema"));
                }
                continue;
            }
            let fields = match place.as_str() {
                "path" => &mut out.path_params,
                "query" => &mut out.query,
                "header" => &mut out.headers,
                "formData" => {
                    let file = str_field(parameter, "type") == "file";
                    if file || out.body == SpecBody::Other {
                        out.body = SpecBody::Other;
                        continue;
                    }
                    out.body = SpecBody::Form;
                    &mut out.body_fields
                }
                _ => continue,
            };
            if name.is_empty() || fields.iter().any(|field| field.name == name) {
                continue;
            }
            let schema = parameter.get("schema").unwrap_or(parameter);
            let mut field = self.field(name, self.resolve(schema), required(parameter));
            let said = str_field(parameter, "description");
            if !said.is_empty() {
                field.description = truncate(&said, MAX_DESCRIPTION);
            }
            fields.push(field);
        }
        if let Some(body) = operation.get("requestBody") {
            self.request_body(&mut out, self.resolve(body));
        }
        out.answer = self.answer(operation);
        out
    }

    fn request_body(&mut self, out: &mut Operation, body: &'a Value) {
        let Some(content) = body.get("content").and_then(Value::as_object) else {
            return;
        };
        if let Some(schema) = json_schema(content) {
            self.json_body(out, schema);
        } else if let Some(form) = content.get("application/x-www-form-urlencoded") {
            out.body = SpecBody::Form;
            out.body_fields = self.fields(form.get("schema"));
        } else if !content.is_empty() {
            out.body = SpecBody::Other;
        }
    }

    fn json_body(&mut self, out: &mut Operation, schema: Option<&'a Value>) {
        out.body_fields = self.fields(schema);
        out.body = if out.body_fields.is_empty() {
            SpecBody::JsonWhole
        } else {
            SpecBody::Json
        };
    }

    fn answer(&mut self, operation: &'a Value) -> Vec<SpecField> {
        let Some(responses) = operation.get("responses").and_then(Value::as_object) else {
            return Vec::new();
        };
        let good = responses
            .iter()
            .filter(|(status, _)| status.starts_with('2'))
            .min_by_key(|(status, _)| status.as_str())
            .or_else(|| responses.get_key_value("default"));
        let Some((_, response)) = good else {
            return Vec::new();
        };
        let response = self.resolve(response);
        let schema = match response.get("content").and_then(Value::as_object) {
            Some(content) => json_schema(content).flatten(),
            None => response.get("schema"),
        };
        self.fields(schema)
    }

    /// The fields of an object, those inside objects by their dotted name.
    fn fields(&mut self, schema: Option<&'a Value>) -> Vec<SpecField> {
        let mut out = Vec::new();
        if let Some(schema) = schema {
            self.collect(self.resolve(schema), "", true, MAX_DEPTH, &mut out);
        }
        self.left -= out.len();
        out
    }

    fn collect(
        &self,
        schema: &'a Value,
        prefix: &str,
        all_required: bool,
        depth: usize,
        out: &mut Vec<SpecField>,
    ) {
        let (properties, names) = self.shape(schema);
        for (name, property) in properties {
            if out.len() >= MAX_FIELDS.min(self.left) {
                return;
            }
            let full = format!("{prefix}{name}");
            if out.iter().any(|field| field.name == full) {
                continue;
            }
            let property = self.resolve(property);
            let needed = all_required && names.contains(&name);
            let inside = out.len();
            if depth > 1 && !name.contains('.') {
                self.collect(property, &format!("{full}."), needed, depth - 1, out);
            }
            if out.len() == inside {
                out.push(self.field(full, property, needed));
            }
        }
    }

    /// The properties of an object and the names it requires, also those it
    /// takes over with `allOf`. `oneOf` and `anyOf` give their first variant.
    fn shape(&self, schema: &'a Value) -> (Vec<(&'a str, &'a Value)>, Vec<&'a str>) {
        let (mut properties, mut names) = (Vec::new(), Vec::new());
        let mut parts = vec![schema];
        let mut next = 0;
        while let Some(&part) = parts.get(next) {
            next += 1;
            if let Some(own) = part.get("properties").and_then(Value::as_object) {
                properties.extend(own.iter().map(|(name, value)| (name.as_str(), value)));
            }
            let list = |key: &str| part.get(key).and_then(Value::as_array);
            names.extend(
                list("required")
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            let variants = [list("oneOf"), list("anyOf")];
            let more = list("allOf")
                .into_iter()
                .flatten()
                .chain(variants.into_iter().flatten().filter_map(|v| v.first()));
            for schema in more {
                let schema = self.resolve(schema);
                // A schema that takes itself over adds nothing new.
                if parts.len() < MAX_PARTS && !parts.iter().any(|part| std::ptr::eq(*part, schema))
                {
                    parts.push(schema);
                }
            }
        }
        (properties, names)
    }

    fn field(&self, name: String, schema: &Value, required: bool) -> SpecField {
        let mut description = str_field(schema, "description");
        let choices: Vec<String> = schema
            .get("enum")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|choice| match choice {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect();
        if !choices.is_empty() {
            let choices = choices.join(" | ");
            description = if description.is_empty() {
                choices
            } else {
                format!("{description} ({choices})")
            };
        }
        SpecField {
            name,
            kind: kind(schema),
            required,
            description: truncate(&description, MAX_DESCRIPTION),
        }
    }

    /// Follows `$ref` inside the document. One that leads elsewhere or in
    /// circles leaves the reference itself, which describes nothing.
    fn resolve(&self, value: &'a Value) -> &'a Value {
        let mut current = value;
        for _ in 0..MAX_REFS {
            let Some(target) = current
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|reference| reference.strip_prefix('#'))
                .and_then(|pointer| self.document.pointer(pointer))
            else {
                break;
            };
            current = target;
        }
        current
    }
}

fn required(parameter: &Value) -> bool {
    parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The schema of the JSON variant of a content, if it has one.
fn json_schema(content: &Map<String, Value>) -> Option<Option<&Value>> {
    content
        .iter()
        .find(|(kind, _)| {
            let kind = kind.split(';').next().unwrap_or_default().trim();
            kind.eq_ignore_ascii_case("application/json") || kind.ends_with("+json")
        })
        .map(|(_, media)| media.get("schema"))
}

/// In OpenAPI 3.1 a type may be a list with `null` among the others.
fn kind(schema: &Value) -> String {
    let format = str_field(schema, "format");
    let named = match schema.get("type") {
        Some(Value::String(name)) => name.clone(),
        Some(Value::Array(names)) => names
            .iter()
            .filter_map(Value::as_str)
            .find(|name| *name != "null")
            .unwrap_or_default()
            .to_string(),
        _ if schema.get("properties").is_some() => "object".into(),
        _ => String::new(),
    };
    match named.as_str() {
        "string" if !format.is_empty() => format,
        _ => named,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = r##"
openapi: 3.0.3
info: { title: Rejestr pacjentów, version: "2.1" }
servers:
  - url: "https://{host}/api/{wersja}/"
    variables: { host: { default: rejestr.example }, wersja: { default: v2 } }
paths:
  /pacjenci/{id}:
    parameters:
      - { name: id, in: path, required: true, description: Numer w rejestrze, schema: { type: string } }
      - { name: jezyk, in: query, schema: { type: string } }
    get:
      summary: Pobierz pacjenta
      parameters:
        - { name: jezyk, in: query, required: true, schema: { type: string, enum: [pl, en] } }
        - $ref: "#/components/parameters/Slad"
      responses:
        "404": { description: brak }
        "200":
          content:
            application/json: { schema: { $ref: "#/components/schemas/Pacjent" } }
    delete:
      responses: { "204": { description: ok } }
  /wizyty:
    post:
      requestBody:
        content:
          application/vnd.wizyta+json:
            schema:
              allOf:
                - { $ref: "#/components/schemas/Wizyta" }
                - { type: object, required: [powod], properties: { powod: { type: string } } }
      responses: { default: { content: { application/json: { schema: { type: array, items: {} } } } } }
  /skany:
    post:
      requestBody: { content: { multipart/form-data: { schema: { type: object } } } }
      responses: {}
components:
  parameters:
    Slad: { name: X-Slad, in: header, schema: { type: string, format: uuid } }
  schemas:
    Pacjent:
      type: object
      required: [imie, adres]
      properties:
        imie: { type: string }
        urodzony: { type: [string, "null"], format: date }
        adres: { $ref: "#/components/schemas/Adres" }
        opiekun: { $ref: "#/components/schemas/Pacjent" }
    Adres: { type: object, required: [miasto], properties: { miasto: { type: string }, ulica: { type: string } } }
    Wizyta: { type: object, required: [termin], properties: { termin: { type: string, format: date-time }, uwagi: { type: string } } }
"##;

    /// Sorted: a JSON object keeps no promise about the order of its keys.
    fn names(fields: &[SpecField]) -> Vec<String> {
        let mut names: Vec<_> = fields
            .iter()
            .map(|f| format!("{}:{}{}", f.name, f.kind, if f.required { "*" } else { "" }))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_operation_is_described_with_everything_it_refers_to() {
        let spec = parse_operations(REGISTRY.as_bytes()).unwrap();
        assert_eq!(
            (spec.title.as_str(), spec.server_path.as_str()),
            ("Rejestr pacjentów", "/api/v2")
        );
        let listed: Vec<_> = spec
            .list
            .iter()
            .map(|o| format!("{} {}", o.method, o.path))
            .collect();
        assert_eq!(
            listed,
            [
                "DELETE /pacjenci/{id}",
                "GET /pacjenci/{id}",
                "POST /skany",
                "POST /wizyty"
            ]
        );
        let get = &spec.list[1];
        assert_eq!(get.summary, "Pobierz pacjenta");
        assert_eq!(get.path_params[0].description, "Numer w rejestrze");
        assert_eq!(names(&get.query), ["jezyk:string*"]);
        assert_eq!(get.query[0].description, "pl | en");
        assert_eq!(names(&get.headers), ["X-Slad:uuid"]);
        assert_eq!(get.body, SpecBody::None);
        let answer = names(&get.answer);
        for field in [
            "adres.miasto:string*",
            "adres.ulica:string",
            "imie:string*",
            "opiekun.adres.miasto:string",
            "urodzony:date",
        ] {
            assert!(answer.iter().any(|a| a == field), "{field} in {answer:?}");
        }
        assert!(
            answer.len() <= MAX_FIELDS,
            "a schema that holds itself ends: {answer:?}"
        );
    }

    #[test]
    fn a_body_says_how_it_is_sent() {
        let spec = parse_operations(REGISTRY.as_bytes()).unwrap();
        let visit = &spec.list[3];
        assert_eq!(visit.body, SpecBody::Json);
        assert_eq!(
            names(&visit.body_fields),
            ["powod:string*", "termin:date-time*", "uwagi:string"]
        );
        assert!(visit.answer.is_empty(), "a list has no named fields");
        assert_eq!(spec.list[2].body, SpecBody::Other);

        let old = br#"{"swagger":"2.0","basePath":"/v1","paths":{"/a":{"post":{"parameters":[
            {"in":"body","name":"b","schema":{"type":"array"}}],"responses":{"200":{"schema":{"properties":{"id":{"type":"integer"}}}}}},
            "put":{"parameters":[{"in":"formData","name":"opis","type":"string","required":true}]}},
            "/b":{"post":{"parameters":[{"in":"formData","name":"skan","type":"file"},{"in":"formData","name":"opis","type":"string"}]}}}}"#;
        let old = parse_operations(old).unwrap();
        assert_eq!(old.server_path, "/v1");
        assert_eq!(old.list[0].body, SpecBody::JsonWhole);
        assert_eq!(names(&old.list[0].answer), ["id:integer"]);
        assert_eq!(old.list[1].body, SpecBody::Form);
        assert_eq!(names(&old.list[1].body_fields), ["opis:string*"]);
        assert_eq!(old.list[2].body, SpecBody::Other, "a file");
    }

    #[test]
    fn references_in_circles_and_outside_the_document_describe_nothing() {
        let spec = parse_operations(
            br##"{"paths":{"/a":{"post":{"requestBody":{"$ref":"#/x"},
            "parameters":[{"$ref":"other.yaml#/P"}],"responses":{"200":{"$ref":"#/y"}}}}},"x":{"$ref":"#/y"},"y":{"$ref":"#/x"}}"##,
        )
        .unwrap();
        assert_eq!(spec.list[0].body, SpecBody::None);
        assert!(spec.list[0].query.is_empty() && spec.list[0].answer.is_empty());
        let own = r##"{"paths":{"/a":{"post":{"requestBody":{"content":{"application/json":{"schema":{"$ref":"#/x"}}}}}}},
            "x":{"properties":{"a":{"type":"string"}},"allOf":[{"$ref":"#/x"},{"$ref":"#/x"},{"$ref":"#/x"}]}}"##;
        let spec = parse_operations(own.as_bytes()).unwrap();
        assert_eq!(names(&spec.list[0].body_fields), ["a:string"]);
        assert!(parse_operations(b"{}").is_err());
    }
}
