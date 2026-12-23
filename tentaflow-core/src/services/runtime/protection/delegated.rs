// ============ File: delegated.rs - Apply the model policy to individual vendor CLI requests. ============

use super::{
    deny, texts_in, Access, ExecutionContext, ExecutorError, Inspection, Part, Payload, Texts,
    Vault,
};
use crate::compliance::governance::{id, jobs::resolve_org, material::Kind, policy, Error, Result};
use crate::compliance::privacy::{inspection::Grant, records::Fields};
use crate::db::DbPool;
use crate::flow_engine::dispatcher::CallProvenance;
use parking_lot::Mutex;
use serde_json::Value;
use std::{borrow::Cow, collections::BTreeMap};
use tentaflow_privacy::Mode;
use zeroize::Zeroizing;

pub(crate) struct Session {
    db: DbPool,
    context: ExecutionContext,
    issued: Mutex<BTreeMap<(String, String), Vec<Grant>>>,
}

pub(crate) struct Request {
    raw: Zeroizing<String>,
    model: String,
}

fn opaque(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(opaque),
        Value::Object(object) => object.iter().any(|(key, value)| {
            let tag = key.to_ascii_lowercase().replace(['_', '-'], "");
            matches!(
                tag.as_str(),
                "imageurl"
                    | "inputaudio"
                    | "fileid"
                    | "fileurl"
                    | "filedata"
                    | "attachments"
                    | "encryptedcontent"
                    | "previousresponseid"
                    | "containerid"
                    | "websearch"
                    | "mcpserverurl"
                    | "serverurl"
                    | "base64"
            ) || (key == "type"
                && matches!(
                    value.as_str(),
                    Some(
                        "image"
                            | "input_image"
                            | "document"
                            | "input_file"
                            | "audio"
                            | "input_audio"
                            | "computer_screenshot"
                            | "mcp"
                            | "file_search"
                    )
                ))
                || opaque(value)
        }),
        Value::String(value) => {
            value.trim_start().starts_with("data:") || value.contains(";base64,")
        }
        _ => false,
    }
}

/// What the tools of the CLI returned, in the request forms of its vendors: files of the
/// workspace and the output of commands.
fn answers(value: &Value) -> Vec<&Value> {
    let mut found = Vec::new();
    collect(value, &mut found);
    found
}

fn collect<'a>(value: &'a Value, found: &mut Vec<&'a Value>) {
    match value {
        Value::Array(values) => values.iter().for_each(|value| collect(value, found)),
        Value::Object(object) => {
            let form = object.get("type").and_then(Value::as_str).unwrap_or("");
            let role = object.get("role").and_then(Value::as_str);
            let answer = if form == "tool_result" || role == Some("tool") {
                object.get("content")
            } else if form.ends_with("_call_output") {
                object.get("output")
            } else {
                return object.values().for_each(|value| collect(value, found));
            };
            found.extend(answer);
        }
        _ => {}
    }
}

impl Payload for Request {
    const KIND: &'static str = "code.delegation";
    const TEXT: bool = true;

    fn binary(&self) -> bool {
        serde_json::from_str::<Value>(&self.raw).map_or(true, |value| opaque(&value))
    }

    fn material(&self, _: Texts) -> Vec<Part<'_>> {
        // A request that is not JSON is refused by `protect`.
        let input: Value = serde_json::from_str(&self.raw).unwrap_or_default();
        answers(&input)
            .into_iter()
            .map(|answer| match answer {
                Value::String(text) => Part::answer(text.clone().into()),
                blocks => Part::answer(blocks.to_string().into()),
            })
            .collect()
    }

    fn texts(&self) -> Vec<Cow<'_, str>> {
        texts_in(&self.raw)
    }

    fn protect(&mut self, batch: &mut Inspection, vault: &mut Vault) -> Result<()> {
        let input: Value =
            serde_json::from_str(&self.raw).map_err(|_| Error::Invalid("provider payload"))?;
        let private = [
            "/metadata/user_id",
            "/user",
            "/safety_identifier",
            "/prompt_cache_key",
        ]
        .into_iter()
        .filter(|path| input.pointer(path).is_some_and(Value::is_string))
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let fields = Fields::new(&private, &[])?;
        let output = batch.mixed(Kind::Answer, answers(&input).len(), |batch| {
            fields.apply(batch, &self.raw, Mode::Pseudonymize, Some(vault), None)
        })?;
        let safe: Value =
            serde_json::from_str(&output).map_err(|_| Error::Invalid("provider payload"))?;
        if safe.get("model").and_then(Value::as_str) != Some(self.model.as_str()) {
            return Err(Error::Review("model_changed"));
        }
        self.raw = Zeroizing::new(output);
        Ok(())
    }
}

pub(crate) fn check_route(db: &DbPool, org: &str, user: &str, controlled: bool) -> Result<()> {
    let conn = db.read().map_err(|_| Error::Unavailable)?;
    resolve_org(&conn, Some(org), Some(user))?;
    if policy::current(&conn, org)?.0 != "protected" {
        return Err(Error::Review("local_only"));
    }
    if !controlled {
        return Err(Error::Review("uncontrolled_provider"));
    }
    Ok(())
}

pub(crate) struct Call {
    access: Access,
    key: (String, String),
}

impl Session {
    pub(crate) fn new(db: DbPool, caller: CallProvenance) -> Self {
        Self {
            db,
            context: ExecutionContext::from_provenance(caller),
            issued: Mutex::new(BTreeMap::new()),
        }
    }

    pub(crate) async fn prepare(
        &self,
        ticket: &str,
        engine: &str,
        model: String,
        body: Vec<u8>,
    ) -> std::result::Result<(Vec<u8>, Call), ExecutorError> {
        let db = self.db.clone();
        let mut ctx = self.context.clone();
        let key = (ticket.to_owned(), model.clone());
        ctx.operation_id = id();
        if let Some(grants) = self.issued.lock().get_mut(&key) {
            grants.retain(Grant::active);
            ctx.lineage.grants.extend(grants.iter().cloned());
        }
        let service = format!("cli/{engine}");
        let raw = Zeroizing::new(
            String::from_utf8(body).map_err(|_| ExecutorError::Protection("unreadable_text"))?,
        );
        let (safe, access) =
            super::prepare_external(db, ctx, service, model.clone(), Request { raw, model })
                .await?;
        Ok((safe.raw.as_bytes().to_vec(), Call { access, key }))
    }

    // The CLI is an executable tool. It may echo the issued tokens on its next
    // request, but it never receives their clear text in generated commands.
    pub(crate) fn settle(
        &self,
        call: Call,
        success: bool,
    ) -> std::result::Result<(), ExecutorError> {
        let active = call
            .access
            .0
            .ok_or(ExecutorError::Protection("unbound_service"))?;
        let outcome = active.authorize();
        let accepted = success && outcome.is_ok();
        active
            .attempt
            .finish(if accepted { "completed" } else { "failed" })
            .map_err(deny)?;
        outcome.map_err(deny)?;
        if accepted && active.vault.has_markers() {
            let grant = active.vault.grant(call.key.1.clone(), 900).map_err(deny)?;
            let mut issued = self.issued.lock();
            let grants = issued.entry(call.key).or_default();
            grants.retain(Grant::active);
            if grants.len() >= 256 {
                return Err(ExecutorError::Protection("marker_limit"));
            }
            grants.push(grant);
        }
        Ok(())
    }
}
