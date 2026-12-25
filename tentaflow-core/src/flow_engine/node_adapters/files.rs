// ===== File: flow_engine/node_adapters/files.rs - block "file": reads and writes a file in a folder or a bucket =====
//
// The block names its place: a folder of this server, which only an administrator may
// give, or a bucket of the data storage (see `places`). A bucket is read and written as
// the person who chose it, whom the save of the flow writes into the block as
// `granted_by`; whoever started the run does not matter.
//
// The name of the file may take values of the message in braces: `wynik-{payload.numer}.json`.
// A value never adds a folder to the name, so data cannot lead a file out of its place.
// The name is not said in a failure: it may name a patient.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

use super::health::{self, Refusal};
use super::settings::{require, SettingsError};
use crate::flow_engine::dispatchers::SafeFailure;
use crate::flow_engine::envelope::{FlowEnvelope, FlowValue, NodeInput};
use crate::flow_engine::expr::{evaluate, validate_syntax, ExprScope};
use crate::flow_engine::node_adapter::{ExecutionContext, NodeAdapter, PortSpec};
use crate::flow_engine::places::{self, Grant, Place, PlaceError};
use crate::flow_engine::types::{FlowDataType, FlowNode};

pub const NODE_TYPE: &str = "file";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Read,
    Write,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct Settings {
    action: Action,
    place: Option<Place>,
    name: String,
    /// The account of the person who chose the bucket; only the server writes it.
    granted_by: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            action: Action::Read,
            place: None,
            name: String::new(),
            granted_by: None,
        }
    }
}

/// A part of the name: text as written, or an expression whose value stands there.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    Text(String),
    Value(String),
}

#[derive(Debug)]
struct Work {
    action: Action,
    place: Place,
    name: Vec<Part>,
    granted_by: Option<String>,
}

/// Refuses at save what no message could make work.
pub fn check_settings(config: &Value) -> Result<(), SettingsError> {
    Work::of(config).map(|_| ())
}

/// The place a block reads or writes and what it does there, for the check of who may
/// save it. `None` when the settings do not read.
pub fn place_of(config: &Value) -> Option<(Place, Action)> {
    let settings: Settings = serde_json::from_value(config.clone()).ok()?;
    Some((settings.place?, settings.action))
}

/// The expressions in the name, for the check of the names they read.
pub fn expressions(config: &Value) -> Vec<(String, &str, &'static [&'static str])> {
    let mut found = Vec::new();
    let mut rest = config["name"].as_str().unwrap_or_default();
    while let Some((_, after)) = rest.split_once('{') {
        let Some((expression, next)) = after.split_once('}') else {
            break;
        };
        found.push(("name".to_string(), expression.trim(), &[] as &[&str]));
        rest = next;
    }
    found
}

fn parts(name: &str) -> Result<Vec<Part>, SettingsError> {
    let wrong = |says: &str| SettingsError::about("name", "name", says.to_string());
    let mut found = Vec::new();
    let mut rest = name;
    while let Some(start) = rest.find('{') {
        let end = rest[start..]
            .find('}')
            .ok_or_else(|| wrong("a brace in the name of the file is not closed"))?;
        if start > 0 {
            found.push(Part::Text(rest[..start].to_string()));
        }
        let expression = rest[start + 1..start + end].trim();
        if expression.is_empty() {
            return Err(wrong("the braces in the name of the file are empty"));
        }
        validate_syntax(expression, None).map_err(|e| {
            SettingsError::about("name", "expression", format!("{expression}: {e}"))
        })?;
        found.push(Part::Value(expression.to_string()));
        rest = &rest[start + end + 1..];
    }
    if rest.contains('}') {
        return Err(wrong("a brace in the name of the file is not opened"));
    }
    if !rest.is_empty() {
        found.push(Part::Text(rest.to_string()));
    }
    // A value never adds a folder, so only the written part of the name could lead out of
    // the place, by `..` or by a `/` it starts with.
    let written: String = found
        .iter()
        .map(|part| match part {
            Part::Text(text) => text.as_str(),
            Part::Value(_) => "x",
        })
        .collect();
    if places::relative(&written).is_err() {
        return Err(wrong("the name of the file may not lead out of its folder"));
    }
    Ok(found)
}

impl Work {
    fn of(config: &Value) -> Result<Self, SettingsError> {
        let settings: Settings = serde_json::from_value(config.clone()).map_err(|e| {
            SettingsError::new("value", format!("a setting has a wrong value: {e}"))
        })?;
        let place = settings
            .place
            .ok_or_else(|| SettingsError::new("place_empty", "choose the folder or the bucket"))?;
        places::check(&place).map_err(|(code, says)| SettingsError::new(code, says))?;
        require(
            !settings.name.trim().is_empty(),
            "name_empty",
            "write the name of the file",
        )?;
        Ok(Self {
            action: settings.action,
            place,
            name: parts(settings.name.trim())?,
            granted_by: settings.granted_by,
        })
    }

    /// The name with the values of the message in it.
    fn name(&self, input: &FlowEnvelope) -> Result<String, Refusal> {
        let scope = ExprScope {
            vars: &input.variables,
            payload: &input.payload,
            artifacts: &input.artifacts,
            meta: &input.meta,
            extras: &[],
        };
        let mut name = String::new();
        for part in &self.name {
            match part {
                Part::Text(text) => name.push_str(text),
                Part::Value(expression) => {
                    let value = evaluate(expression, &scope, None).map_err(|_| {
                        Refusal::new(
                            "name",
                            "a value for the name of the file could not be worked out",
                        )
                    })?;
                    let text = match value {
                        Value::String(text) => text,
                        Value::Number(number) => number.to_string(),
                        Value::Bool(yes) => yes.to_string(),
                        _ => {
                            return Err(Refusal::new(
                                "name",
                                "a value in the name of the file is no text or number",
                            ))
                        }
                    };
                    name.push_str(&plain(&text));
                }
            }
        }
        Ok(name)
    }
}

/// A value as a part of a name: no folders, no dots that lead up.
fn plain(text: &str) -> String {
    let kept: String = text
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if kept.chars().all(|c| c == '.') {
        kept.replace('.', "_")
    } else {
        kept
    }
}

impl From<PlaceError> for Refusal {
    fn from(error: PlaceError) -> Self {
        let code = match error {
            PlaceError::Folder(_) => "folder",
            PlaceError::Name => "name",
            PlaceError::Missing => "missing",
            PlaceError::TooLarge(_) => "too_large",
            PlaceError::NotRunning => "not_running",
            PlaceError::NoBucket => "no_bucket",
            PlaceError::Grantor => "grantor",
            PlaceError::Failed => "failed",
        };
        Refusal::new(code, error.to_string())
    }
}

/// What a message says as the bytes of a file.
async fn bytes_of(input: &FlowEnvelope, ctx: &ExecutionContext) -> Result<Vec<u8>, Refusal> {
    match &input.payload {
        FlowValue::Text(text) | FlowValue::Json(Value::String(text)) => {
            Ok(text.clone().into_bytes())
        }
        FlowValue::Json(value) => Ok(serde_json::to_vec_pretty(value).unwrap_or_default()),
        FlowValue::Other { blob_ref, .. } => ctx.blobs.get(blob_ref).await.map_err(|_| {
            Refusal::new(
                "no_file",
                "the file that came to the block could not be read",
            )
        }),
        _ => Err(Refusal::new(
            "no_file",
            "what came to the block is no text, document or file",
        )),
    }
}

/// A file of text goes on as text; any other as a file of the run.
async fn value_of(bytes: Vec<u8>, ctx: &ExecutionContext) -> Result<FlowValue, Refusal> {
    match String::from_utf8(bytes) {
        Ok(text) => Ok(FlowValue::Text(
            text.trim_start_matches('\u{feff}').to_string(),
        )),
        Err(not_text) => {
            let bytes = not_text.into_bytes();
            let mime = "application/octet-stream";
            let blob_ref =
                ctx.blobs.put(bytes, mime).await.map_err(|_| {
                    Refusal::new("failed", "the file could not be kept for the run")
                })?;
            Ok(FlowValue::Other {
                blob_ref,
                mime: mime.into(),
                filename: None,
            })
        }
    }
}

async fn run(
    work: &Work,
    input: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope, Refusal> {
    let cipher = crate::addon::native_apps::global_settings_cipher();
    run_on(
        crate::db::global_pool().as_ref(),
        cipher.as_ref(),
        work,
        input,
        ctx,
    )
    .await
}

async fn run_on(
    db: Option<&crate::db::DbPool>,
    cipher: Option<&std::sync::Arc<crate::crypto::SettingsCipher>>,
    work: &Work,
    input: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope, Refusal> {
    let name = work.name(input)?;
    let grant = match (db, &work.granted_by) {
        (Some(db), Some(by)) => Some(Grant {
            db,
            by,
            flow: &ctx.flow_id,
            cipher,
        }),
        _ => None,
    };
    // The person who may no longer use the bucket is named, for whoever reads the run.
    let refused = |error: PlaceError| match (&error, &work.granted_by) {
        (PlaceError::Grantor, Some(by)) => Refusal::new(
            "grantor",
            format!(
                "the person who chose the bucket, account {by}, may no longer use it there; \
                 choose the bucket again"
            ),
        ),
        _ => Refusal::from(error),
    };
    match work.action {
        Action::Read => {
            let bytes = places::read(&work.place, &name, places::LARGEST, grant)
                .await
                .map_err(refused)?;
            let value = value_of(bytes, ctx).await?;
            Ok(health::done(input.clone(), value))
        }
        Action::Write => {
            let bytes = bytes_of(input, ctx).await?;
            places::write(&work.place, &name, bytes, grant)
                .await
                .map_err(refused)?;
            Ok(health::done(input.clone(), input.payload.clone()))
        }
    }
}

pub struct FileNodeAdapter;

#[async_trait]
impl NodeAdapter for FileNodeAdapter {
    fn node_type(&self) -> &str {
        NODE_TYPE
    }

    fn input_ports(&self) -> Vec<PortSpec> {
        vec![PortSpec::new("in", FlowDataType::Any)]
    }

    fn output_ports(&self) -> Vec<PortSpec> {
        health::ports(FlowDataType::Any)
    }

    fn active_output_ports(&self, _node: &FlowNode, out: &FlowEnvelope) -> Option<HashSet<String>> {
        Some(health::active_ports(out))
    }

    async fn execute(
        &self,
        node: &FlowNode,
        inputs: &[NodeInput],
        ctx: &ExecutionContext,
    ) -> Result<FlowEnvelope> {
        let input = inputs
            .first()
            .ok_or_else(|| anyhow!("file node requires exactly 1 input edge"))?;
        let work = Work::of(&node.config).map_err(|error| {
            let reason = format!("{NODE_TYPE}.settings []: {error}");
            SafeFailure::new(reason.clone(), reason)
        })?;
        run(&work, &input.envelope, ctx)
            .await
            .map_err(|refusal| refusal.into_failure(NODE_TYPE, &input.envelope))
    }
}

/// The block run with the settings of a saved graph, against a store of a test. A refusal
/// comes as its code and its sentence.
#[cfg(test)]
pub(crate) async fn run_with(
    db: &crate::db::DbPool,
    cipher: &std::sync::Arc<crate::crypto::SettingsCipher>,
    config: &Value,
    input: &FlowEnvelope,
    ctx: &ExecutionContext,
) -> Result<FlowEnvelope, (&'static str, String)> {
    let work = Work::of(config).map_err(|e| ("settings", e.to_string()))?;
    run_on(Some(db), Some(cipher), &work, input, ctx)
        .await
        .map_err(|refused| (refused.code, refused.sentence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bucket() -> Value {
        json!({ "kind": "bucket", "instance": "s3-1", "bucket": "wyniki" })
    }

    #[test]
    fn values_in_the_name_never_add_a_folder() {
        let work = Work::of(&json!({
            "action": "write", "place": bucket(), "name": "wyniki/{payload.numer}-{payload.rodzaj}.json",
        }))
        .unwrap();
        let input = FlowEnvelope::with_payload(FlowValue::Json(
            json!({ "numer": "../../etc/passwd", "rodzaj": ".." }),
        ));
        assert_eq!(
            work.name(&input).unwrap(),
            "wyniki/.._.._etc_passwd-__.json"
        );
        for wrong in [
            json!({ "place": bucket(), "name": "a{" }),
            json!({ "place": bucket(), "name": "a{}" }),
            json!({ "name": "a" }),
            json!({ "place": "p1", "name": "a" }),
            json!({ "place": { "kind": "folder", "path": "wzgledna" }, "name": "a" }),
            json!({ "place": { "kind": "bucket", "instance": "s3-1", "bucket": "" }, "name": "a" }),
            json!({ "place": bucket(), "name": "{payload.(}" }),
            json!({ "place": bucket(), "name": "../wynik.json" }),
            json!({ "place": bucket(), "name": "/wynik.json" }),
            json!({ "place": bucket(), "name": "wyniki/../../{payload.numer}.json" }),
            json!({ "place": bucket(), "name": "{payload.numer}/../../a" }),
        ] {
            assert!(check_settings(&wrong).is_err(), "{wrong}");
        }
    }

    /// A file written by one block is read by another, in a folder of the block.
    #[tokio::test]
    async fn a_file_is_written_and_read_back_in_the_folder_of_the_block() {
        let dir = tempfile::tempdir().unwrap();
        let folder = json!({ "kind": "folder", "path": dir.path() });
        let ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        let write = Work::of(&json!({
            "action": "write", "place": folder, "name": "wynik-{payload.numer}.json",
        }))
        .unwrap();
        let input =
            FlowEnvelope::with_payload(FlowValue::Json(json!({ "numer": 7, "wynik": "1.50" })));
        run(&write, &input, &ctx).await.unwrap();
        assert!(dir.path().join("wynik-7.json").is_file());

        let read = Work::of(&json!({ "action": "read", "place": folder, "name": "wynik-7.json" }))
            .unwrap();
        let out = run(&read, &input, &ctx).await.unwrap();
        let FlowValue::Text(text) = &out.payload else {
            panic!("{:?}", out.payload);
        };
        assert!(text.contains("\"1.50\""), "{text}");
    }

    /// A bucket nobody chose on this server stops the block, whoever runs the flow; a
    /// grantor the settings bring is the server's to keep, not the author's to give.
    #[tokio::test]
    async fn a_bucket_without_the_person_who_chose_it_stops_the_block() {
        let ctx = crate::flow_engine::node_adapter::test_support::stub_ctx();
        let input = FlowEnvelope::with_payload(FlowValue::Text("{}".into()));
        for action in ["read", "write"] {
            let config = json!({ "action": action, "place": bucket(), "name": "wynik.json" });
            let Err(refused) = run(&Work::of(&config).unwrap(), &input, &ctx).await else {
                panic!("{action}: a bucket nobody chose was used");
            };
            assert_eq!(refused.code, "grantor", "{action}");
        }
    }
}
